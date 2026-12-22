//! `acceptance-receipts` on the strange hosts and command lines a receipt meets,
//! through the shipped binary.
//!
//! The fools here are the world: a zone that is not UTC and a locale that is not
//! English, three runs inside one second, a revision that is SQL or a sqlite3 dot
//! command, a `PATH` with no `uname`, no `git` and no `sqlite3`, a closed output
//! pipe, a flag whose value an agent forgot, and a spec that lost its markers.
//! Each journey asserts the exit code, the words, every file, and every row the
//! `sqlite3` program reads back.

use std::error::Error;

use crate::receipts_rig::{MAP, Rig, SPEC};

type TestResult = Result<(), Box<dyn Error>>;

/// Story: an agent forgets the value of `--db` in a gate command and writes
/// `--db --check`; the gate must not turn into a recording that exits 0 without
/// ever comparing the table. A flag with no value at all is refused by name, and
/// so is a flag nobody invented.
#[test]
fn sim_receipts_a_value_flag_never_swallows_the_flag_after_it() -> TestResult {
    let rig = Rig::new("flag-eater", MAP)?;
    let mut args = rig.journey("rev-eaten")?;
    args.extend(["--spec", "docs/spec.md", "--db", "--check"].map(str::to_owned));
    let done = rig.exec(&args, &[], None)?;
    assert_eq!(
        done.code,
        Some(2),
        "a lost value is a usage refusal: {}",
        done.both()
    );
    let swallowed = rig.root.join("--check");
    assert!(
        !swallowed.exists(),
        "no database named `--check` in the repository"
    );
    assert_eq!(rig.spec()?, SPEC, "no table was written");

    let mut last = rig.common("rev-eaten", Some("linux-x86_64"));
    last.push("--spec".to_owned());
    let done = rig.exec(&last, &[], None)?;
    assert_eq!(done.code, Some(2), "{}", done.both());
    assert_eq!(done.err, "acceptance-receipts: --spec needs a value\n");

    let done = rig.exec(&["--bogus".to_owned()], &[], None)?;
    assert_eq!(done.code, Some(2), "{}", done.both());
    assert_eq!(
        done.err,
        "acceptance-receipts: unknown argument \"--bogus\"\n"
    );
    Ok(())
}
