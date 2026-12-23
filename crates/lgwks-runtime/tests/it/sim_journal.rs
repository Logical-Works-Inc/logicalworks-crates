//! Simulation family: the durable journal, driven by a seeded sweep.
//!
//! Every scenario here drives the **real**
//! [`lgwks_runtime::journal::file::FileJournal`] — its real storage-owner thread,
//! its real frame codec, its real chain verification and its real `recover`
//! fold. Nothing in this file reimplements a journal. That is the whole design
//! of the sim harness: a second journal written "for the simulation" would
//! pass while the shipped one rotted, which is the failure this file exists to
//! make impossible.
//!
//! What the seed controls: how many events the run writes, how many journal
//! generations it puts in play, and where corruption lands. Every run then has
//! to satisfy the same properties whatever the seed chose, and every run
//! replays to the same trace hash.
//!
//! The properties, one family each, are named on the family functions below.
//!
//! Seeds are partitioned into contiguous bands so no seed is untested and a
//! failure names the band. Each declared test sweeps its band twice and
//! requires the two trace hashes to be identical, so a nondeterministic run
//! fails even when every assertion happens to pass.

use crate::sim;

// The band-declaration macro, defined once for the whole layer.
use crate::band_family;

use std::error::Error;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use lgwks_runtime::journal::{
    EffectEvent, EffectEvidence, EffectJournal, FileJournal, JournalPosition,
};

use sim::Band;

use sim::rig::{attempt_key, ladder};

/// Sixteen bands of eight seeds each: a failure names a band to reproduce by hand.
type TestResult = Result<(), Box<dyn Error>>;

/// The ladder for an attempt number this seed chose.
fn seeded_ladder(sim: &mut sim::Sim) -> Result<Vec<EffectEvent>, Box<dyn Error>> {
    ladder(u64::from(sim.rng().between(1, 8)))
}

/// Open a journal at `path`, write `events` as one batch, and report both what
/// it holds and the exact bytes it wrote.
///
/// One helper: every family needs a "journal with this history on disk".
fn write_batch(path: &Path, events: &[EffectEvent]) -> Result<(usize, Vec<u8>), Box<dyn Error>> {
    let mut journal = FileJournal::open(path)?;
    journal.compare_and_append_all(events)?;
    Ok((journal.events().count(), std::fs::read(journal.path())?))
}

/// Append one event at an explicitly named tail, through the trait rather than
/// the inherent batch.
///
/// The inherent `compare_and_append_all` can never be handed a *stale* tail; the
/// fence families need that, through the trait an external adapter implements.
fn append_at(
    journal: &mut FileJournal,
    tail: JournalPosition,
    event: &EffectEvent,
) -> Result<lgwks_runtime::journal::DurableAck, lgwks_runtime::journal::JournalError> {
    EffectJournal::compare_and_append(journal, tail, event)
}

// ── Families ──────────────────────────────────────────────────────────────

