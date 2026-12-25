//! Filesystem faults must refuse a scan instead of certify a tree it skipped (#1270).

use super::rust_files_under;
use crate::children::Children;
use crate::fixture::Fixture;
use crate::{Context, GateError, listing};
use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// The error type for fixture setup and gate runs.
type TestResult = Result<(), Box<dyn Error>>;

/// The refusal must carry the exact path the operating system could not list.
fn refuses_at<T>(result: Result<T, GateError>, expected: &Path) -> TestResult {
    match result {
        Err(GateError::Io { path, .. }) => {
            assert_eq!(path, expected, "the refusal names the directory it read");
            Ok(())
        }
        Ok(_) => Err("the gate certified a directory it could not list".into()),
        Err(error) => Err(format!("the refusal is not a located I/O error: {error:?}").into()),
    }
}

#[test]
fn sim_unreadable_directories_are_typed_refusals() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-reads")?;
    let root = fixture.path();
    let crates = root.join("crates");
    fs::write(&crates, "not a directory\n")?;
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        refuses_at(super::super::lanes::run_builtin(lane, &context), &crates)?;
    }

    Ok(())
}

/// A listing that fails part way is refused whole, whatever it had yielded.
#[test]
fn sim_a_listing_that_fails_part_way_is_refused() -> TestResult {
    let directory = Path::new("injected");
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::Interrupted,
        ErrorKind::Other,
    ] {
        for fault_at in 0..3_usize {
            let entries = (0..3_usize).map(|at| {
                if at == fault_at {
                    Err(std::io::Error::from(kind))
                } else {
                    Ok(directory.join(at.to_string()))
                }
            });
            let listed = listing::gather(directory, entries).map_err(GateError::from);
            refuses_at(listed, directory)?;
        }
    }
    Ok(())
}

/// A link to nothing is no directory, so it cannot fail a scan of the tree around it.
#[cfg(unix)]
#[test]
fn sim_a_dangling_link_does_not_fail_the_scan() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-link")?;
    let source = fixture.path().join("lib.rs");
    fs::write(&source, "fn real_case() {}\n")?;
    std::os::unix::fs::symlink("nowhere", fixture.path().join("dangling"))?;
    assert_eq!(
        rust_files_under(fixture.path(), &[])?,
        vec![source],
        "the file beside a dangling link is still scanned"
    );
    Ok(())
}

#[test]
fn sim_missing_crates_directory_is_refused_by_each_gate() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-root")?;
    let root = fixture.path();
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        refuses_at(
            super::super::lanes::run_builtin(lane, &context),
            &root.join("crates"),
        )?;
    }
    Ok(())
}

#[test]
fn sim_optional_directories_may_be_absent() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-optional")?;
    let root = fixture.path();
    let missing = root.join("absent");
    assert_eq!(
        rust_files_under(&missing, &[])?,
        Vec::<std::path::PathBuf>::new(),
        "a missing optional Rust subtree holds no files"
    );
    let source = root.join("crates/demo/src");
    fs::create_dir_all(&source)?;
    fs::write(source.join("lib.rs"), "fn real_case() {}\n")?;
    fs::create_dir(root.join("scripts"))?;
    fs::write(root.join("scripts/gate-lanes.toml"), "")?;
    fs::create_dir_all(root.join("contract"))?;
    fs::write(root.join("contract/INVARIANTS.toml"), "")?;
    fs::write(
        root.join("INVARIANTS.md"),
        "- **INV-DEMO-1** A rule. · enforced by: `real_case`\n",
    )?;
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        let verdict = super::super::lanes::run_builtin(lane, &context)?;
        assert_eq!(verdict.code, 0, "{lane}: {}", verdict.detail);
    }
    Ok(())
}
