//! Simulation family: a journal reads, repairs and continues its own locked file.
//!
//! A held journal reads its file while it holds the lock, and cuts a torn tail
//! under it. Windows refuses both to the wrong handle: its lock refuses every read
//! but the locker's (os error 33), and an append-only handle may not truncate (os
//! error 5). Unix refuses neither, so the job that runs this family on Windows is
//! the one that can see the defect (#1443).
//!
//! | Family | Property it pins |
//! |---|---|
//! | `reopened` | every reopen holds each acknowledged record, repairs nothing, and refuses a second opener while it is held |
//! | `torn_tails` | a last frame cut at every byte reopens as the frames before it, cut on the disk, and the next append lands there |
//! | `read_while_appending` | a replay begun before an append yields its own prefix, whatever is read or appended between its steps |
//! | `a_closed_journal_reopens` | every reopen is let in while other threads start commands |
//! | `continued` | a sealed journal's successor holds the rest, and a held successor still supersedes its predecessor |
//!
//! No file is read through `std::fs` while a journal holds it: on Windows that is
//! the refusal under test. Same seed, same trace hash.

use std::error::Error;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Waker};

use lgwks_runtime::journal::{
    ContinuationPolicy, EffectEvent, EffectJournal as _, FileJournal, JournalError, RecordJournal,
};

use crate::band_family;
use crate::sim::{self, Band, Sim, rig::ladder};

#[cfg(unix)]
mod sim_dropped_lock;

type TestResult = Result<(), Box<dyn Error>>;

/// The record these journals hold: seeded bytes.
type Bytes = Vec<u8>;

/// One seeded record of up to 40 bytes.
fn record(sim: &mut Sim) -> Result<Bytes, Box<dyn Error>> {
    let length = sim.rng().below(40);
    let mut bytes = Vec::new();
    for _ in 0..length {
        bytes.push(u8::try_from(sim.rng().below(256))?);
    }
    Ok(bytes)
}

/// Append one seeded record at the tail, and to the model it is checked against.
fn append(sim: &mut Sim, journal: &mut RecordJournal<Bytes>, model: &mut Vec<Bytes>) -> TestResult {
    let next = record(sim)?;
    journal.compare_and_append(journal.tail(), &next)?;
    model.push(next);
    Ok(())
}

/// Every record this journal streams back, in order.
fn streamed(journal: &RecordJournal<Bytes>) -> Result<Vec<Bytes>, Box<dyn Error>> {
    let mut held = Vec::new();
    for entry in journal.replay()? {
        held.push(entry?.record().clone());
    }
    Ok(held)
}

/// Every event this journal streams back, in order.
fn events(journal: &FileJournal) -> Result<Vec<EffectEvent>, Box<dyn Error>> {
    Ok(journal.replay()?.collect::<Result<_, _>>()?)
}

/// Require that nobody else can open the journal at `path` while it is held.
fn refuses_a_second_opener(path: &Path) {
    let record = RecordJournal::<Bytes>::open(path).map(|_| ());
    assert!(
        matches!(record, Err(JournalError::Locked { .. })),
        "a second record journal opened a held file: {record:?}"
    );
    let effect = FileJournal::open(path).map(|_| ());
    assert!(
        matches!(effect, Err(JournalError::Locked { .. })),
        "a second effect journal opened a held file: {effect:?}"
    );
}

