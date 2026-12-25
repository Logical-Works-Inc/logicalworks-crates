//! The faults only a failing device shows: a sync that refuses after the bytes
//! are written, in either of the two ways a conflict reaches the log.

use super::*;
use crate::cas::{ConflictEntry, NO_VERSION};
use crate::skew::WallStamp;

/// The crate's test idiom: `Result` and `?`, real values in every assert.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A store path under a directory no other test uses.
fn scratch(name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let unique = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
    let dir = std::env::temp_dir().join(format!("lgwks-cas-disk-{name}-{unique:016x}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("store.json"))
}

/// Remove the directory `path` is in.
fn remove_all(path: &Path) -> TestResult {
    std::fs::remove_dir_all(path.parent().ok_or("a scratch path has a directory")?)?;
    Ok(())
}

/// Record one more lost write in `state`.
fn lost(state: &mut StoreState, expected: u64) {
    state.conflicts.push_back(ConflictEntry {
        record: "record".to_owned(),
        expected,
        found: NO_VERSION,
        stamped: WallStamp::at(std::time::SystemTime::UNIX_EPOCH),
    });
}

/// A document and a log of two conflicts at `path`, and the live halves.
fn two_lost(path: &Path) -> Result<(StoreState, Disk), CasError> {
    let mut state = StoreState::empty();
    let mut disk = Disk::default();
    disk.write_document(path, &state)?;
    for expected in 1..3 {
        lost(&mut state, expected);
        disk.write_conflict(path, &state)?;
    }
    Ok((state, disk))
}

/// Bytes written and then refused by the sync are taken back, so a reopen does
/// not count a conflict its writer was told failed.
#[test]
fn an_append_whose_sync_fails_leaves_no_line() -> TestResult {
    let path = scratch("append")?;
    let (state, disk) = two_lost(&path)?;
    let tail = disk
        .document
        .and_then(|document| document.log)
        .ok_or("two conflicts leave a log")?;
    let entry = state.conflicts.back().ok_or("a conflict is held")?;
    let refused = append(&log_path(&path), tail, line(3, entry)?.as_bytes(), |_| {
        Err(io::Error::other("the device refused the sync"))
    });
    assert!(refused.is_err(), "the sync's error reaches the caller");
    assert_eq!(
        Disk::open(&path)?.0,
        state,
        "the refused conflict must not be on disk"
    );
    remove_all(&path)
}

/// A log replaced and then refused by its directory's sync loses only the
/// conflict that was refused; a replace that never renamed changes nothing.
#[test]
fn a_replace_whose_directory_sync_fails_leaves_no_line() -> TestResult {
    let path = scratch("replace")?;
    let (mut state, disk) = two_lost(&path)?;
    let document = disk.document.ok_or("the document is known")?;
    let before = state.clone();
    lost(&mut state, 3);
    let entry = state.conflicts.back().ok_or("a conflict is held")?;
    let added = line(3, entry)?;
    let (text, lines) = fresh_log(&document, 3, &state, &added)?;
    assert_eq!(
        lines, 3,
        "a fresh log holds every conflict since the document"
    );
    let beside = log_path(&path);
    replace_durably(&beside, text.as_bytes())?;
    let kept = length(&text).saturating_sub(length(&added));
    let source = || io::Error::other("the device refused the sync");
    take_back_replaced(
        &beside,
        &ReplaceError::Write {
            scratch: beside.clone(),
            source: source(),
        }
        .into(),
        kept,
    );
    assert_eq!(
        Disk::open(&path)?.0,
        state,
        "a replace that stopped before its rename leaves the log alone"
    );
    take_back_replaced(
        &beside,
        &ReplaceError::SyncDirectory {
            target: beside.clone(),
            source: source(),
        }
        .into(),
        kept,
    );
    assert_eq!(
        Disk::open(&path)?.0,
        before,
        "only the refused conflict is taken back"
    );
    remove_all(&path)
}

/// After a document write that failed, which document is on disk is unknown, so
/// the next conflict writes the document rather than a log tied to a guess.
#[test]
fn a_conflict_after_a_failed_document_write_writes_the_document() -> TestResult {
    let path = scratch("unknown")?;
    let (mut state, mut disk) = two_lost(&path)?;
    disk.document = None;
    lost(&mut state, 3);
    disk.write_conflict(&path, &state)?;
    let document = std::fs::read_to_string(&path)?;
    assert_eq!(
        recorded(&decode(&document)?),
        Some(3),
        "the document alone holds all three conflicts"
    );
    assert_eq!(Disk::open(&path)?.0, state);
    remove_all(&path)
}

/// A count at the end of `u64` has no next number for a line, so the document
/// carries the saturated count as it always has.
#[test]
fn a_count_past_its_range_stays_in_the_document() -> TestResult {
    let path = scratch("saturated")?;
    let mut state = StoreState::empty();
    let mut disk = Disk::default();
    state.evicted = u64::MAX;
    disk.write_document(&path, &state)?;
    lost(&mut state, 1);
    disk.write_conflict(&path, &state)?;
    assert!(!log_path(&path).exists(), "no line has a number to carry");
    assert_eq!(Disk::open(&path)?.0, state);
    remove_all(&path)
}
