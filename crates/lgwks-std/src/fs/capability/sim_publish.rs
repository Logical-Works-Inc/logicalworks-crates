//! A crash at every step of the no-replace publish (#1171).
//!
//! The never-replace walk and the name refusals run through the public surface
//! in `tests/it/sim_dir_publish.rs`. This one needs the private fault seam: a
//! fault before each step leaves the target absent (before the link) or whole
//! (after it), with the part still in place to sweep or retry.
//!
//! Sources: POSIX `link(2)` and `fsync(2)` on the directory; larry#613, whose
//! `/export` publishes this way under `kill -9`. Requirement: #1171, "a crash
//! between link and unlink leaves the target whole".

use std::io::{self, Write as _};

use super::publish::Step;
use super::{Dir, ListLimits, OpenFlags};

/// A test's outcome.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Every step, in order.
const STEPS: [Step; 4] = [
    Step::OpenSync,
    Step::Link,
    Step::SyncDirectory,
    Step::Unlink,
];

/// The bytes a name holds, or `None` when it is absent.
fn body_of(dir: &Dir, name: &str) -> io::Result<Option<String>> {
    if !dir
        .entry_names(ListLimits::default())?
        .names()
        .iter()
        .any(|held| held == name)
    {
        return Ok(None);
    }
    io::read_to_string(dir.open_entry(name, OpenFlags::read())?).map(Some)
}

/// Writes a synced part file `x.part` holding `whole body`.
fn write_part(dir: &Dir) -> io::Result<()> {
    let mut file = dir.create_new("x.part")?;
    file.write_all(b"whole body")?;
    file.sync_all()
}

/// Catches a crash that loses the target or the part, and a step taken out of
/// order: a clean publish gets its sync, then takes link, directory sync, unlink;
/// a fault before each leaves the target absent or whole and the part whole.
#[test]
fn sim_publish_a_crash_between_link_and_unlink_leaves_the_target_whole() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    write_part(&dir)?;
    let mut taken = Vec::new();
    dir.publish_new_with("x.part", "x", |step| {
        taken.push(step);
        Ok(())
    })?;
    assert_eq!(taken, STEPS, "every step once, in order");
    for fault in STEPS {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        write_part(&dir)?;
        let failed = dir.publish_new_with("x.part", "x", |step| {
            if step == fault {
                Err(io::Error::other("killed"))
            } else {
                Ok(())
            }
        });
        assert!(failed.is_err(), "a fault before {fault:?} is reported");
        let whole = Some("whole body".to_owned());
        assert_eq!(
            body_of(&dir, "x.part")?,
            whole,
            "{fault:?}: the part stays whole"
        );
        let linked = matches!(fault, Step::SyncDirectory | Step::Unlink);
        assert_eq!(
            body_of(&dir, "x")?,
            linked.then(|| "whole body".to_owned()),
            "{fault:?}: the target"
        );
        // The sweep a restarted writer runs, then its retry where nothing was linked.
        if linked {
            dir.remove_file("x.part")?;
        } else {
            dir.publish_new("x.part", "x")?;
        }
        assert_eq!(
            dir.entry_names(ListLimits::default())?.names(),
            ["x"],
            "{fault:?}: one name after recovery"
        );
    }
    Ok(())
}

/// The descriptors this process holds now, read through `/dev/fd` (Linux and
/// macOS both serve it); the read's own descriptor is counted the same way
/// each time.
#[cfg(unix)]
fn open_descriptors() -> io::Result<usize> {
    Ok(std::fs::read_dir("/dev/fd")?.count())
}

/// Catches a listing that leaks the fresh open of `.` it reads through: 64
/// listings leave this process holding exactly the descriptors it held before.
/// nextest runs each test in a process of its own, so no other test's opens
/// are counted. Windows has no such directory; there the stand-ins of
/// `windows::tests` count every handle a listing opens and closes.
#[test]
#[cfg(unix)]
fn sim_publish_a_listing_closes_its_fresh_descriptor() -> Outcome {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    write_part(&dir)?;
    let before = open_descriptors()?;
    for _ in 0..64 {
        assert_eq!(dir.entry_names(ListLimits::default())?.names(), ["x.part"]);
    }
    assert_eq!(
        open_descriptors()?,
        before,
        "every listing closed what it opened"
    );
    Ok(())
}