/// Both journals hold every acknowledged record over seeded reopens, and refuse a
/// second opener before and after their own reads and appends.
fn reopened(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("reopened")?;
        let (records, effects) = (sim.journal_path(&dir, 0), sim.journal_path(&dir, 1));
        let (mut model, mut walked) = (Vec::new(), Vec::new());
        let rounds = sim.rng().between(2, 5);
        for round in 0..rounds {
            let mut journal = RecordJournal::<Bytes>::open(&records)?;
            assert!(!journal.torn_tail_repaired(), "a clean close left no tail");
            assert_eq!(streamed(&journal)?, model, "the records a reopen holds");
            refuses_a_second_opener(&records);
            for _ in 0..sim.rng().between(1, 4) {
                append(sim, &mut journal, &mut model)?;
            }
            assert_eq!(streamed(&journal)?, model, "the records after an append");
            refuses_a_second_opener(&records);

            let mut journal = FileJournal::open(&effects)?;
            assert!(!journal.torn_tail_repaired(), "a clean close left no tail");
            assert_eq!(events(&journal)?, walked, "the events a reopen holds");
            refuses_a_second_opener(&effects);
            for event in ladder(u64::from(round).saturating_add(1))? {
                journal.compare_and_append(journal.tail(), &event)?;
                walked.push(event);
            }
            assert_eq!(events(&journal)?, walked, "the events after an append");
            refuses_a_second_opener(&effects);
        }
        sim.trace.record_number("reopened-records", model.len());
        sim.trace.record_number("reopened-events", walked.len());
        Ok(())
    })
}

/// A kill can leave any prefix of the last frame. Each reopens as the frames before
/// it, the file is cut back to them, and a new append lands where the cut left off.
fn torn_tails(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("torn")?;
        let path = sim.journal_path(&dir, 0);
        let mut model = Vec::new();
        let mut journal = RecordJournal::<Bytes>::open(&path)?;
        for _ in 0..sim.rng().between(0, 4) {
            append(sim, &mut journal, &mut model)?;
        }
        drop(journal);
        let whole = std::fs::read(&path)?;
        let last = record(sim)?;
        let mut journal = RecordJournal::<Bytes>::open(&path)?;
        journal.compare_and_append(journal.tail(), &last)?;
        drop(journal);
        let full = std::fs::read(&path)?;
        for cut in whole.len().saturating_add(1)..full.len() {
            std::fs::write(&path, full.get(..cut).ok_or("the cut is in the file")?)?;
            let journal = RecordJournal::<Bytes>::open(&path)?;
            assert!(journal.torn_tail_repaired(), "cut {cut} left a torn tail");
            assert_eq!(streamed(&journal)?, model, "cut {cut}: the frames before");
            refuses_a_second_opener(&path);
            drop(journal);
            assert_eq!(std::fs::read(&path)?, whole, "cut {cut}: the file's bytes");
            // Torn again, and this time the handle that cut it goes on appending.
            std::fs::write(&path, full.get(..cut).ok_or("the cut is in the file")?)?;
            let mut journal = RecordJournal::<Bytes>::open(&path)?;
            journal.compare_and_append(journal.tail(), &last)?;
            drop(journal);
            assert_eq!(std::fs::read(&path)?, full, "cut {cut}: the append's place");
        }
        sim.trace.record_number("torn-record-bytes", full.len());
        Ok(())
    })
}

/// The effect journal's own torn tails, each cut of its last frame once.
fn torn_effect_tails(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("torn-effects")?;
        let path = sim.journal_path(&dir, 0);
        let mut walked = ladder(u64::from(sim.rng().between(1, 9)))?;
        walked.truncate(usize::try_from(sim.rng().between(1, 4))?);
        let last = walked.pop().ok_or("a ladder has a first rung")?;
        let mut journal = FileJournal::open(&path)?;
        journal.compare_and_append_all(&walked)?;
        drop(journal);
        let whole = std::fs::read(&path)?;
        let mut journal = FileJournal::open(&path)?;
        journal.compare_and_append(journal.tail(), &last)?;
        drop(journal);
        let full = std::fs::read(&path)?;
        for cut in whole.len().saturating_add(1)..full.len() {
            std::fs::write(&path, full.get(..cut).ok_or("the cut is in the file")?)?;
            let mut journal = FileJournal::open(&path)?;
            assert!(journal.torn_tail_repaired(), "cut {cut} left a torn tail");
            assert_eq!(events(&journal)?, walked, "cut {cut}: the frames before");
            journal.compare_and_append(journal.tail(), &last)?;
            drop(journal);
            assert_eq!(std::fs::read(&path)?, full, "cut {cut}: the append's place");
        }
        sim.trace.record_number("torn-effect-bytes", full.len());
        Ok(())
    })
}

