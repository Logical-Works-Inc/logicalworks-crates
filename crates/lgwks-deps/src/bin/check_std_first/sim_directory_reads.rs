//! A source audit must name an unreadable directory, not certify an empty scan (#1270).

use super::{files_under, markdown_files, source_files};
use crate::AuditError;
use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// The typed refusal carries the path whose directory listing failed.
fn refuses_at(result: Result<Vec<PathBuf>, AuditError>, expected: &Path) -> TestResult {
    match result {
        Err(AuditError::Io { path, .. }) => {
            assert_eq!(path, expected, "the refusal names the unreadable path");
            Ok(())
        }
        Ok(found) => Err(format!("the audit skipped a directory: {found:?}").into()),
        Err(error) => Err(format!("the refusal is not a located I/O error: {error:?}").into()),
    }
}

#[test]
fn sim_unreadable_source_directories_are_typed_refusals() -> TestResult {
    let scratch = super::Scratch::new()?;
    let root = &scratch.root;
    let crates = root.join("crates");
    fs::write(&crates, "not a directory\n")?;
    refuses_at(source_files(root), &crates)
}

#[test]
fn sim_missing_crates_directory_is_refused_by_source_files() -> TestResult {
    let scratch = super::Scratch::new()?;
    refuses_at(source_files(&scratch.root), &scratch.root.join("crates"))
}

#[test]
fn sim_optional_source_directories_may_be_absent() -> TestResult {
    let scratch = super::Scratch::new()?;
    let root = &scratch.root;
    let mut found = BTreeSet::new();
    files_under(&root.join("absent"), 0, "rs", &mut found)?;
    assert!(found.is_empty(), "a missing optional subtree has no source");
    fs::create_dir(root.join("crates"))?;
    assert_eq!(
        source_files(root)?,
        Vec::<PathBuf>::new(),
        "an existing empty crates directory has no source"
    );
    let source = root.join("crates/demo/src/lib.rs");
    fs::create_dir_all(root.join("crates/demo/src"))?;
    fs::write(&source, "fn real_case() {}\n")?;
    assert_eq!(
        source_files(root)?,
        vec![source],
        "absent tests, examples and benches directories do not hide source"
    );
    assert_eq!(
        markdown_files(root)?,
        Vec::<PathBuf>::new(),
        "both optional documentation roots may be absent"
    );
    Ok(())
}
