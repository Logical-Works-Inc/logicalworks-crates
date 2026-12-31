//! What a dropped file lock owes the next caller while other threads start commands (#1467).
//!
//! A child holds a copy of each open descriptor from its fork to its exec, so every
//! story here runs beside threads that start commands.

use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lgwks_runtime::journal::{ContinuationPolicy, FileJournal, JournalError, RecordJournal};
use lgwks_runtime::tenant_store::{TenantStore, TenantStoreError};

use super::Raise;
use crate::sim::{self, Band};

type TestResult = Result<(), Box<dyn Error>>;

/// Rounds of one story: enough for a fork to land between a drop and the next open.
const ROUNDS: u64 = 150;

/// Run `story` while three threads start commands.
fn under_commands(story: impl FnOnce() -> TestResult) -> TestResult {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| -> TestResult {
        let start = || -> std::io::Result<()> {
            while !done.load(Ordering::Acquire) {
                std::process::Command::new("true").status()?;
            }
            Ok(())
        };
        let starters: Vec<_> = (0..3).map(|_| scope.spawn(start)).collect();
        let raise = Raise(&done);
        let told = story().map_err(|error| error.to_string());
        drop(raise);
        for starter in starters {
            starter.join().map_err(sim::panicked)??;
        }
        Ok(told?)
    })
}

/// An agent that retries a refused open forty times is told the same reason every time,
/// never that another writer holds a file nobody holds, and no byte of the file moves.
#[test]
fn a_refused_open_retried_keeps_its_reason_and_holds_nothing() -> TestResult {
    sim::assert_replays(Band::new(0, 1), |sim| {
        let dir = sim.scratch("refused")?;
        let (sealed, plain) = (sim.journal_path(&dir, 0), sim.journal_path(&dir, 1));
        let at_once = ContinuationPolicy::new(1, 1)?;
        let mut first = RecordJournal::<u64>::open_continuing(&sealed, at_once)?;
        first.compare_and_append(first.tail(), &7)?;
        let second = first.continue_with(&8)?.ok_or("a successor")?;
        drop((first, second));
        let mut records = RecordJournal::<Vec<u8>>::open(&plain)?;
        records.compare_and_append(records.tail(), &vec![0xA5; 33])?;
        drop(records);
        let before = (std::fs::read(&sealed)?, std::fs::read(&plain)?);
        under_commands(|| {
            let mut reasons = Vec::new();
            for round in 0..ROUNDS {
                let superseded = match RecordJournal::<u64>::open(&sealed) {
                    Err(error @ JournalError::Superseded { .. }) => error.to_string(),
                    other => return Err(format!("round {round}: {:?}", other.map(drop)).into()),
                };
                let foreign = match FileJournal::open(&plain) {
                    Err(JournalError::Locked { .. }) => {
                        return Err(format!("round {round}: nobody holds it").into());
                    }
                    Err(error) => error.to_string(),
                    Ok(_) => return Err("a record journal opened as an effect journal".into()),
                };
                reasons.push((superseded, foreign));
                let active = RecordJournal::<u64>::open_active(&sealed, at_once)
                    .map_err(|error| format!("round {round}: the walk: {error}"))?;
                assert_eq!(active.replay()?.count(), 1, "round {round}: the checkpoint");
            }
            reasons.dedup();
            assert_eq!(reasons.len(), 1, "one reason for every retry: {reasons:?}");
            Ok(())
        })?;
        let after = (std::fs::read(&sealed)?, std::fs::read(&plain)?);
        assert_eq!(after, before, "a refused open moves no byte");
        sim.trace.record_number("refused-bytes", before.0.len());
        Ok(())
    })
}

/// A screen still scrolling an old replay while its journal is closed and reopened: the
/// reopen is let in at once, and the old replay ends where it began.
#[test]
fn a_replay_kept_past_its_journal_holds_no_lock() -> TestResult {
    sim::assert_replays(Band::new(0, 1), |sim| {
        let dir = sim.scratch("kept")?;
        let path = sim.journal_path(&dir, 0);
        under_commands(|| {
            let mut kept = Vec::new();
            for round in 0..ROUNDS {
                let mut journal = RecordJournal::<u64>::open(&path)
                    .map_err(|error| format!("reopen {round}: {error}"))?;
                journal.compare_and_append(journal.tail(), &round)?;
                kept.push(journal.replay()?);
            }
            for (length, replay) in (1_u64..).zip(kept) {
                let mut read = Vec::new();
                for entry in replay {
                    read.push(*entry?.record());
                }
                assert_eq!(read, (0..length).collect::<Vec<_>>(), "replay {length}");
            }
            Ok(())
        })?;
        sim.trace
            .record_number("kept-replays", usize::try_from(ROUNDS)?);
        Ok(())
    })
}

/// Four copies of one agent append to one journal, each closing it after a write: every
/// refusal is `Locked`, and every acknowledged record is there exactly once.
#[test]
fn copies_of_one_agent_take_turns_and_lose_nothing() -> TestResult {
    sim::assert_replays(Band::new(0, 1), |sim| {
        let dir = sim.scratch("turns")?;
        let path = sim.journal_path(&dir, 0);
        let each = 40_u64;
        under_commands(|| {
            std::thread::scope(|scope| -> TestResult {
                let path = &path;
                let agents: Vec<_> = (0..4_u64)
                    .map(|agent| {
                        scope.spawn(move || -> Result<(), JournalError> {
                            let mut next = 0;
                            while next < each {
                                match RecordJournal::<u64>::open(path) {
                                    Ok(mut journal) => {
                                        let value = agent * each + next;
                                        journal.compare_and_append(journal.tail(), &value)?;
                                        next += 1;
                                    }
                                    Err(JournalError::Locked { .. }) => std::thread::yield_now(),
                                    Err(error) => return Err(error),
                                }
                            }
                            Ok(())
                        })
                    })
                    .collect();
                for agent in agents {
                    agent.join().map_err(sim::panicked)??;
                }
                Ok(())
            })
        })?;
        let mut held = Vec::new();
        for entry in RecordJournal::<u64>::open(&path)?.replay()? {
            held.push(*entry?.record());
        }
        held.sort_unstable();
        assert_eq!(held, (0..4 * each).collect::<Vec<_>>(), "each once");
        sim.trace.record_number("turn-records", held.len());
        Ok(())
    })
}

/// Two hosts' handles on one tenant store write and read in turn: a lock one of them let
/// go never keeps the other waiting, and a refused second `init` leaves it free too.
#[test]
fn a_tenant_store_let_go_is_free_for_the_next_handle() -> TestResult {
    sim::assert_replays(Band::new(0, 1), |sim| {
        let dir = sim.scratch("tenants")?;
        under_commands(|| {
            let wait = Duration::from_secs(20);
            let first = TenantStore::open_with_busy_timeout(&dir, wait)?;
            let second = TenantStore::open_with_busy_timeout(&dir, wait)?;
            for round in 0..ROUNDS {
                let tenant = format!("tenant-{round}");
                first.init_policy(&tenant, "[]", 1, "2026-12-30T00:00:00Z")?;
                let again = second.init_policy(&tenant, "[]", 2, "2026-12-30T00:00:01Z");
                assert!(
                    matches!(again, Err(TenantStoreError::AlreadyInitialised { .. })),
                    "round {round}: {again:?}"
                );
                assert!(second.policy(&tenant)?.is_some(), "round {round}: read");
            }
            Ok(())
        })?;
        sim.trace
            .record_number("tenant-rounds", usize::try_from(ROUNDS)?);
        Ok(())
    })
}
