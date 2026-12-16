//! A member that emits a renamed crate's paths moves major with the rename.
//!
//! `script!` expands through `lgwks_ast` and `lgwks_macros` to `::lgwks_runtime`
//! paths (ADR 0052). Their releases on crates.io before the rename expand to the
//! old name, so a release that names the new one must sit on a major no caret pin
//! on an old release reaches; else a consumer's `cargo update` pulls in paths its
//! build cannot resolve. The Opus review of PR 1351 found both left on their old
//! majors, and every hand-typed pin of them had moved six times in 14 days.
//!
//! The model: a member that emits the renamed crate's paths owes a manifest major
//! above every major it released before the renamed crate's first release. Seeded
//! trees plant members left on an old major; the check names exactly those, and
//! the committed tree owes nothing.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;

use lgwks_deps::release_pins::{Release, files_under};

use crate::changelog_rows::{release_row, release_rows};
use crate::seed::{Rng, Trace};
use crate::sim_release_pins::committed;

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// The crate the rename produced.
const RENAMED: &str = "lgwks_runtime";

/// How many seeded trees each run judges; each is text in memory, no disk.
const SEEDS: u64 = 512;

/// The most directory entries a walk of one member's sources may visit.
const WALK_LIMIT: usize = 200_000;

/// The major of a plain `MAJOR.MINOR.PATCH`.
fn major(version: &str) -> Result<u64, Box<dyn Error>> {
    let (head, _) = version.split_once('.').ok_or("a version with no minor")?;
    Ok(head.parse()?)
}

/// Each member of `emitters` whose manifest major is not above every major it
/// released before `renamed` first released. `rows` run newest first.
fn owed(
    rows: &[Vec<Release>],
    manifests: &[Release],
    emitters: &BTreeSet<String>,
    renamed: &str,
) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let first = rows
        .iter()
        .rposition(|row| row.iter().any(|release| release.0 == renamed));
    let older = match first {
        Some(at) => rows
            .get(at.saturating_add(1)..)
            .ok_or("a row past the end")?,
        None => rows,
    };
    let mut owing = BTreeSet::new();
    for emitter in emitters {
        let manifest = manifests
            .iter()
            .find(|manifest| manifest.0 == *emitter)
            .ok_or_else(|| format!("{emitter} has no manifest"))?;
        let now = major(&manifest.1)?;
        for release in older
            .iter()
            .flatten()
            .filter(|release| release.0 == *emitter)
        {
            if major(&release.1)? >= now {
                owing.insert(emitter.clone());
            }
        }
    }
    Ok(owing)
}

/// One seeded tree: older rows, the renamed crate's first row, manifests that
/// clear every old major, and members the seed left on an old major; the check
/// must name exactly those. The trace is the tree and the verdict.
fn one(seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let width = rng.below(5).saturating_add(2);
    let names: Vec<String> = (0..width).map(|index| format!("c{index}")).collect();
    let mut rows: Vec<Vec<Release>> = Vec::new();
    for _ in 0..rng.below(6) {
        let mut row = Vec::new();
        for name in &names {
            if rng.below(2) == 0 {
                row.push((name.clone(), format!("{}.{}.0", rng.below(9), rng.below(4))));
            }
        }
        rows.push(row);
    }
    let mut emitters = BTreeSet::new();
    let mut planted = BTreeSet::new();
    let mut manifests = vec![(RENAMED.to_owned(), "0.1.0".to_owned())];
    for name in &names {
        let old = rows
            .iter()
            .flatten()
            .filter(|release| release.0 == *name)
            .map(|release| major(&release.1))
            .collect::<Result<Vec<u64>, _>>()?
            .into_iter()
            .max();
        let emits = rng.below(2) == 0;
        let left = emits && old.is_some() && rng.below(3) == 0;
        let now = match old {
            Some(top) if left => top.saturating_sub(u64::from(rng.below(2))),
            Some(top) => top
                .saturating_add(1)
                .saturating_add(u64::from(rng.below(3))),
            None => u64::from(rng.below(5)),
        };
        if emits {
            emitters.insert(name.clone());
        }
        if left {
            planted.insert(name.clone());
        }
        manifests.push((name.clone(), format!("{now}.0.0")));
    }
    let mut first = vec![(RENAMED.to_owned(), "0.1.0".to_owned())];
    for name in &emitters {
        if let Some(manifest) = manifests.iter().find(|manifest| manifest.0 == *name) {
            first.push(manifest.clone());
        }
    }
    rows.insert(0, first);
    let found = owed(&rows, &manifests, &emitters, RENAMED)?;
    assert_eq!(found, planted, "seed {seed}: {rows:?} {manifests:?}");
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    trace.record(&format!("{manifests:?} owes {found:?}"));
    Ok(trace.hash())
}

