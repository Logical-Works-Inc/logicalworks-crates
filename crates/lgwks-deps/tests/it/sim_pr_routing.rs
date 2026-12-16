//! Which Linux rows a pull request runs, under seeded change sets.
//!
//! Source: ADR 0127. Over 40 pull request runs every one of the 61 jobs ran for
//! any change, 115 runner-minutes at p50, and ten workspace slices each rebuilt
//! one suite for 75 s to run 22 s of tests. The slices of `tests_linux` were cut
//! three times in 14 days (runs 45399189913, 47205348985, ADR 0121), and each cut
//! could leave a slice no row ran. Requirement proved (INV-CI-SPEED-1,
//! INV-CI-SLICE-1): for every drawn change, the `changes` step names exactly the
//! crates it touches, or ` all `; every row with no `queue` runs; a `queue` row
//! runs exactly when its crate or a workspace build input changed; and each
//! sliced shard that runs runs every one of its slices once.
//!
//! The reference model is `PATHS`, written by hand and not drawn from the
//! step's patterns: the crates each path's change reaches (its own, and
//! `lgwks-runtime` when the bot suite reads it), and whether it is a workspace
//! build input.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::ci_changes::Fixture;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

const SEEDS: u64 = 48;

/// The `ROUTED` rule the model below implements; a change to one is a change to both.
const ROUTED: &str = "      ROUTED: ${{ (matrix.suite == 'workspace' || matrix.suite == 'apps' || needs.changes.outputs.bot != 'false') && (!matrix.queue || github.event_name != 'pull_request' || contains(needs.changes.outputs.own, ' all ') || contains(needs.changes.outputs.own, format(' {0} ', matrix.queue))) && 'true' || 'false' }}\n";

/// The bot suite reads it: `lgwks_runtime` builds it, includes it or runs against it.
const BOT: &str = "lgwks-runtime";

/// Paths a change draws from, each with the crates `own` must name for it and
/// whether it is a workspace build input: every crate's source and tests,
/// another crate's file `lgwks_runtime` includes, every workspace build input, and
/// paths that lie in no crate.
const PATHS: [(&str, &[&str], bool); 24] = [
    ("crates/lgwks-std/src/fs.rs", &["lgwks-std", BOT], false),
    (
        "crates/lgwks-std/tests/support/prop.rs",
        &["lgwks-std", BOT],
        false,
    ),
    ("crates/lgwks-std/tests/fs.rs", &["lgwks-std"], false),
    ("crates/lgwks-ast/src/lib.rs", &["lgwks-ast", BOT], false),
    (
        "crates/lgwks-deps/src/bin/lgwks/new.rs",
        &["lgwks-deps", BOT],
        false,
    ),
    ("crates/lgwks-deps/tests/it/main.rs", &["lgwks-deps"], false),
    (
        "crates/lgwks-macros/src/lib.rs",
        &["lgwks-macros", BOT],
        false,
    ),
    ("crates/lgwks-runtime/src/rt/pool.rs", &[BOT], false),
    ("crates/lgwks-runtime/tests/it/main.rs", &[BOT], false),
    ("crates/lgwks-auth/src/kem.rs", &["lgwks-auth"], false),
    ("crates/lgwks-search/src/lib.rs", &["lgwks-search"], false),
    ("crates/drishti/src/main.rs", &["drishti"], false),
    ("Cargo.toml", &[BOT], true),
    ("Cargo.lock", &[BOT], true),
    ("rust-toolchain.toml", &[BOT], true),
    (".cargo/config.toml", &[BOT], true),
    (".config/nextest.toml", &[BOT], true),
    (".github/workflows/ci.yml", &[BOT], true),
    (".github/actions/hosted-rust/action.yml", &[BOT], true),
    ("scripts/gate-lanes.toml", &[BOT], true),
    ("README.md", &[BOT], false),
    ("contract/PUBLIC_SURFACE.toml", &[BOT], false),
    ("bench/async/main.rs", &[BOT], false),
    ("docs/guide.md", &[], false),
];

/// One inline `tests_linux` matrix row.
pub(crate) struct Row<'a> {
    pub(crate) suite: &'a str,
    pub(crate) archive: &'a str,
    shard: String,
    slice: Option<(u32, u32)>,
    pub(crate) queue: Option<&'a str>,
}

