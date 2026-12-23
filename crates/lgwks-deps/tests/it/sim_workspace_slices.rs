//! How many slices the workspace suite needs, under seeded suite orders.
//!
//! Source: run 49617248356 failed the run wall at 374 s with every job green:
//! workspace slice 1 of 4 ran 88 s of tests on a slow runner. The workspace
//! rows were cut three times in 14 days (10 slices, then 4, then 6), each count
//! picked by hand. Requirement proved (ADR 0127, INV-CI-SLICE-1): in 95 of 100
//! orders the suite can take, every workspace slice of `ci.yml` ends its tests in
//! the time the run wall leaves them, and the model refuses one slice fewer.
//!
//! The model is the suite as queue run 51161778286 timed it on the hosted
//! runners (4,593 tests): every test of 5 s or more by its time, and the rest
//! spread evenly. nextest slices by position, so each long test lands in a slice
//! the order picks. When the slice's longest test starts first, its tests take the
//! longer of that test and their total over the runner's 4 CPUs; when it
//! starts last, they take that test plus the rest over the 4 CPUs. Queue run
//! 51096454425 ran slice 6 for 171 s on 494 s of tests, the late-start wall,
//! so `.config/nextest.toml` starts the long simulations first.

use std::fs;
use std::path::Path;

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_pr_routing::linux_rows;

const SEEDS: u64 = 1000;

/// Each workspace test of 5 s or more, in milliseconds.
const LONG_MS: [u64; 67] = [
    66_297, 65_978, 63_414, 62_526, 61_175, 54_123, 50_806, 46_465, 38_496, 36_466, 35_451, 35_244,
    29_382, 28_467, 27_394, 26_800, 25_314, 24_137, 21_901, 21_136, 20_052, 19_121, 18_698, 17_962,
    16_042, 14_111, 13_520, 13_206, 12_649, 12_153, 11_974, 11_124, 10_831, 10_614, 9_313, 9_169,
    9_150, 9_018, 8_870, 8_538, 8_498, 8_465, 8_322, 8_190, 7_908, 7_700, 7_672, 7_429, 7_344,
    7_310, 6_893, 6_833, 6_767, 6_574, 6_295, 6_292, 6_268, 5_969, 5_871, 5_841, 5_715, 5_671,
    5_532, 5_511, 5_478, 5_291, 5_122,
];

/// The other 4,526 tests together, in milliseconds; none reaches 5 s.
const REST_MS: u64 = 507_450;

/// The time the run wall leaves a slice's tests: the 330 s limit (300 s and the
/// Director's 10%, 2026-12-04), less 144 s until the tests start (21 s to the
/// runner, 45 s of container and toolchain, 78 s of build) and 17 s for the
/// required row after them, each from run 51161778286.
const LEFT_MS: u64 = 169_000;

/// The CPUs of a hosted `ubuntu-24.04-arm` runner; nextest runs a test on each.
const CPUS: u64 = 4;

/// The longest slice of `slices`, in milliseconds, for one order of the suite.
/// `first` says whether each slice's longest test starts before its others.
fn longest_slice(slices: u32, first: bool, rng: &mut Rng) -> Result<u64, Failure> {
    let count = usize::try_from(slices)?;
    let share = REST_MS.checked_div(u64::from(slices)).ok_or("no slice")?;
    let mut total = vec![share; count];
    let mut longest = vec![0_u64; count];
    for &ms in &LONG_MS {
        let at = usize::try_from(rng.below(slices))?;
        let (Some(sum), Some(top)) = (total.get_mut(at), longest.get_mut(at)) else {
            return refuse(format!("slice {at} of {slices} does not exist"));
        };
        *sum = sum.saturating_add(ms);
        *top = (*top).max(ms);
    }
    let mut wall = 0_u64;
    for (&sum, &top) in total.iter().zip(&longest) {
        let slice = if first {
            top.max(sum.checked_div(CPUS).ok_or("no CPU")?)
        } else {
            let rest = sum.saturating_sub(top).checked_div(CPUS).ok_or("no CPU")?;
            top.saturating_add(rest)
        };
        wall = wall.max(slice);
    }
    Ok(wall)
}

