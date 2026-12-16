//! Every measurement rig under `bench/` is its own Cargo workspace root, so it
//! inherits nothing from the root `Cargo.toml`. Each one carries the root's lint
//! floor itself, and each package in it inherits that floor (#1349).
//!
//! The floor is read from the root's `[workspace.lints.rust]` and
//! `[workspace.lints.clippy]` tables: every lint held at `deny` or `forbid`
//! there is owed at `deny` or `forbid` in each bench root. A new rig under
//! `bench/` is checked the moment it declares `[workspace]`.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// The trial crate template is copied outside the repository and built there,
/// where no workspace exists to inherit from (`bench/ai-authoring/bench.toml`).
const NOT_BUILT_IN_PLACE: &str = "bench/ai-authoring/template/Cargo.toml";

/// Directories under `bench/` that hold build output or recorded runs.
const NOT_SOURCE: [&str; 2] = ["target", "runs"];

/// The repository root.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `tool::name` for each workspace lint `manifest` holds at `deny` or `forbid`.
fn strict_lints(manifest: &str) -> BTreeSet<String> {
    let mut held = BTreeSet::new();
    let mut tool: Option<&str> = None;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            tool = line
                .strip_prefix("[workspace.lints.")
                .and_then(|rest| rest.strip_suffix(']'))
                .filter(|name| matches!(*name, "rust" | "clippy"));
            continue;
        }
        let (Some(owner), Some((name, level))) = (tool, line.split_once('=')) else {
            continue;
        };
        let level = level.trim();
        let strict = ["\"deny\"", "\"forbid\""].contains(&level)
            || level.contains("level = \"deny\"")
            || level.contains("level = \"forbid\"");
        if strict {
            held.insert(format!("{owner}::{}", name.trim().replace('-', "_")));
        }
    }
    held
}

/// Whether a package manifest inherits its workspace's lints.
fn inherits_lints(manifest: &str) -> bool {
    let mut in_lints = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_lints = line == "[lints]";
        } else if in_lints && line.replace(' ', "") == "workspace=true" {
            return true;
        }
    }
    false
}

/// Every `Cargo.toml` under `dir`, skipping build output and recorded runs.
fn manifests(dir: &Path, out: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let skipped = path
            .file_name()
            .is_some_and(|name| NOT_SOURCE.iter().any(|skip| name == *skip));
        if path.is_dir() {
            if !skipped {
                manifests(&path, out)?;
            }
        } else if path.file_name().is_some_and(|name| name == "Cargo.toml") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn every_bench_workspace_holds_the_root_lint_floor() -> TestResult {
    let root = root();
    let floor = strict_lints(&fs::read_to_string(root.join("Cargo.toml"))?);
    assert!(
        floor.len() > 100,
        "the root floor read as {} lints; the reader lost the tables",
        floor.len()
    );
    let mut found = Vec::new();
    manifests(&root.join("bench"), &mut found)?;
    found.sort();
    let mut shortfalls = Vec::new();
    let mut roots = 0_usize;
    for path in &found {
        let text = fs::read_to_string(path)?;
        let relative = path
            .strip_prefix(&root)?
            .to_string_lossy()
            .replace('\\', "/");
        let declares = |header: &str| text.lines().any(|line| line.trim() == header);
        if declares("[workspace]") {
            roots = roots.saturating_add(1);
            let held = strict_lints(&text);
            let missing: Vec<&String> = floor.difference(&held).collect();
            if !missing.is_empty() {
                shortfalls.push(format!("{relative} holds the floor without {missing:?}"));
            }
        }
        if declares("[package]") && relative != NOT_BUILT_IN_PLACE && !inherits_lints(&text) {
            shortfalls.push(format!(
                "{relative} does not set `[lints] workspace = true`"
            ));
        }
    }
    assert!(
        roots >= 4,
        "found {roots} bench workspace roots; bench/ holds four"
    );
    assert!(shortfalls.is_empty(), "{}", shortfalls.join("\n"));
    Ok(())
}

#[test]
fn the_floor_reader_sees_only_strict_workspace_lints() {
    let manifest = "[package]\nname = \"x\"\n\n[workspace.lints.rust]\nmissing_docs = \"deny\"\n\
                    unexpected_cfgs = { level = \"warn\" }\n\n[workspace.lints.clippy]\n\
                    unwrap-used = \"forbid\"\nfloat_cmp = { level = \"deny\", priority = 1 }\n\
                    todo = \"warn\"\n\n[workspace.lints.rustdoc]\nbroken_intra_doc_links = \"deny\"\n\n\
                    [lints]\nworkspace = true\n";
    let held: Vec<String> = strict_lints(manifest).into_iter().collect();
    assert_eq!(
        held,
        [
            "clippy::float_cmp",
            "clippy::unwrap_used",
            "rust::missing_docs"
        ],
        "strict rust and clippy lints only, dashes read as underscores"
    );
    assert!(inherits_lints(manifest), "the package inherits");
    assert!(
        !inherits_lints("[workspace.lints.rust]\nworkspace = true\n"),
        "a workspace key outside `[lints]` is not inheritance"
    );
}