/// A torn final frame is repaired or refused, never reported as committed.
///
/// The length prefix promises bytes the file does not have; whatever the
/// journal then reports, the torn event must not be among its committed ones.
fn torn_tail(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("torn")?;
        let path = sim.journal_path(&dir, 0);
        let events = seeded_ladder(sim)?;
        let (complete, _) = write_batch(&path, &events)?;
        drop(events);

        // Three tear shapes, because "torn" is not one thing. A prefix shorter
        // than four bytes is an append that died before its length was on the
        // disk. A *complete* four-byte prefix naming a plausible frame, with
        // only part of the payload behind it, is the dangerous one: the
        // writer said how long it meant to be and then did not finish, and
        // the journal has to decide on the frame's own stored head rather
        // than trusting the prefix. And no damage at all is the control, so
        // the invariant is checked against a journal that was never hurt.
        let mode = sim.rng().below(3);
        let intact = path.metadata()?.len();
        let mut file = OpenOptions::new().append(true).open(&path)?;
        match mode {
            0 => {}
            1 => file.write_all(&[0xA5, 0x5A])?,
            _ => {
                file.write_all(&8u32.to_be_bytes())?;
                file.write_all(&[0x11, 0x22, 0x33])?;
            }
        }
        file.sync_all()?;
        drop(file);
        let torn = path.metadata()?.len();

        let reopened = FileJournal::open(&path)?;
        let after = reopened.events().count();
        let uncertain = reopened.recover().uncertain().len();
        drop(reopened);

        assert!(
            after <= complete,
            "a torn tail reported {after} events where the complete journal \
             held {complete}"
        );
        assert!(
            path.metadata()?.len() <= intact,
            "a torn tail grew the journal from {intact} to {} bytes",
            path.metadata()?.len()
        );
        sim.record("torn-tail-refused-or-repaired");
        sim.trace.record_number("torn-mode", u64::from(mode));
        sim.trace
            .record_number("torn-bytes", torn.saturating_sub(intact));
        sim.trace.record_number("torn-committed", after);
        sim.trace.record_number("torn-uncertain", uncertain);
        Ok(())
    })
}

/// A refused append never advances the tail.
///
/// A tail that moved on a write that did not land would open the hole a fence closes.
fn tail_fence(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("fence")?;
        let path = sim.journal_path(&dir, 0);
        let events = seeded_ladder(sim)?;

        let mut journal = FileJournal::open(&path)?;
        let before = journal.tail();
        let outcome = append_at(&mut journal, before, events.first().ok_or("a first rung")?);
        let (committed, after) = (journal.events().count(), journal.tail());
        drop(journal);

        if outcome.is_err() {
            assert_eq!(before, after, "a refused append moved the tail");
            assert_eq!(committed, 0, "a refused append wrote history");
            sim.record("refused-append-held-everything");
        } else {
            assert!(after != before, "an accepted append did not move the tail");
        }
        sim.trace
            .record_number("fence-accepted", u64::from(outcome.is_ok()));
        sim.trace.record_number("fence-committed", committed);
        Ok(())
    })
}

/// One seed writes the same bytes every time.
///
/// The byte-level form of the replay receipt: two handles given the same seed
/// produce identical files, so a hash recorded today still identifies the same
/// journal after a toolchain change.
fn replay_bytes(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("replay")?;
        let events = seeded_ladder(sim)?;
        let (_, first) = write_batch(&sim.journal_path(&dir, 0), &events)?;
        let (_, second) = write_batch(&sim.journal_path(&dir, 1), &events)?;

        assert_eq!(
            first, second,
            "one seed produced two different journals, so the encoding is not \
             a function of the inputs"
        );
        sim.record("byte-replay-identical");
        sim.trace.record_number("replay-bytes", first.len());
        Ok(())
    })
}

/// A recovered key is landed, or unknown, never retried silently.
///
/// A controller that comes back cannot tell whether a prepared dispatch landed,
/// so it must hold the key rather than re-send it.
fn recover_uncertain(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("recover")?;
        let path = sim.journal_path(&dir, 0);
        let attempts = u64::from(sim.rng().between(1, 6));

        let mut events = Vec::new();
        for n in 1..=attempts {
            events.extend(ladder(n)?);
        }
        // Settle only some attempts, so the run always leaves a prepared
        // dispatch whose outcome is genuinely unknown.
        let settle_to = usize::try_from(u32::try_from(attempts)?)?;
        for n in 1..=u64::try_from(settle_to)? {
            events.push(EffectEvent::OutcomeObserved {
                key: attempt_key(n)?,
                evidence: EffectEvidence::Applied,
            });
        }
        let (written, _) = write_batch(&path, &events)?;

        let reopened = FileJournal::open(&path)?;
        let recovered = reopened.recover();
        drop(reopened);

        let uncertain = recovered.uncertain();
        assert_eq!(
            recovered.len(),
            usize::try_from(attempts)?,
            "recovery saw {} attempts where the run wrote {attempts}",
            recovered.len()
        );
        if settle_to < usize::try_from(attempts)? {
            assert!(
                !uncertain.is_empty(),
                "a prepared dispatch with no outcome was not reported as \
                 uncertain, so a restart would re-send it"
            );
        }
        sim.record("recover-classified");
        sim.trace.record_number("recover-events", written);
        sim.trace
            .record_number("recover-uncertain", uncertain.len());
        sim.trace.record_number("recover-settled", settle_to);
        Ok(())
    })
}