/// The 95th percentile of `walls`.
fn p95(walls: &mut [u64]) -> Result<u64, Failure> {
    walls.sort_unstable();
    let at = walls
        .len()
        .saturating_mul(95)
        .checked_div(100)
        .ok_or("no percentile")?;
    match walls.get(at) {
        Some(&wall) => Ok(wall),
        None => refuse("no seed ran"),
    }
}

/// The committed workspace slice count.
fn committed_slices() -> Result<u32, Failure> {
    let workflow = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?;
    let rows = linux_rows(&workflow);
    let slices = u32::try_from(rows.iter().filter(|row| row.archive == "workspace").count())?;
    if slices < 2 {
        return refuse(format!("ci.yml has {slices} workspace rows"));
    }
    Ok(slices)
}

/// Whether `.config/nextest.toml` starts the workspace simulations first: the
/// override whose filter selects `sim_` tests in lgwks_deps, lgwks_std and
/// lgwks_ast sets a priority above the default 0.
fn simulations_start_first() -> Result<bool, Failure> {
    let config = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.config/nextest.toml"),
    )?;
    for block in config.split("[[profile.default.overrides]]").skip(1) {
        let mut lines = block.lines().map(str::trim);
        let Some(filter) = lines.find_map(|line| line.strip_prefix("filter = ")) else {
            continue;
        };
        let packages = ["lgwks_deps", "lgwks_std", "lgwks_ast"];
        if !filter.contains("test(/(^|::)sim_/)")
            || !packages
                .iter()
                .all(|name| filter.contains(&format!("package({name})")))
        {
            continue;
        }
        let priority = block
            .lines()
            .map(str::trim)
            .find_map(|line| line.strip_prefix("priority = "));
        return Ok(priority
            .and_then(|n| n.parse::<i32>().ok())
            .is_some_and(|n| n > 0));
    }
    Ok(false)
}

#[test]
fn sim_a_slice_whose_longest_test_starts_last_outlasts_the_bound() -> Result<(), Failure> {
    let slices = committed_slices()?;
    let mut late = Vec::new();
    replay_sweep(
        "workspace-slices-late",
        SEEDS,
        |rng: &mut Rng, trace: &mut Trace| {
            let wall = longest_slice(slices, false, rng)?;
            late.push(wall);
            trace.record_number("late", wall);
            Ok(())
        },
    )?;
    let late = p95(&mut late)?;
    if late <= LEFT_MS {
        return refuse(format!(
            "a late start fits {slices} slices: p95 {late} ms, so the model is blind to it"
        ));
    }
    if !simulations_start_first()? {
        return refuse(format!(
            "nextest.toml starts no simulation first, so {slices} slices run p95 {late} ms, past {LEFT_MS} ms"
        ));
    }
    Ok(())
}

#[test]
fn sim_no_workspace_slice_outlasts_the_longest_test() -> Result<(), Failure> {
    let slices = committed_slices()?;
    let first = simulations_start_first()?;
    let (mut committed, mut short) = (Vec::new(), Vec::new());
    replay_sweep(
        "workspace-slices",
        SEEDS,
        |rng: &mut Rng, trace: &mut Trace| {
            let wall = longest_slice(slices, first, rng)?;
            let fewer = longest_slice(slices.saturating_sub(1), first, rng)?;
            committed.push(wall);
            short.push(fewer);
            trace.record_number("wall", wall);
            trace.record_number("fewer", fewer);
            Ok(())
        },
    )?;
    let committed = p95(&mut committed)?;
    if committed > LEFT_MS {
        return refuse(format!(
            "{slices} workspace slices: p95 {committed} ms of tests, past {LEFT_MS} ms"
        ));
    }
    let short = p95(&mut short)?;
    if short <= LEFT_MS {
        return refuse(format!(
            "one slice fewer also fits, p95 {short} ms: cut the {slices} rows"
        ));
    }
    Ok(())
}