/// The members whose shipped sources spell the renamed crate's paths, itself
/// aside, and each proc-macro member that depends on one: its expansion writes
/// the emitter's paths into the caller's crate, so it owes the same major.
fn emitters_in_the_tree(members: &[Release]) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = format!("::{RENAMED}");
    let mut emitters = BTreeSet::new();
    for member in members.iter().filter(|member| member.0 != RENAMED) {
        let source = root
            .join("crates")
            .join(member.0.replace('_', "-"))
            .join("src");
        if !source.is_dir() {
            continue;
        }
        for file in files_under(&source, 8, |name| name.ends_with(".rs"), WALK_LIMIT)? {
            if fs::read_to_string(&file)?.contains(&path) {
                emitters.insert(member.0.clone());
                break;
            }
        }
    }
    loop {
        let mut relayers = Vec::new();
        for member in members
            .iter()
            .filter(|member| !emitters.contains(&member.0))
        {
            let manifest = root
                .join("crates")
                .join(member.0.replace('_', "-"))
                .join("Cargo.toml");
            if !manifest.is_file() {
                continue;
            }
            let text = fs::read_to_string(&manifest)?;
            if emitters.iter().any(|emitter| relays(&text, emitter)) {
                relayers.push(member.0.clone());
            }
        }
        if relayers.is_empty() {
            break;
        }
        emitters.extend(relayers);
    }
    Ok(emitters)
}

/// Whether `manifest` is a proc-macro crate whose `[dependencies]` name `emitter`.
fn relays(manifest: &str, emitter: &str) -> bool {
    let proc_macro = manifest
        .lines()
        .any(|line| line.trim().replace(' ', "") == "proc-macro=true");
    let mut in_dependencies = false;
    let mut depends = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_dependencies = line == "[dependencies]";
        } else if in_dependencies
            && line
                .strip_prefix(emitter)
                .is_some_and(|rest| rest.trim_start().starts_with(['=', '.']))
        {
            depends = true;
        }
    }
    proc_macro && depends
}

/// The committed tree owes no major: each member that emits `::lgwks_runtime`
/// sits above every major it released before `lgwks_runtime` 0.1.0, and seeded
/// trees with planted members left behind are named exactly, replaying the same.
#[test]
fn sim_rename_majors_move_every_member_that_emits_the_renamed_paths() -> TestResult {
    let (_, members) = committed()?;
    let emitters = emitters_in_the_tree(&members)?;
    assert!(
        emitters.contains("lgwks_ast"),
        "lgwks_ast emits the script! paths, and the scan no longer sees it: {emitters:?}"
    );
    assert!(
        emitters.contains("lgwks_macros"),
        "lgwks_macros expands script! through lgwks_ast, so it owes the same major: {emitters:?}"
    );
    let changelog = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../CHANGELOG.md"),
    )?;
    let rows: Vec<Vec<Release>> = release_rows(&changelog)
        .into_iter()
        .filter_map(release_row)
        .map(|row| row.released)
        .collect();
    assert_eq!(
        owed(&rows, &members, &emitters, RENAMED)?,
        BTreeSet::new(),
        "a member that emits ::{RENAMED} paths is still on a major released before the rename"
    );
    for seed in 0..SEEDS {
        assert_eq!(
            one(seed)?,
            one(seed)?,
            "seed {seed} replays to the same trace"
        );
    }
    Ok(())
}