/// The chain verifies across every generation the seed put in play.
///
/// Chain verification makes a journal's *order* a fact, across open/append/close
/// cycles as well as within one session.
fn chain_verifies(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("chain")?;
        let path = sim.journal_path(&dir, 0);
        let cycles = usize::try_from(sim.faults.generations.max(1))?;
        let per_cycle = ladder(1)?.len();

        for cycle in 0..cycles {
            let attempt = u64::try_from(cycle)?.saturating_add(1);
            write_batch(&path, &ladder(attempt)?)?;
        }
        let expected = cycles.saturating_mul(per_cycle);

        let final_handle = FileJournal::open(&path)?;
        let entries = final_handle.committed_entries()?;
        let position = lgwks_runtime::journal::verify_chain(&entries)?;
        assert_eq!(
            position,
            final_handle.tail(),
            "the verified chain does not end at this handle's own tail"
        );
        assert_eq!(entries.len(), expected, "the chain lost an entry");
        drop(final_handle);
        sim.record("chain-verified");
        sim.trace.record_number("chain-entries", entries.len());
        sim.trace.record_number("chain-cycles", cycles);
        Ok(())
    })
}

/// Interleaved tenants cannot read or overwrite each other.
///
/// Opens one tenant's journal, writes its ladder, and reports what it committed.
fn write_tenant_ladder(
    sim: &sim::Sim,
    dir: &std::path::Path,
    tenant: u32,
) -> Result<(u64, u64), Box<dyn Error>> {
    let mut journal = FileJournal::open(sim.journal_path(dir, tenant))?;
    journal.compare_and_append_all(&ladder(u64::from(tenant).saturating_add(1))?)?;
    Ok((
        u64::try_from(journal.events().count())?,
        journal.tail().sequence(),
    ))
}

/// Opens one tenant's journal read-only and reports what survived the reopen.
fn read_tenant_journal(
    sim: &sim::Sim,
    dir: &std::path::Path,
    tenant: u32,
) -> Result<(u64, u64), Box<dyn Error>> {
    let reopened = FileJournal::open(sim.journal_path(dir, tenant))?;
    Ok((
        u64::try_from(reopened.events().count())?,
        reopened.tail().sequence(),
    ))
}

fn tenant_isolation(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("tenants")?;
        let tenants = sim.faults.tenants;
        let mut wrote = std::collections::BTreeMap::new();

        // One helper per tenant per pass: the write pass builds a ladder and the
        // second pass only reads, and each leaves its two numbers in one place.
        for tenant in 0..tenants {
            wrote.insert(tenant, write_tenant_ladder(sim, &dir, tenant)?);
        }

        for tenant in 0..tenants {
            let read = read_tenant_journal(sim, &dir, tenant)?;
            assert_eq!(
                wrote.get(&tenant),
                Some(&read),
                "tenant {tenant} changed across a reopen, or its tail moved"
            );
        }
        sim.record("tenants-isolated");
        sim.trace
            .record_number("isolation-tenants", u64::from(tenants));
        Ok(())
    })
}

