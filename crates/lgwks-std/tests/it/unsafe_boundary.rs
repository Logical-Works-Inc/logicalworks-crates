//! The boundary around the six `unsafe` modules (#345, #263, Director
//! 2026-10-12; larry#1068, Director 2026-12-24).
//!
//! `lgwks_std` carries its own copy of the workspace lint table because Cargo
//! cannot lower one inherited lint, and the copy differs in exactly one entry:
//! `unsafe_code = "allow"`, for the macOS `sysctl` syscall in
//! `src/process/darwin.rs` and the Windows calls in `src/process/windows.rs`
//! (processes), `src/process/windows/launch.rs` (a start inside a job),
//! `src/process/windows/sandbox.rs` (a sandbox for one), `src/fs/windows.rs`
//! (owner-only files and file identity) and `src/fs/capability/windows.rs`
//! (work in a held directory).
//! The table then admits `unsafe` in the whole crate, so the compiler is asked about it
//! again: `refusals` holds every place that refuses it, and the `unsafe-boundary` lane
//! has the compiler name each file that holds it on macOS and Windows.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod refusals;

/// The repository root, two levels above this crate's manifest.
fn workspace() -> Result<PathBuf, Box<dyn std::error::Error>> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("crates/lgwks-std has no workspace above it")?
        .to_path_buf())
}

/// Every `name = "level"` entry under the tables whose header starts with
/// `prefix`, keyed by `<table suffix>.<name>`.
///
/// The manifests write each lint as one `name = "level"` line under a
/// `[...lints.<group>]` header, so a line reader is the whole grammar needed.
fn lint_entries(manifest: &str, prefix: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut group: Option<String> = None;
    for line in manifest.lines().map(str::trim) {
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            group = header.strip_prefix(prefix).map(str::to_owned);
            continue;
        }
        let Some(group) = group.as_deref() else {
            continue;
        };
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((name, level)) = line.split_once('=') {
            entries.insert(
                format!("{group}.{}", name.trim()),
                level.trim().trim_matches('"').to_owned(),
            );
        }
    }
    entries
}

/// Every entry equals the workspace's but `rust.unsafe_code`, which is the
/// one admitted difference; no entry is missing and none is added.
#[test]
fn lint_table_matches_the_workspace_but_for_unsafe() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace()?;
    let mut expected = lint_entries(
        &std::fs::read_to_string(root.join("Cargo.toml"))?,
        "workspace.lints.",
    );
    let mut actual = lint_entries(
        &std::fs::read_to_string(root.join("crates/lgwks-std/Cargo.toml"))?,
        "lints.",
    );
    assert!(
        expected.len() > 60,
        "the workspace table was read whole: {} entries",
        expected.len()
    );
    assert_eq!(
        expected.remove("rust.unsafe_code").as_deref(),
        Some("forbid"),
        "the workspace forbids unsafe everywhere else"
    );
    assert_eq!(
        actual.remove("rust.unsafe_code").as_deref(),
        Some("allow"),
        "lgwks_std admits the darwin and windows syscall modules"
    );
    assert_eq!(
        actual, expected,
        "every other lint in lgwks_std equals the workspace's"
    );
    Ok(())
}
