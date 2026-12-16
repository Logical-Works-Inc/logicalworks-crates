//! A fault at every step of the durable replace, each checked against a model.
//!
//! The model is the one rule a reader may rely on: after any failure the target
//! holds the whole old body or the whole new one, never a prefix and never
//! neither, and the next replace succeeds and leaves no scratch behind.
//!
//! Sources: POSIX `rename(2)` (atomic name swap) and `fsync(2)` (a directory
//! entry is durable only once the directory is synced); the ext4
//! delayed-allocation zero-length-file reports (2009); the write, `fsync`,
//! rename, directory `fsync` order SQLite and PostgreSQL use. Requirement:
//! #1141 acceptance, "a seeded sim kills the write at every step and every read
//! sees the whole old file or the whole new one; the directory is synced after
//! the rename".

use std::io;
use std::path::Path;

use super::{ReplaceError, SCRATCH_SUFFIX, Step, replace, replace_with};
use crate::seeded::Seeded;

/// A test's outcome.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// The seeds every walk replays.
const SEEDS: [u64; 3] = [0x1141_0001, 0x1141_0002, 0x1141_FFFF];

/// Every step, in the order a clean replace takes them.
const STEPS: [Step; 6] = [
    Step::Clear,
    Step::Create,
    Step::Write,
    Step::SyncFile,
    Step::Rename,
    Step::SyncDirectory,
];

/// A body of a drawn size: empty, one byte, under 4 KiB, or a megabyte.
fn body(stream: &mut Seeded) -> Vec<u8> {
    let [shape, byte, low, high, ..] = stream.next_u64().to_le_bytes();
    let length = match shape & 3 {
        0 => 0,
        1 => 1,
        2 => usize::from(u16::from_le_bytes([low, high & 0x0F])),
        _ => 1 << 20,
    };
    vec![byte; length]
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> io::Result<Vec<String>> {
    let mut held = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        held.push(entry?.file_name().to_string_lossy().into_owned());
    }
    held.sort_unstable();
    Ok(held)
}

/// The step a failed replace's error names.
fn named_step(failed: &Result<(), ReplaceError>) -> Option<Step> {
    match *failed {
        Err(ReplaceError::Clear { .. }) => Some(Step::Clear),
        Err(ReplaceError::Write { .. }) => Some(Step::Write),
        Err(ReplaceError::Rename { .. }) => Some(Step::Rename),
        Err(ReplaceError::SyncDirectory { .. }) => Some(Step::SyncDirectory),
        Err(ReplaceError::Name { .. }) | Ok(()) => None,
    }
}

/// Catches a step taken out of order and a directory never synced: a clean
/// replace takes every step once, the directory sync last, after the rename.
#[test]
fn sim_replace_a_clean_replace_syncs_the_directory_after_the_rename() -> Outcome {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("doc.json");
    let mut taken = Vec::new();
    replace_with(&path, b"new", |step| {
        taken.push(step);
        Ok(())
    })?;
    assert_eq!(taken, STEPS, "every step once, in order");
    assert_eq!(std::fs::read(&path)?, b"new");
    assert_eq!(names(scratch.path())?, ["doc.json"], "no scratch left");
    Ok(())
}

/// Catches a torn or lost document: a fault injected before each step leaves
/// the old body (or, once renamed, the new one), names its step, and the next
/// replace succeeds with no scratch behind. The walk replays per seed.
#[test]
fn sim_replace_a_fault_at_every_step_leaves_the_old_body_or_the_new() -> Outcome {
    let mut walks = Vec::new();
    for seed in SEEDS {
        let mut twice = Vec::new();
        for _ in 0..2 {
            let scratch = tempfile::tempdir()?;
            let path = scratch.path().join("tenant.snapshot");
            let mut stream = Seeded::from_seed(seed);
            let mut seen = Vec::new();
            for fault in STEPS {
                let old = body(&mut stream);
                replace(&path, &old)?;
                let new = body(&mut stream);
                let failed = replace_with(&path, &new, |step| {
                    if step == fault {
                        Err(io::Error::other("injected"))
                    } else {
                        Ok(())
                    }
                });
                let held = std::fs::read(&path)?;
                let whole = if fault == Step::SyncDirectory {
                    &new
                } else {
                    &old
                };
                assert_eq!(
                    &held, whole,
                    "seed {seed:#x}, fault before {fault:?}: whole old or whole new"
                );
                let expected = match fault {
                    Step::Create | Step::Write | Step::SyncFile => Step::Write,
                    other @ Step::Clear | other @ Step::Rename | other @ Step::SyncDirectory => {
                        other
                    }
                };
                assert_eq!(
                    named_step(&failed),
                    Some(expected),
                    "seed {seed:#x}: {failed:?}"
                );
                let after = body(&mut stream);
                replace(&path, &after)?;
                assert_eq!(std::fs::read(&path)?, after, "the next replace lands");
                assert_eq!(
                    names(scratch.path())?,
                    ["tenant.snapshot"],
                    "no scratch left"
                );
                seen.push(held);
            }
            twice.push(seen);
        }
        assert_eq!(twice.first(), twice.get(1), "seed {seed:#x} replays");
        walks.push(twice.into_iter().next());
    }
    assert_ne!(walks.first(), walks.get(1), "two seeds walked alike");
    Ok(())
}

/// Catches a path that names no file reaching the device: `InvalidInput`, and
/// the conversion to `io::Error` keeps the kind.
#[test]
fn sim_replace_a_path_that_names_no_file_is_refused() {
    for path in ["", "/", "..", "a/.."] {
        let refused = replace(path, b"x");
        assert!(
            matches!(refused, Err(ReplaceError::Name { .. })),
            "{path:?} names no file: {refused:?}"
        );
        let kind = refused.err().map(|error| io::Error::from(error).kind());
        assert_eq!(kind, Some(io::ErrorKind::InvalidInput));
    }
}

/// Catches a write through a planted link: a symlink at the scratch name is
/// removed, its target never written, and the document lands.
#[cfg(unix)]
#[test]
fn sim_replace_a_planted_scratch_link_is_never_written_through() -> Outcome {
    let scratch = tempfile::tempdir()?;
    let victim = scratch.path().join("victim");
    std::fs::write(&victim, b"keep")?;
    let path = scratch.path().join("doc");
    let planted = scratch.path().join(format!("doc{SCRATCH_SUFFIX}"));
    std::os::unix::fs::symlink(&victim, &planted)?;
    replace(&path, b"landed")?;
    assert_eq!(
        std::fs::read(&victim)?,
        b"keep",
        "the link's target is untouched"
    );
    assert_eq!(std::fs::read(&path)?, b"landed");
    assert_eq!(names(scratch.path())?, ["doc", "victim"]);
    Ok(())
}

/// Catches a scratch that cannot be cleared reported as success: a directory
/// at the scratch name refuses, and the old document stays whole.
#[test]
fn sim_replace_a_scratch_that_cannot_be_cleared_keeps_the_old_document() -> Outcome {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("doc");
    replace(&path, b"old")?;
    std::fs::create_dir(scratch.path().join(format!("doc{SCRATCH_SUFFIX}")))?;
    let refused = replace(&path, b"never");
    assert!(
        matches!(refused, Err(ReplaceError::Clear { .. })),
        "{refused:?}"
    );
    assert_eq!(std::fs::read(&path)?, b"old");
    Ok(())
}