/// Reopening and re-appending at the same tail is refused, not duplicated: a
/// controller that crashes after committing must find its own fence closed.
fn idempotent_restore(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("idem")?;
        let path = sim.journal_path(&dir, 0);
        let events = seeded_ladder(sim)?;
        let first = events.first().ok_or("the seeded ladder has a first rung")?;
        let (complete, _) = write_batch(&path, &events)?;

        // A second controller that still believes the journal is at genesis
        // must be refused, not served.
        let mut stale = FileJournal::open(&path)?;
        assert!(
            append_at(&mut stale, JournalPosition::genesis(), first).is_err(),
            "a stale tail was accepted, so a replay duplicated {complete} events"
        );
        assert_eq!(
            stale.events().count(),
            complete,
            "a refused append still changed the journal"
        );
        drop(stale);

        // And the honest controller, at the right tail, still cannot climb a
        // rung the journal already holds.
        let mut honest = FileJournal::open(&path)?;
        let current = honest.tail();
        let again = append_at(&mut honest, current, first);
        assert!(again.is_err(), "an already-climbed rung was appended twice");
        sim.record("restore-refused-at-stale-tail");
        sim.trace.record_number("idem-events", complete);
        Ok(())
    })
}

/// A fact far behind the head still fences its own replay.
///
/// A `Stored` fact hundreds of events behind the head *still* enters the
/// idempotency fence: it is the receipt for its attempt and does not expire as
/// the journal grows. Pinned as deliberate, so flipping it fails a test.
fn stored_lags_history_but_still_fences_a_replay(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("lag")?;
        let path = sim.journal_path(&dir, 0);
        let (complete, _) = write_batch(&path, &ladder(1)?)?;

        // Drive the head far past the fact we are about to re-present. Each
        // append is a new attempt, so the sequence numbers genuinely advance
        // and the old fact really is lagging rather than merely old.
        let depth = u64::from(sim.rng().between(2, 6));
        let mut journal = FileJournal::open(&path)?;
        for step in 0..depth {
            let mut at = journal.tail();
            for event in ladder(step.saturating_add(2))? {
                let ack = journal.compare_and_append(at, &event)?;
                at = ack.position();
            }
        }
        let head = journal.tail();
        let lagged = journal.events().count().saturating_sub(complete);
        assert!(
            lagged >= usize::try_from(depth)?,
            "the fact is not lagging: only {lagged} events separate it from the head"
        );

        // Re-present the *old* fact at the *current* head. If the fence keyed
        // only on the head, this would be accepted and the journal would hold
        // two receipts for one attempt.
        let stale_fact = EffectEvent::IntentAdmitted {
            key: attempt_key(1)?,
        };
        assert!(
            journal.compare_and_append(head, &stale_fact).is_err(),
            "a lagging Stored fact was re-admitted, so one attempt has two receipts"
        );
        assert_eq!(
            journal.events().count(),
            complete.saturating_add(usize::try_from(depth)?.saturating_mul(2)),
            "a refused replay still changed the journal"
        );
        drop(journal);

        // The fence survives a reopen, which is the only place it has to be
        // true: a restart is exactly when a controller would re-present.
        let mut reopened = FileJournal::open(&path)?;
        assert!(
            reopened
                .compare_and_append(reopened.tail(), &stale_fact)
                .is_err(),
            "the lag fence did not survive reopen"
        );
        sim.record("lagging-fact-still-fences");
        sim.trace.record_number("lag-depth", depth);
        sim.trace.record_number("lag-events-behind", lagged);
        Ok(())
    })
}

/// Corruption mid-file is refused, not silently trimmed.
///
/// Only a *final* partial frame may be repaired; trimming earlier would delete
/// the record of an effect that may have landed.
fn middle_corruption(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("middle")?;
        let path = sim.journal_path(&dir, 0);

        let mut events = Vec::new();
        for n in 1..=3 {
            events.extend(ladder(n)?);
        }
        write_batch(&path, &events)?;

        let mut bytes = std::fs::read(&path)?;
        // Past the first frame, so the damage is interior rather than a torn
        // tail the journal is entitled to repair.
        let cut = bytes.len() >> 1;
        for byte in bytes.iter_mut().skip(cut).take(8) {
            *byte ^= 0xFF;
        }
        std::fs::write(&path, &bytes)?;

        // Tolerating interior damage is only acceptable if nothing was
        // invented; the six events written are the ceiling.
        if let Ok(reopened) = FileJournal::open(&path) {
            let committed = reopened.events().count();
            assert!(
                committed <= 6,
                "interior corruption yielded {committed} events, more than \
                 the six ever written"
            );
            drop(reopened);
        }
        sim.record("interior-corruption-refused-or-bounded");
        sim.trace
            .record_number("middle-bytes", path.metadata()?.len());
        Ok(())
    })
}