/// Seeded steps of three readers and one writer over one held journal. Each reader
/// has its own place, so no step moves another's, and no read moves an append.
fn read_while_appending(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("reading")?;
        let path = sim.journal_path(&dir, 0);
        let mut model = Vec::new();
        let mut journal = RecordJournal::<Bytes>::open(&path)?;
        for _ in 0..sim.rng().between(3, 6) {
            append(sim, &mut journal, &mut model)?;
        }
        let begun = model.len();
        let mut readers = [
            (journal.replay()?, 0_usize),
            (journal.replay()?, 0),
            (journal.replay()?, 0),
        ];
        for _ in 0..40 {
            let pick = usize::try_from(sim.rng().below(5))?;
            if let Some(&mut (ref mut replay, ref mut at)) = readers.get_mut(pick) {
                match replay.next() {
                    Some(entry) => {
                        let entry = entry?;
                        assert_eq!(Some(entry.record()), model.get(*at), "reader {pick}");
                        *at = at.saturating_add(1);
                    }
                    None => assert_eq!(*at, begun, "reader {pick} ended off its prefix"),
                }
            } else if pick == 3 {
                append(sim, &mut journal, &mut model)?;
            } else {
                let after = usize::try_from(sim.rng().below(u32::try_from(model.len())?))?;
                let page = journal.page(u64::try_from(after)?, 2)?;
                let read: Vec<&Bytes> = page.iter().map(|entry| entry.record()).collect();
                let expected: Vec<&Bytes> = model.iter().skip(after).take(2).collect();
                assert_eq!(read, expected, "the page after {after}");
            }
        }
        // A replay outlives its journal without keeping the lock.
        drop(journal);
        let reopened = RecordJournal::<Bytes>::open(&path)?;
        assert_eq!(streamed(&reopened)?, model, "the file every step left");
        drop(readers);
        refuses_a_second_opener(&path);
        drop(reopened);
        sim.trace.record_number("read-while-appending", model.len());
        Ok(())
    })
}

/// A second thread streams the journal from its first record to its tail, over and
/// over, while this one appends: no read sees another's place or a half-written frame.
#[test]
fn a_reader_thread_streams_whole_prefixes_while_the_owner_appends() -> TestResult {
    let path = crate::journal_fixtures::scratch("reader-thread");
    let _guard = crate::journal_fixtures::TempGuard(path.clone());
    let mut journal = RecordJournal::<u64>::open(&path)?;
    let (replays, streams) = std::sync::mpsc::sync_channel(4);
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || -> Result<u64, JournalError> {
            let mut read = 0_u64;
            for (length, replay) in streams {
                let mut next = 0_u64;
                let stream: lgwks_runtime::journal::RecordReplay<u64> = replay;
                for entry in stream {
                    assert_eq!(*entry?.record(), next, "a replay's next record");
                    next = next.saturating_add(1);
                }
                assert_eq!(next, length, "a replay ends at the tail it began with");
                read = read.saturating_add(1);
            }
            Ok(read)
        });
        for value in 0..200_u64 {
            journal.compare_and_append(journal.tail(), &value)?;
            replays.send((value.saturating_add(1), journal.replay()?))?;
        }
        drop(replays);
        let read = reader.join().map_err(sim::panicked)??;
        assert_eq!(read, 200, "every replay was read to its end");
        Ok(())
    })
}

/// An append still on its way when its journal drops lands whole before anyone else
/// may open the file: the next opener holds it.
///
/// The stalled journal runs nothing before its close, so the append is always in
/// flight at the drop. Openers race the drop; one that got in early would hold a
/// file without the append, and on Windows its lock would refuse the write.
#[test]
fn an_opener_waits_for_the_append_its_holder_dropped_in_flight() -> TestResult {
    let dir = crate::journal_fixtures::scratch_dir("dropped-in-flight")?;
    let _guard = crate::journal_fixtures::TempGuard(dir.clone());
    let first = *ladder(1)?.first().ok_or("a ladder has a first rung")?;
    for round in 0..20_u32 {
        let path = dir.join(round.to_string());
        let mut journal = FileJournal::open_with_stalled_storage(&path)?;
        let tail = journal.tail();
        let mut append = journal.compare_and_append_async(tail, &first);
        let polled = append
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        assert!(polled.is_pending(), "a stalled append answers nobody");
        drop(append);
        refuses_a_second_opener(&path);
        let next = std::thread::scope(|scope| {
            let holder = scope.spawn(move || drop(journal));
            let next = loop {
                match FileJournal::open(&path) {
                    Err(JournalError::Locked { .. }) => std::thread::yield_now(),
                    answer => break answer,
                }
            };
            holder.join().map_err(sim::panicked)?;
            next.map_err(Box::<dyn Error>::from)
        })?;
        assert!(!next.torn_tail_repaired(), "round {round}: a torn append");
        assert_eq!(events(&next)?, [first], "round {round}: the append");
    }
    Ok(())
}

