//! Fools against `Dir::publish_new` and `Dir::entry_names`, through the public
//! surface a consumer calls (#1171).
//!
//! The model maps each name to the bytes published under it. A publish onto a
//! set name must refuse with `AlreadyExists` and leave that name's bytes alone;
//! a publish onto a free name must land the part's bytes and remove the part.
//! Every comparison reads the directory through `entry_names`, so the listing
//! is checked on every Unix the crate builds for, macOS included.
//!
//! Sources: POSIX `link(2)` (fails with `EEXIST`, never replaces) and `fsync(2)`
//! on the directory; larry#613, whose `/export` publishes this way under
//! `kill -9`. Requirement: #1171, "a set target is never replaced".

#![cfg(all(unix, feature = "fs-raw"))]

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, Write as _};

use lgwks_std::fs::capability::{Dir, ListLimits, OpenFlags};
use lgwks_std::seeded::Seeded;

type TestResult = Result<(), Box<dyn Error>>;

/// The seeds every walk replays.
const SEEDS: [u64; 3] = [0x1171_0001, 0x1171_0002, 0x1171_FFFF];

/// The names a walk draws from: few, so publishes collide often.
const NAMES: [&str; 4] = ["report.json", "export.csv", "a", "b.txt"];

/// Writes `bytes` as a new part file `part` under `dir` and syncs it.
fn write_part(dir: &Dir, part: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = dir.create_new(part)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Every name in `dir` and its bytes, read through the listing.
fn held(dir: &Dir) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let listing = dir.entry_names(ListLimits::default())?;
    assert!(listing.is_complete(), "a small directory lists whole");
    let mut out = BTreeMap::new();
    for name in listing.names() {
        let file = dir.open_entry(name, OpenFlags::read())?;
        out.insert(name.clone(), io::read_to_string(file)?.into_bytes());
    }
    Ok(out)
}

/// Catches a publish that replaces a set name or leaves its part behind, and a
/// listing that misses a name: a seeded walk of colliding publishes matches the
/// model byte for byte after every step.
#[test]
fn sim_publish_a_set_target_is_never_replaced() -> TestResult {
    for seed in SEEDS {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        let mut stream = Seeded::from_seed(seed);
        let mut model: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for step in 0..32_u32 {
            let name = NAMES
                .get(stream.index(NAMES.len())?)
                .copied()
                .ok_or("a drawn index is in range")?;
            let body = format!("{seed:x}:{step}:{}", stream.next_u64()).into_bytes();
            let part = format!("{name}.part");
            write_part(&dir, &part, &body)?;
            let published = dir.publish_new(&part, name);
            if model.contains_key(name) {
                let kind = published.as_ref().err().map(io::Error::kind);
                assert_eq!(
                    kind,
                    Some(io::ErrorKind::AlreadyExists),
                    "seed {seed:#x}: {name} is set"
                );
                dir.remove_file(&part)?;
            } else {
                published?;
                model.insert(name.to_owned(), body);
            }
            assert_eq!(
                held(&dir)?,
                model,
                "seed {seed:#x} step {step}: the directory is the model"
            );
        }
    }
    Ok(())
}

/// Catches a name that escapes the held directory: `..`, `/` and an empty name
/// are refused before anything is linked, and a missing part is the device's
/// `NotFound` with nothing published.
#[test]
fn sim_publish_a_name_that_is_not_one_component_is_refused() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let dir = Dir::open(tmp.path())?;
    write_part(&dir, "p", b"x")?;
    for name in ["", ".", "..", "a/b", "/abs"] {
        let refused = dir.publish_new("p", name);
        assert_eq!(
            refused.err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput),
            "{name:?}"
        );
    }
    let missing = dir.publish_new("absent", "q");
    assert_eq!(
        missing.err().map(|error| error.kind()),
        Some(io::ErrorKind::NotFound)
    );
    assert_eq!(held(&dir)?.keys().collect::<Vec<_>>(), ["p"]);
    Ok(())
}