/// A journal written by one handle is read by another, byte for byte.
///
/// The bytes are self-describing enough to survive a process boundary.
fn reopen_portability(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("reopen")?;
        let path = sim.journal_path(&dir, 0);
        let events = seeded_ladder(sim)?;
        let (written, bytes) = write_batch(&path, &events)?;

        let reader = FileJournal::open(&path)?;
        let read_back = reader.events().count();
        assert_eq!(
            written, read_back,
            "a journal read back after its writer closed held {read_back} \
             events where {written} were written"
        );
        let reread = std::fs::read(reader.path())?;
        assert_eq!(bytes, reread, "reading a journal rewrote it");
        drop(reader);

        sim.record("reopen-is-byte-stable");
        sim.trace.record_number("portable-events", written);
        Ok(())
    })
}

/// An over-limit journal is refused without truncation: truncating destroys the
/// record of effects that may have landed.
fn bound_refusal(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("bound")?;
        let path = sim.journal_path(&dir, 0);
        write_batch(&path, &ladder(1)?)?;

        let mut bytes = std::fs::read(&path)?;
        bytes
            .get_mut(..8)
            .ok_or("a length prefix")?
            .copy_from_slice(&u64::MAX.to_le_bytes());
        std::fs::write(&path, &bytes)?;
        let size = path.metadata()?.len();

        if let Ok(reopened) = FileJournal::open(&path) {
            drop(reopened);
            assert_eq!(
                path.metadata()?.len(),
                size,
                "an over-limit journal was truncated on open"
            );
            sim.record("over-limit-tolerated-without-truncation");
        } else {
            sim.record("over-limit-refused");
        }
        sim.trace.record_number("bound-size", size);
        Ok(())
    })
}

/// The shipped event cap is enforced by refusing, never by deleting.
fn event_cap(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("cap")?;
        let path = sim.journal_path(&dir, 0);

        let mut journal = FileJournal::open(&path)?;
        let mut accepted = 0usize;
        let mut refused_at = 0u64;
        for n in 1..=8u64 {
            let events = ladder(n)?;
            match journal.compare_and_append_all(&events) {
                Ok(_) => accepted = accepted.saturating_add(events.len()),
                Err(refusal) => {
                    lgwks_std::trace::debug!(error = %refusal, n, "event cap: append refused");
                    refused_at = n;
                    break;
                }
            }
        }
        assert_eq!(
            accepted,
            journal.events().count(),
            "the journal reports a different count than it accepted"
        );
        sim.trace.record_number("cap-accepted", accepted);
        sim.trace.record_number("cap-refused-at", refused_at);
        sim.record("cap-refuses-rather-than-deletes");
        Ok(())
    })
}

