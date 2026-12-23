//! Which Linux rows a pull request runs, under seeded change sets.
//!
//! Source: ADR 0127. Over 40 pull request runs every one of its 61 jobs ran for
//! any change, 115 runner-minutes at p50, and ten workspace slices each rebuilt
//! one suite for 75 s to run 22 s of tests. The slices of `tests_linux` were cut
//! three times in 14 days (runs 45399189913, 47205348985, ADR 0121), and each cut
//! could leave a slice no row ran. Requirement proved (INV-CI-SPEED-1,
//! INV-CI-SLICE-1): for every drawn change, the `changes` step says whether the
//! bot suite reads it; a pull request runs every row of `tests_linux` that its
//! route leaves on and none of `tests_linux_queue`; the queue runs both whole;
//! and each sliced shard that runs runs every one of its slices once.
//!
//! The reference model is `PATHS`, written by hand and not drawn from the
//! step's patterns: whether the bot suite reads each path.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::ci_changes::Fixture;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

const SEEDS: u64 = 48;

/// The `ROUTED` rule the model below implements; a change to one is a change to both.
const ROUTED: &str = "      ROUTED: ${{ (matrix.suite == 'workspace' || matrix.suite == 'apps' || needs.changes.outputs.bot != 'false') && 'true' || 'false' }}\n";

/// Paths a change draws from, each with whether the bot suite reads it: every
/// crate's source and tests, another crate's file `lgwks_runtime` includes,
/// every workspace build input, and paths that lie in no crate.
const PATHS: [(&str, bool); 24] = [
    ("crates/lgwks-std/src/fs.rs", true),
    ("crates/lgwks-std/tests/support/prop.rs", true),
    ("crates/lgwks-std/tests/fs.rs", false),
    ("crates/lgwks-ast/src/lib.rs", true),
    ("crates/lgwks-deps/src/bin/lgwks/new.rs", true),
    ("crates/lgwks-deps/tests/it/main.rs", false),
    ("crates/lgwks-macros/src/lib.rs", true),
    ("crates/lgwks-runtime/src/rt/pool.rs", true),
    ("crates/lgwks-runtime/tests/it/main.rs", true),
    ("crates/lgwks-auth/src/kem.rs", false),
    ("crates/lgwks-search/src/lib.rs", false),
    ("crates/drishti/src/main.rs", false),
    ("Cargo.toml", true),
    ("Cargo.lock", true),
    ("rust-toolchain.toml", true),
    (".cargo/config.toml", true),
    (".config/nextest.toml", true),
    (".github/workflows/ci.yml", true),
    (".github/actions/hosted-rust/action.yml", true),
    ("scripts/gate-lanes.toml", true),
    ("README.md", true),
    ("contract/PUBLIC_SURFACE.toml", true),
    ("bench/async/main.rs", true),
    ("docs/guide.md", false),
];

/// One inline matrix row of `tests_linux` or `tests_linux_queue`.
pub(crate) struct Row<'a> {
    pub(crate) suite: &'a str,
    pub(crate) archive: &'a str,
    shard: String,
    slice: Option<(u32, u32)>,
    /// Whether only the merge queue runs it: a row of `tests_linux_queue`.
    pub(crate) queue: bool,
}

/// The value of `key` in one inline matrix row.
fn field<'a>(row: &'a str, key: &str) -> Option<&'a str> {
    let rest = row.split_once(&format!(" {key}: "))?.1;
    rest.split([',', '}'])
        .next()
        .map(|value| value.trim().trim_matches('"'))
}

/// Every inline matrix row of the two Linux jobs of `text`.
pub(crate) fn linux_rows(text: &str) -> Vec<Row<'_>> {
    let mut job = "";
    let mut rows = Vec::new();
    for line in text.lines() {
        if line.starts_with("  ") && !line.starts_with("   ") && line.ends_with(':') {
            job = line.trim();
        }
        if job.starts_with("tests_linux") && line.starts_with("          - { suite: ") {
            rows.extend(row(line, job == "tests_linux_queue:"));
        }
    }
    rows
}

