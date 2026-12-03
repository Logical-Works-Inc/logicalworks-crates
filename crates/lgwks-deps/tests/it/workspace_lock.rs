//! The workspace's own `Cargo.lock`, read with the shipped lock reader.
//!
//! Sources: rustc's future-incompatibility report (`cargo report
//! future-incompatibilities`), rust-lang/rust#74840 (static of uninhabited
//! type) and rust-lang/rust#127909 (re-export of a private `extern crate`).
//! Requirement proved: INV-SEC-AUDIT-2, the lock resolves no package rustc
//! will refuse (crates#1122, zed#67338).

use std::error::Error;
use std::path::Path;

use lgwks_deps::lock::parse;

/// A shared test result.
type TestResult = Result<(), Box<dyn Error>>;

/// Packages rustc reports as future-incompatible, by name and version.
const FUTURE_INCOMPATIBLE: [(&str, &str); 2] = [("block", "0.1.6"), ("proc-macro-error2", "2.0.1")];

#[test]
/// gpui 0.2.2 from crates.io pulled both packages; the Zed main pin dropped
/// them, and this fails the suite if either comes back.
fn the_workspace_lock_resolves_no_future_incompatible_crate() -> TestResult {
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let resolved = parse(&std::fs::read_to_string(lock)?)?;
    let flagged: Vec<String> = resolved
        .iter()
        .filter(|package| {
            FUTURE_INCOMPATIBLE
                .iter()
                .any(|&(name, version)| package.name() == name && package.version() == version)
        })
        .map(|package| format!("{} {}", package.name(), package.version()))
        .collect();
    assert_eq!(
        flagged,
        Vec::<String>::new(),
        "future-incompatible crates resolved"
    );
    Ok(())
}

/// The crates an `upstream-pin` row of `contract/PATCHES.toml` names.
fn upstream_pins(patches: &str) -> Vec<String> {
    patches
        .split("[[patch]]")
        .filter(|row| {
            row.lines()
                .any(|line| line.trim() == "kind = \"upstream-pin\"")
        })
        .filter_map(|row| {
            row.lines()
                .find_map(|line| line.trim().strip_prefix("crate = \""))
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_owned)
        })
        .collect()
}

#[test]
/// `cargo publish` drops a `git` key and resolves the `version` beside it on
/// crates.io, so a direct git edge uploads only when crates.io holds that
/// release. An `upstream-pin` row names it. `gpui_platform` had no row and
/// no release, and `cargo publish -p lgwks_deps` refused it on 2026-12-02
/// ("no matching package named `gpui_platform` found", crates#1122, ADR 0097).
fn every_direct_git_edge_names_its_registry_release() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let resolved = parse(&std::fs::read_to_string(root.join("Cargo.lock"))?)?;
    let pinned = upstream_pins(&std::fs::read_to_string(
        root.join("contract/PATCHES.toml"),
    )?);
    let mut unpinned = Vec::new();
    for member in resolved.iter().filter(|package| package.source().is_none()) {
        for spelling in member.dependencies() {
            let mut words = spelling.split_whitespace();
            let Some(name) = words.next() else { continue };
            let version = words.next();
            let from_git = resolved.iter().any(|package| {
                package.name() == name
                    && version.is_none_or(|wanted| package.version() == wanted)
                    && package
                        .source()
                        .is_some_and(|source| source.starts_with("git+"))
            });
            if from_git && !pinned.iter().any(|pin| pin == name) {
                unpinned.push(format!("{} -> {spelling}", member.name()));
            }
        }
    }
    assert_eq!(
        unpinned,
        Vec::<String>::new(),
        "a workspace member depends on a git package with no upstream-pin row"
    );
    Ok(())
}