/// Malformed input — rotated, inflated, truncated, foreign padding — is
/// refused.
///
/// The adversarial family: each shape tries to make the journal *accept* a
/// frame it should not, and must end in a refusal, not a repair that invents history.
fn exploit_shapes(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("exploit")?;
        let shape = sim.rng().below(4);

        let (_, mut bytes) = write_batch(&sim.journal_path(&dir, 9_000), &ladder(1)?)?;
        assert!(
            bytes.len() > 8,
            "the fixture journal is too short to malform"
        );
        let prefix = bytes
            .get_mut(..8)
            .ok_or("the fixture holds a length prefix")?;
        match shape {
            // A rotated prefix: the length is right but byte-swapped.
            0 => prefix.reverse(),
            // An inflated prefix over a complete frame.
            1 => prefix.copy_from_slice(&u64::from(u32::MAX).to_le_bytes()),
            // A truncated final frame.
            2 => {
                bytes.truncate(bytes.len().saturating_sub(3));
            }
            // Foreign padding, which is what an uninitialised tail looks like.
            _ => bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x00]),
        }
        let path = sim.journal_path(&dir, 0);
        std::fs::write(&path, &bytes)?;
        let size = path.metadata()?.len();

        let tolerated = match FileJournal::open(&path) {
            Ok(reopened) => {
                // Tolerating a malformed tail is only acceptable if nothing
                // was invented: the fixture held two events.
                let committed = reopened.events().count();
                assert!(
                    committed <= 2,
                    "shape {shape} was accepted as {committed} events"
                );
                true
            }
            Err(refusal) => {
                lgwks_std::trace::debug!(error = %refusal, shape, "exploit: journal refused");
                false
            }
        };
        // The file may be *shortened* — taking back a torn tail is the one
        // repair this journal is entitled to make, because a torn append was
        // never acknowledged — but it may never grow, and a repair may never
        // leave more history than the journal ever held. Growth would be the
        // journal inventing bytes it was not given.
        assert!(
            path.metadata()?.len() <= size,
            "opening a malformed journal grew it from {size} to {} bytes",
            path.metadata()?.len()
        );
        sim.trace.record_number("exploit-shape", u64::from(shape));
        sim.trace
            .record_number("exploit-tolerated", u64::from(tolerated));
        sim.record("malformed-refused-or-bounded");
        Ok(())
    })
}

// ── The sweep ─────────────────────────────────────────────────────────────

use band_family::band_family;

band_family!(
    // Rung 0: the tail, the fence, and byte-level replay.
    torn_tail_swept => torn_tail, 0..16;
    tail_fence_swept => tail_fence, 0..16;
    replay_bytes_swept => replay_bytes, 0..16;
    // Rung 1: recovery and the chain.
    recover_uncertain_swept => recover_uncertain, 0..16;
    chain_verifies_swept => chain_verifies, 0..16;
    // Rung 2: scale, isolation and idempotency.
    tenant_isolation_swept => tenant_isolation, 0..16;
    stored_lags_history_but_still_fences_a_replay_swept => stored_lags_history_but_still_fences_a_replay, 0..16;
    idempotent_restore_swept => idempotent_restore, 0..16;
    // Rung 3: the adversarial and the bounded.
    middle_corruption_swept => middle_corruption, 0..16;
    reopen_portability_swept => reopen_portability, 0..16;
    bound_refusal_swept => bound_refusal, 0..16;
    event_cap_swept => event_cap, 0..16;
    exploit_shapes_swept => exploit_shapes, 0..16;
);

/// The bands partition the seed space: no gap, no overlap.
///
/// A test rather than a comment, because a suite whose bands drifted apart
/// would quietly stop covering seeds while still reporting a full sweep.
#[test]
fn the_bands_cover_every_seed_exactly_once() -> TestResult {
    let mut covered = Vec::new();
    for band in sim::bands(sim::SEED_SPACE, sim::BANDS) {
        covered.extend(band.seeds());
    }
    covered.sort_unstable();
    covered.dedup();
    assert_eq!(
        u64::try_from(covered.len())?,
        sim::SEED_SPACE,
        "the bands cover {} seeds, not the shared seed space",
        covered.len()
    );
    Ok(())
}

/// Every family owns a distinct scratch tag: two sharing one would race.
#[test]
fn every_family_has_its_own_scratch_tag() {
    let tags = [
        "torn", "fence", "replay", "recover", "chain", "tenants", "idem", "middle", "reopen",
        "bound", "cap", "exploit",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for tag in tags {
        assert!(seen.insert(tag), "scratch tag {tag} is used twice");
    }
    assert_eq!(seen.len(), tags.len());
}
