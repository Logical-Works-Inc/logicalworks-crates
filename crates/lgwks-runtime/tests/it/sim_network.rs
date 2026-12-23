//! The durable journal behind a network that drops, repeats and reorders.
//!
//! The network is virtual, so one seed is one disaster and it replays. The
//! journal is the shipped [`FileJournal`] on a real file: it alone decides
//! whether a repeat is a second fact.

use crate::sim;

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

use lgwks_runtime::journal::{EffectEvent, EffectJournal, FileJournal, verify_chain};

use sim::rig::ladder;
use sim::{Band, Sim};

type TestResult = Result<(), Box<dyn Error>>;

/// The seeds each test sweeps.
const SEEDS: Band = Band::new(0, 128);

/// The journal events message `id` stands for.
fn events_of(id: u32) -> Result<Vec<EffectEvent>, Box<dyn Error>> {
    ladder(u64::from(id).saturating_add(1))
}

/// Send messages `0..count` with seeded jitter, then collect them tick by tick
/// in arrival order, long enough for every repeat to land.
fn arrivals(sim: &mut Sim, count: u32) -> Result<Vec<u32>, Box<dyn Error>> {
    for id in 0..count {
        let due = sim
            .clock
            .now()
            .saturating_add(u64::from(sim.rng().below(16)));
        sim.send(0, 1, id.to_be_bytes().to_vec(), due);
    }
    let mut arrived = Vec::new();
    for _ in 0..64 {
        for envelope in sim.advance_and_drain(1) {
            arrived.push(u32::from_be_bytes(envelope.body().try_into()?));
        }
    }
    Ok(arrived)
}

/// Offer every arrival to the journal at `path`, repeats included, and return
/// how many events it then holds.
fn apply(path: &Path, arrived: &[u32]) -> Result<usize, Box<dyn Error>> {
    let mut journal = FileJournal::open(path)?;
    for id in arrived {
        if let Err(refusal) = journal.compare_and_append_all(&events_of(*id)?) {
            lgwks_std::trace::debug!("a delivery the journal refused: {refusal}");
        }
    }
    Ok(journal.events().count())
}

/// Assert the chain on disk verifies up to the tail a fresh handle reads.
fn assert_chain_verifies(path: &Path) -> TestResult {
    let reopened = FileJournal::open(path)?;
    assert_eq!(
        verify_chain(&reopened.committed_entries()?)?,
        reopened.tail(),
        "the verified chain must end at the journal's own tail"
    );
    Ok(())
}

#[test]
fn repeated_and_reordered_messages_are_each_recorded_once() -> TestResult {
    let rungs = events_of(0)?.len();
    let (mut repeats, mut reorders) = (0_usize, 0_usize);
    sim::assert_replays(SEEDS, |sim| {
        let dir = sim.scratch("net-once")?;
        let path = sim.journal_path(&dir, 0);
        let count = sim.rng().between(2, 8);
        let arrived = arrivals(sim, count)?;
        let distinct: BTreeSet<u32> = arrived.iter().copied().collect();
        repeats = repeats.saturating_add(arrived.len().saturating_sub(distinct.len()));
        reorders = reorders.saturating_add(usize::from(!arrived.is_sorted()));

        let held = apply(&path, &arrived)?;
        assert_eq!(
            held,
            distinct.len().saturating_mul(rungs),
            "seed {}: each distinct message of {arrived:?} is one fact",
            sim.seed
        );
        assert_chain_verifies(&path)?;
        sim.trace.record_number("held", held);
        Ok(())
    })?;
    assert!(repeats > 0, "the sweep never delivered a repeat");
    assert!(reorders > 0, "the sweep never delivered out of order");
    Ok(())
}

#[test]
fn a_message_sent_again_after_a_reopen_adds_nothing() -> TestResult {
    let rungs = events_of(0)?.len();
    sim::assert_replays(SEEDS, |sim| {
        let dir = sim.scratch("net-again")?;
        let path = sim.journal_path(&dir, 0);
        let id = sim.rng().below(8);
        assert_eq!(apply(&path, &[id])?, rungs, "the first send is recorded");
        assert_eq!(apply(&path, &[id])?, rungs, "the second send adds nothing");
        assert_chain_verifies(&path)?;
        sim.trace.record_number("id", u64::from(id));
        Ok(())
    })
}

#[test]
fn a_late_message_extends_the_chain_it_finds() -> TestResult {
    let rungs = events_of(0)?.len();
    let mut landed = 0_usize;
    sim::assert_replays(SEEDS, |sim| {
        let dir = sim.scratch("net-late")?;
        let path = sim.journal_path(&dir, 0);
        let count = sim.rng().between(1, 6);
        let early = arrivals(sim, count)?;
        let before = apply(&path, &early)?;

        sim.send_now(0, 1, count.to_be_bytes().to_vec());
        let late = sim.advance_and_drain(8192).len();
        landed = landed.saturating_add(late);
        let after = apply(&path, &vec![count; late])?;
        assert_eq!(
            after,
            before.saturating_add(late.saturating_mul(rungs)),
            "seed {}: the late message is added to the {before} events before it",
            sim.seed
        );
        assert_chain_verifies(&path)?;
        sim.trace.record_number("after", after);
        Ok(())
    })?;
    assert!(landed > 0, "the sweep never delivered a late message");
    Ok(())
}
