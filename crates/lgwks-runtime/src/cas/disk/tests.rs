//! The faults only a failing device shows: a sync that refuses after the bytes
//! are written, in either of the two ways a conflict reaches the log.

use lgwks_std::fs::ReplaceError;

use super::*;
use crate::cas::{NO_VERSION, RecordStore};
use crate::journal::owner::lock;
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
        disk.write_conflict(path, &state, None)?;
    }
    Ok((state, disk))
}

/// Make one write to `record` that must lose.
fn lose(store: &RecordStore) -> TestResult {
    match store.write("record", u64::MAX, "loser") {
        Err(CasError::Conflict { .. }) => Ok(()),
        other => {
            lgwks_std::trace::warn!("cas disk test: a stale write returned {other:?}");
            Err(format!("a stale write returned {other:?}").into())
        }
    }
}

/// Over a store with `lost` conflicts since its document, and with its log
/// taken away when `gone`, make `device` refuse one more. The conflict must be
/// neither held nor on disk, and the next one must be both.
fn refuses(path: &Path, lost: usize, gone: bool, device: Device) -> TestResult {
    let store = RecordStore::open(path)?;
    let current = store
        .state()
        .records()
        .get("record")
        .map_or(NO_VERSION, crate::cas::Record::version);
    store.write("record", current, "winner")?;
    for _ in 0..lost {
        lose(&store)?;
    }
    if gone {
        std::fs::remove_file(log_path(path))?;
    }
    let before = store.state();
    let real = std::mem::replace(&mut lock(&store.held).disk.device, device);
    let refused = store.write("record", u64::MAX, "loser");
    assert!(
        matches!(refused, Err(CasError::Io { .. })),
        "{lost} lost, gone {gone}: the device's error reaches the caller, got {refused:?}"
    );
    assert_eq!(store.state(), before, "a refused conflict is not held");
    // A log that was gone, and that the device did not let back, has nothing.
    if log_path(path).exists() {
        assert_eq!(
            RecordStore::open(path)?.state(),
            before,
            "{lost} lost, gone {gone}: only the refused conflict is missing"
        );
    }
    lock(&store.held).disk.device = real;
    lose(&store)?;
    assert_eq!(RecordStore::open(path)?.state(), store.state());
    Ok(())
}

/// Bytes written and then refused by the sync are taken back, so a reopen does
/// not count a conflict its writer was told failed.
#[test]
fn an_append_whose_sync_fails_leaves_no_line() -> TestResult {
    let path = scratch("append")?;
    let device = Device {
        sync: |_| Err(io::Error::other("the device refused the sync")),
        ..Device::default()
    };
    for (lost, gone) in [
        (2, false),
        (MAX_LOG_LINES, false),
        (3, true),
        (MAX_CONFLICTS + 1, true),
        (200, true),
    ] {
        refuses(&path, lost, gone, device)?;
    }
    remove_all(&path)
}

/// A log replaced and then refused by its directory's sync loses only the
/// conflict that was refused, at the log's bound and after a lost log too; a
/// replace that never renamed changes nothing.
#[test]
fn a_replace_whose_directory_sync_fails_leaves_no_line() -> TestResult {
    let path = scratch("replace")?;
    let renamed = Device {
        replace: |target, bytes| {
            replace_durably(target, bytes)?;
            Err(ReplaceError::SyncDirectory {
                target: target.to_owned(),
                source: io::Error::other("the device refused the sync"),
            }
            .into())
        },
        ..Device::default()
    };
    let unwritten = Device {
        replace: |target, _| {
            Err(ReplaceError::Write {
                scratch: target.to_owned(),
                source: io::Error::other("the device refused the scratch"),
            }
            .into())
        },
        ..Device::default()
    };
    for device in [renamed, unwritten] {
        for (lost, gone) in [
            (MAX_LOG_LINES, false),
            (3, true),
            (MAX_CONFLICTS, true),
            (MAX_CONFLICTS + 1, true),
            (200, true),
        ] {
            refuses(&path, lost, gone, device)?;
        }
    }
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
    disk.write_conflict(&path, &state, None)?;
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
    disk.write_conflict(&path, &state, None)?;
    assert!(!log_path(&path).exists(), "no line has a number to carry");
    assert_eq!(Disk::open(&path)?.0, state);
    remove_all(&path)
}