/// A policy under which any journal may continue.
fn at_once() -> Result<ContinuationPolicy, JournalError> {
    ContinuationPolicy::new(1, 1)
}

/// Both journals seal into a successor that holds the rest. While that successor is
/// held its predecessor still answers `Superseded`, and never repairs the seal away.
fn continued(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let dir = sim.scratch("continued")?;
        let path = sim.journal_path(&dir, 0);
        let mut model = Vec::new();
        let mut first = RecordJournal::<Bytes>::open_continuing(&path, at_once()?)?;
        for _ in 0..sim.rng().between(1, 4) {
            append(sim, &mut first, &mut model)?;
        }
        let checkpoint = record(sim)?;
        let mut second = first
            .continue_with(&checkpoint)?
            .ok_or("a continuing journal hands back its successor")?;
        assert_eq!(streamed(&first)?, model, "the sealed handle's own records");
        drop(first);
        let sealed = std::fs::read(&path)?;
        let mut rest = vec![checkpoint];
        append(sim, &mut second, &mut rest)?;
        let answer = RecordJournal::<Bytes>::open(&path).map(|_| ());
        assert!(
            matches!(answer, Err(JournalError::Superseded { .. })),
            "a held successor supersedes its predecessor: {answer:?}"
        );
        assert_eq!(std::fs::read(&path)?, sealed, "the predecessor's bytes");
        let walk = RecordJournal::<Bytes>::open_active(&path, at_once()?).map(|_| ());
        assert!(
            matches!(walk, Err(JournalError::Locked { .. })),
            "the walk ends at the held successor: {walk:?}"
        );
        drop(second);
        let active = RecordJournal::<Bytes>::open_active(&path, at_once()?)?;
        assert_eq!(streamed(&active)?, rest, "the live journal's records");
        drop(active);

        let path = sim.journal_path(&dir, 1);
        let mut first = FileJournal::open_continuing_with(&path, at_once()?)?;
        first.compare_and_append_all(&ladder(1)?)?;
        let mut second = first
            .continue_as_file()?
            .ok_or("a continuing journal hands back its successor")?;
        drop(first);
        let sealed = std::fs::read(&path)?;
        let rest = ladder(2)?;
        second.compare_and_append_all(&rest)?;
        let answer = FileJournal::open(&path).map(|_| ());
        assert!(
            matches!(answer, Err(JournalError::Superseded { .. })),
            "a held successor supersedes its predecessor: {answer:?}"
        );
        assert_eq!(std::fs::read(&path)?, sealed, "the predecessor's bytes");
        drop(second);
        let active = FileJournal::open_active(&path)?;
        assert_eq!(events(&active)?, rest, "the live journal's events");
        sim.trace.record_number("continued-records", model.len());
        Ok(())
    })
}