/// The value of `key` in one inline matrix row.
fn field<'a>(row: &'a str, key: &str) -> Option<&'a str> {
    let rest = row.split_once(&format!(" {key}: "))?.1;
    rest.split([',', '}'])
        .next()
        .map(|value| value.trim().trim_matches('"'))
}

/// Every inline `tests_linux` matrix row of `text`.
pub(crate) fn linux_rows(text: &str) -> Vec<Row<'_>> {
    text.lines()
        .filter(|line| line.starts_with("          - { suite: "))
        .filter_map(|row| {
            let archive = field(row, "archive")?;
            let slice = field(row, "partition")
                .and_then(|value| value.strip_prefix("slice:"))
                .and_then(|value| value.split_once('/'))
                .and_then(|(part, of)| Some((part.parse().ok()?, of.parse().ok()?)));
            let shard = match field(row, "it_group") {
                Some(group) => format!("{archive} {group}"),
                None => archive.to_owned(),
            };
            Some(Row {
                suite: field(row, "suite")?,
                archive,
                shard,
                slice,
                queue: field(row, "queue"),
            })
        })
        .collect()
}

/// The crates the model says `drawn` touch, and whether one is a build input.
fn model(drawn: &[(&str, &[&str], bool)]) -> (BTreeSet<String>, bool) {
    let mut crates = BTreeSet::new();
    let mut all = false;
    for &(_, owners, input) in drawn {
        crates.extend(owners.iter().map(|owner| (*owner).to_owned()));
        all |= input;
    }
    (crates, all)
}

/// Runs the `changes` step on `drawn`, refuses an `own` the model does not
/// give, and returns whether the step routes the bot rows on.
fn classify_as_modelled(
    fixture: &Fixture,
    drawn: &[(&str, &[&str], bool)],
) -> Result<bool, Failure> {
    let (crates, all) = model(drawn);
    let listing: Vec<&str> = drawn.iter().map(|&(path, _, _)| path).collect();
    let (status, written) = fixture.classify(&listing.join("\n"), 0)?;
    if status != Some(0) {
        return refuse(format!("{listing:?}: the step failed"));
    }
    let own = written.get("own").ok_or("the step wrote no `own`")?;
    let named: BTreeSet<String> = own
        .split_whitespace()
        .filter(|name| *name != "all")
        .map(str::to_owned)
        .collect();
    if named != crates || own.contains(" all ") != all {
        return refuse(format!(
            "{listing:?}: own {own:?}, model {crates:?} all={all}"
        ));
    }
    Ok(written.get("bot").map(String::as_str) != Some("false"))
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
    if rows.len() < 20 || !rows.iter().any(|row| row.queue.is_some()) {
        return refuse(format!("{} rows read, none marked queue", rows.len()));
    }
    let fixture = Fixture::new("sim-pr-routing", &[("Cargo.toml", "[workspace]\n")])?;
    // Each path alone first, so every build input is checked whatever the seeds draw.
    let alone = PATHS.iter().try_for_each(|path| {
        classify_as_modelled(&fixture, std::slice::from_ref(path)).map(|_bot| ())
    });
    let swept = alone.and_then(|()| {
        replay_sweep("pr-routing", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
            let mut drawn: Vec<(&str, &[&str], bool)> = Vec::new();
            for _ in 0..rng.between(1, 5) {
                drawn.push(*rng.pick_named("paths", &PATHS)?);
            }
            let (crates, all) = model(&drawn);
            let bot = classify_as_modelled(&fixture, &drawn)?;
            let runs = |row: &Row<'_>| {
                (row.suite == "workspace" || row.suite == "apps" || bot)
                    && row.queue.is_none_or(|owner| all || crates.contains(owner))
            };
            let running: Vec<&Row<'_>> = rows.iter().filter(|row| runs(row)).collect();
            if let Some(row) = rows
                .iter()
                .find(|row| row.queue.is_none() && bot && !runs(row))
            {
                return refuse(format!(
                    "{drawn:?}: {} caught defects and did not run",
                    row.archive
                ));
            }
            for (shard, slices) in ran_slices(&running) {
                if let Some(gap) = slice_gap(&slices) {
                    return refuse(format!("{drawn:?}: shard {shard} runs {gap}"));
                }
            }
            trace.record_number("rows", u64::try_from(running.len())?);
            trace.record_number("crates", u64::try_from(crates.len())?);
            Ok(())
        })
    });
    fixture.finish()?;
    swept
}
