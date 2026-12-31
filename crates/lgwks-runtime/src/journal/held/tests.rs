//! The order a held file lets go in: the append in flight first, then the lock.

#[cfg(test)]
use super::{HeldFile, append_at, claim};
use crate::journal::file::{SealOutcome, tests::scratch};
use crate::journal::owner::Stage;
use crate::journal::{FileJournal, JournalError, RecordJournal};
use std::error::Error;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// What the append in flight adds to the file.
const TAIL: &[u8] = b"in flight";

/// Drop `holder` with an append in flight, and open the file from inside it.
///
/// The append's own step waits until the drop has reached its storage, so whatever
/// a drop does before that has happened, and whatever it does after waits for this
/// step. An unlock on the wrong side lets the open in. No clock takes part.
///
fn a_drop_keeps_the_lock_for_its_append<H>(
    path: &Path,
    holder: H,
    held: impl FnOnce(&H) -> &HeldFile,
) -> TestResult {
    let (second, answer) = std::sync::mpsc::sync_channel(1);
    let opened = path.to_path_buf();
    let storage = held(&holder).storage();
    let closing = storage.closing();
    let append = storage.enqueue_awaiting(move |file, _state| {
        closing();
        let refused = matches!(claim(&opened), Err(JournalError::Locked { .. }));
        second.send(refused).map_err(std::io::Error::other)?;
        append_at(file, file.metadata()?.len(), TAIL)?;
        Ok(Stage::Unsynced {
            answer: SealOutcome::Appended,
            bytes: TAIL.len(),
            settle: Box::new(|_state| {}),
        })
    });
    drop(holder);
    assert!(
        answer.recv()?,
        "a second opener got in beside an append in flight"
    );
    drop(append);
    drop(claim(path)?);
    let bytes = std::fs::read(path)?;
    assert!(bytes.ends_with(TAIL), "the append ran whole: {bytes:?}");
    std::fs::remove_file(path)?;
    Ok(())
}

/// Drop `holder` while a copy of its locked descriptor is open, and open the file.
///
/// A child another thread forks holds such a copy until it execs (#1467).
fn a_drop_unlocks_beside_a_copy<H>(
    path: &Path,
    holder: H,
    held: impl FnOnce(&H) -> &HeldFile,
) -> TestResult {
    let (send, sent) = std::sync::mpsc::sync_channel(1);
    let copying = held(&holder)
        .storage()
        .enqueue_awaiting(move |file, _state| {
            send.send(file.try_clone()?)
                .map_err(std::io::Error::other)?;
            Ok(Stage::Unsynced {
                answer: SealOutcome::Appended,
                bytes: 0,
                settle: Box::new(|_state| {}),
            })
        });
    let copy = sent.recv()?;
    assert!(
        matches!(claim(path), Err(JournalError::Locked { .. })),
        "a second opener got in beside a live journal"
    );
    drop(holder);
    drop(claim(path)?);
    drop((copying, copy));
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn a_closed_journal_opens_beside_a_copy_of_its_descriptor() -> TestResult {
    let path = scratch("copied-records")?;
    let journal = RecordJournal::<u64>::open(&path)?;
    a_drop_unlocks_beside_a_copy(&path, journal, |journal| &journal.held)?;
    let path = scratch("copied-effects")?;
    let journal = FileJournal::open(&path)?;
    a_drop_unlocks_beside_a_copy(&path, journal, |journal| &journal.held)
}

#[test]
fn a_record_journal_unlocks_only_after_its_append_in_flight() -> TestResult {
    let path = scratch("held-records")?;
    let journal = RecordJournal::<u64>::open(&path)?;
    a_drop_keeps_the_lock_for_its_append(&path, journal, |journal| &journal.held)
}

#[test]
fn an_effect_journal_unlocks_only_after_its_append_in_flight() -> TestResult {
    let path = scratch("held-effects")?;
    let journal = FileJournal::open(&path)?;
    a_drop_keeps_the_lock_for_its_append(&path, journal, |journal| &journal.held)
}