/// A successor that is locked but too short to hold the seal proves no owner: the
/// open is refused as the device's error and no byte moves, until its bytes can be
/// read and show that the seal never committed.
#[cfg(windows)]
#[test]
fn a_locked_successor_too_short_for_the_seal_is_an_error_and_never_an_authority() -> TestResult {
    let dir = crate::journal_fixtures::scratch_dir("short-successor")?;
    let _guard = crate::journal_fixtures::TempGuard(dir.clone());
    let path = dir.join("journal");
    let mut journal = RecordJournal::<u64>::open_continuing(&path, at_once()?)?;
    journal.compare_and_append(journal.tail(), &7)?;
    let acknowledged = journal.tail();
    journal.arm_seal_pause(lgwks_runtime::journal::SealPause::AfterSuccessorWrite);
    let paused = journal.continue_with(&8).map(|_| ());
    assert!(
        matches!(paused, Err(JournalError::ContinuationPaused { .. })),
        "the seal stops after its successor is written: {paused:?}"
    );
    drop(journal);
    let sealed = std::fs::read(&path)?;
    let successor = match RecordJournal::<u64>::open(&path) {
        Err(JournalError::Superseded { path }) => path,
        other => return Err(format!("the whole successor is authoritative: {other:?}").into()),
    };
    std::fs::write(&successor, b"torn")?;
    let holder = std::fs::File::open(&successor)?;
    holder.try_lock()?;
    let answer = RecordJournal::<u64>::open(&path).map(|_| ());
    assert!(
        matches!(answer, Err(JournalError::Storage(_))),
        "a short successor nobody can read: {answer:?}"
    );
    assert_eq!(std::fs::read(&path)?, sealed, "the predecessor's bytes");
    drop(holder);
    let journal = RecordJournal::<u64>::open(&path)?;
    assert_eq!(
        journal.tail(),
        acknowledged,
        "the uncommitted seal is taken back"
    );
    Ok(())
}

/// Raised when it drops, so the threads that start commands end however the reopens do.
#[cfg(unix)]
struct Raise<'a>(&'a AtomicBool);

#[cfg(unix)]
impl Drop for Raise<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Every reopen is let in, and holds each record, while other threads start commands: a child
/// holds a copy of each open descriptor from its fork to its exec, and a closed journal's lock is
/// not in it (#1467).
#[cfg(unix)]
#[test]
fn a_closed_journal_reopens_while_other_threads_start_commands() -> TestResult {
    sim::assert_replays(Band::new(0, 1), |sim| {
        let dir = sim.scratch("forked")?;
        let (records, effects) = (sim.journal_path(&dir, 0), sim.journal_path(&dir, 1));
        let mut model = Vec::new();
        let done = AtomicBool::new(false);
        let start_commands = || -> std::io::Result<()> {
            while !done.load(Ordering::Acquire) {
                Command::new("true").status()?;
            }
            Ok(())
        };
        std::thread::scope(|scope| -> TestResult {
            let starters: Vec<_> = (0..3).map(|_| scope.spawn(start_commands)).collect();
            let raise = Raise(&done);
            for round in 0..400 {
                let mut journal = RecordJournal::<Bytes>::open(&records)
                    .map_err(|refusal| format!("reopen {round}: {refusal}"))?;
                append(sim, &mut journal, &mut model)?;
                drop(journal);
                let effect = FileJournal::open(&effects).map(drop);
                assert!(effect.is_ok(), "reopen {round}: {effect:?}");
            }
            drop(raise);
            for starter in starters {
                starter
                    .join()
                    .map_err(|panic| format!("a starter panicked: {panic:?}"))??;
            }
            Ok(())
        })?;
        let held = streamed(&RecordJournal::<Bytes>::open(&records)?)?;
        assert_eq!(held, model, "every record of every round");
        sim.trace.record_number("forked-records", held.len());
        Ok(())
    })
}

band_family::band_family! {
    every_reopen_holds_each_record_and_refuses_a_second_opener => reopened, 0..2;
    a_replay_keeps_its_place_while_the_journal_appends => read_while_appending, 0..2;
    a_held_successor_still_supersedes_its_predecessor => continued, 0..1;
}

/// Two seeds, each run twice: a cut costs two or three synced opens, and there is
/// one for every byte of the frame.
const TORN: Band = Band::new(0, 2);

/// Every cut of a record journal's last frame.
#[test]
fn a_record_torn_at_every_byte_is_cut_and_appended_after() -> TestResult {
    torn_tails(TORN)
}

/// Every cut of an effect journal's last frame.
#[test]
fn an_event_torn_at_every_byte_is_cut_and_appended_after() -> TestResult {
    torn_effect_tails(TORN)
}
