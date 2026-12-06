//! Fools against the seal's directory sync (#1141, ADR 0105).
//!
//! A successor's name is durable only once the directory holding it is synced
//! (POSIX `fsync(2)` on the directory). The seal reads that directory through
//! `lgwks_std::fs::sync_parent`, so a bare relative name syncs `.` and a
//! removed directory is reported, never claimed durable.

use std::io;
use std::path::Path;

use super::sync_successor_directory;

/// A test's outcome.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Catches a seal that refuses its own successor for a bare relative name:
/// `Path::parent` of `events.seal` is the empty path, and syncing the empty
/// path fails `ENOENT`, so a journal opened in the working directory could
/// never seal. It writes nothing, so it runs in any working directory.
#[test]
fn sim_seal_a_bare_relative_successor_syncs_the_working_directory() -> TestResult {
    for created_here in [false, true] {
        sync_successor_directory(Path::new("events.seal"), created_here)?;
    }
    Ok(())
}

/// Catches a seal that claims a successor durable when its directory is gone:
/// a directory removed under the seal fails the sync with the device's
/// `NotFound`, created here or not, never `Ok`.
#[test]
fn sim_seal_a_successor_whose_directory_is_gone_is_reported() -> TestResult {
    let root = crate::sim_stream::TempDir::new("seal-gone")?;
    let successor = root.path().join("gone").join("events.seal");
    for created_here in [false, true] {
        let kind = sync_successor_directory(&successor, created_here)
            .err()
            .map(|error| error.kind());
        assert_eq!(
            kind,
            Some(io::ErrorKind::NotFound),
            "created_here {created_here}"
        );
    }
    Ok(())
}

/// Catches a seal that skips the directory it created, or syncs one it did
/// not: under a grandparent that cannot be opened for reading (mode `0o300`,
/// still traversable), only a seal that created the successor's directory
/// opens the grandparent, and that open is refused. Run as root the open is
/// allowed and both answers are `Ok`.
#[cfg(unix)]
#[test]
fn sim_seal_only_a_created_directory_syncs_its_parent() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    let root = crate::sim_stream::TempDir::new("seal-created")?;
    let grandparent = root.path().join("g");
    let successor = grandparent.join("run").join("events.seal");
    std::fs::create_dir_all(successor.parent().ok_or("a parent")?)?;
    std::fs::set_permissions(&grandparent, std::fs::Permissions::from_mode(0o300))?;
    let readable = std::fs::File::open(&grandparent).is_ok();
    let continued = sync_successor_directory(&successor, false).map_err(|error| error.kind());
    let created = sync_successor_directory(&successor, true).map_err(|error| error.kind());
    std::fs::set_permissions(&grandparent, std::fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        continued,
        Ok(()),
        "a continuation syncs only the successor's own directory"
    );
    let refused = if readable {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied)
    };
    assert_eq!(
        created, refused,
        "a created directory's parent is synced too"
    );
    Ok(())
}