/// One matrix row, or `None` for a line that names no suite or archive.
fn row(line: &str, queue: bool) -> Option<Row<'_>> {
    let archive = field(line, "archive")?;
    let slice = field(line, "partition")
        .and_then(|value| value.strip_prefix("slice:"))
        .and_then(|value| value.split_once('/'))
        .and_then(|(part, of)| Some((part.parse().ok()?, of.parse().ok()?)));
    let shard = match field(line, "it_group") {
        Some(group) => format!("{archive} {group}"),
        None => archive.to_owned(),
    };
    Some(Row {
        suite: field(line, "suite")?,
        archive,
        shard,
        slice,
        queue,
    })
}

/// Runs the `changes` step on `drawn`, refuses a `bot` the model does not give,
/// and returns whether the step routes the bot rows on.
fn classify_as_modelled(fixture: &Fixture, drawn: &[(&str, bool)]) -> Result<bool, Failure> {
    let bot = drawn.iter().any(|&(_, read)| read);
    let listing: Vec<&str> = drawn.iter().map(|&(path, _)| path).collect();
    let (status, written) = fixture.classify(&listing.join("\n"), 0)?;
    if status != Some(0) {
        return refuse(format!("{listing:?}: the step failed"));
    }
    let said = written.get("bot").map(String::as_str);
    if said != Some(if bot { "true" } else { "false" }) {
        return refuse(format!("{listing:?}: bot {said:?}, model {bot}"));
    }
    Ok(bot)
}

/// Each sliced shard that runs, with the slices it runs.
fn ran_slices(rows: &[&Row<'_>]) -> BTreeMap<String, Vec<(u32, u32)>> {
    let mut shards: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    for row in rows {
        if let Some(slice) = row.slice {
            shards.entry(row.shard.clone()).or_default().push(slice);
        }
    }
    shards
}

/// Why a shard's slices do not cover `1..=M` once, or `None`.
fn slice_gap(slices: &[(u32, u32)]) -> Option<String> {
    let Some(&(_, of)) = slices.first() else {
        return Some("no slice".to_owned());
    };
    let mut parts: Vec<u32> = slices.iter().map(|&(part, _)| part).collect();
    parts.sort_unstable();
    let whole =
        slices.iter().all(|&(_, total)| total == of) && parts == (1..=of).collect::<Vec<u32>>();
    (!whole).then(|| format!("slices {slices:?}"))
}

#[test]
fn sim_a_pull_request_runs_its_crates_rows_and_every_slice_once() -> Result<(), Failure> {
    let workflow = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?;
    if !workflow.contains(ROUTED) {
        return refuse("tests_linux routes its rows by another rule than the model");
    }
    let rows = linux_rows(&workflow);
    let queued = rows.iter().filter(|row| row.queue).count();
    if queued < 4 || rows.len().saturating_sub(queued) < 4 {
        return refuse(format!("{} rows read, {queued} of the queue", rows.len()));
    }
    let fixture = Fixture::new("sim-pr-routing", &[("Cargo.toml", "[workspace]\n")])?;
    // Each path alone first, so every build input is checked whatever the seeds draw.
    let alone = PATHS.iter().try_for_each(|path| {
        classify_as_modelled(&fixture, std::slice::from_ref(path)).map(|_bot| ())
    });
    let swept = alone.and_then(|()| {
        replay_sweep("pr-routing", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
            let mut drawn: Vec<(&str, bool)> = Vec::new();
            for _ in 0..rng.between(1, 5) {
                drawn.push(*rng.pick_named("paths", &PATHS)?);
            }
            let bot = classify_as_modelled(&fixture, &drawn)?;
            let queue = rng.coin();
            let runs = |row: &Row<'_>| {
                queue || (!row.queue && (row.suite == "workspace" || row.suite == "apps" || bot))
            };
            let running: Vec<&Row<'_>> = rows.iter().filter(|row| runs(row)).collect();
            for (shard, slices) in ran_slices(&running) {
                if let Some(gap) = slice_gap(&slices) {
                    return refuse(format!("{drawn:?}: shard {shard} runs {gap}"));
                }
            }
            trace.record_number("rows", u64::try_from(running.len())?);
            Ok(())
        })
    });
    fixture.finish()?;
    swept
}
