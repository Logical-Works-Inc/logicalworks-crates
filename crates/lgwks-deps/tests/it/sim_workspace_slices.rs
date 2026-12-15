//! How many slices the workspace suite needs, under seeded suite orders.
//!
//! Source: run 49617248356 failed the run wall at 374 s with every job green:
//! workspace slice 1 of 4 ran 88 s of tests on a slow runner. The workspace
//! rows were cut three times in 14 days (10 slices, then 4, then 6), each count
//! picked by hand. Requirement proved (ADR 0127, INV-CI-SLICE-1): in 95 of 100
//! orders the suite can take, no workspace slice of `ci.yml` runs its tests for
//! longer than the suite's longest test plus 10%, the run wall's variation
//! (Director 2026-12-04); and the model refuses the 4 slices that failed.
//!
//! The model is the suite as Oracle timed it on 2026-12-15 (JUnit of 4,132
//! tests): every test of 5 s or more by its time, and the rest spread evenly.
//! nextest slices by position, so each long test lands in a slice the order
//! picks; a slice's tests take the longer of its longest test and its total
//! over the runner's 4 CPUs.

use std::fs;
use std::path::Path;

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_pr_routing::linux_rows;

const SEEDS: u64 = 1000;

/// Each workspace test of 5 s or more, in milliseconds. The two longest are
/// `sim_release_cut` and `sim_release_pins`.
const LONG_MS: [u64; 49] = [
    122_747, 112_500, 63_456, 62_270, 57_112, 56_296, 32_171, 29_786, 23_917, 22_363, 22_086,
    19_683, 19_661, 16_784, 15_761, 15_102, 14_962, 14_546, 14_306, 12_916, 12_544, 11_565, 10_446,
    10_316, 10_018, 9_539, 8_730, 8_147, 8_007, 7_332, 7_222, 6_966, 6_944, 6_745, 6_678, 6_156,
    5_899, 5_740, 5_543, 5_541, 5_530, 5_495, 5_486, 5_343, 5_302, 5_247, 5_237, 5_070, 5_057,
];

/// The other 4,083 tests together, in milliseconds; none reaches 5 s.
const REST_MS: u64 = 723_449;

/// The CPUs of a hosted `ubuntu-24.04-arm` runner; nextest runs a test on each.
const CPUS: u64 = 4;

/// The longest slice of `slices`, in milliseconds, for one order of the suite.
fn longest_slice(slices: u32, rng: &mut Rng) -> Result<u64, Failure> {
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
        let spread = sum.checked_div(CPUS).ok_or("no CPU")?;
        wall = wall.max(top.max(spread));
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

#[test]
fn sim_no_workspace_slice_outlasts_the_longest_test() -> Result<(), Failure> {
    let workflow = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?;
    let rows = linux_rows(&workflow);
    let slices = u32::try_from(rows.iter().filter(|row| row.archive == "workspace").count())?;
    if slices == 0 {
        return refuse("ci.yml has no workspace row");
    }
    let Some(&floor) = LONG_MS.iter().max() else {
        return refuse("no long test");
    };
    let bound = floor.saturating_mul(11).checked_div(10).ok_or("no bound")?;
    let (mut committed, mut four) = (Vec::new(), Vec::new());
    replay_sweep(
        "workspace-slices",
        SEEDS,
        |rng: &mut Rng, trace: &mut Trace| {
            let wall = longest_slice(slices, rng)?;
            let old = longest_slice(4, rng)?;
            committed.push(wall);
            four.push(old);
            trace.record_number("wall", wall);
            trace.record_number("four", old);
            Ok(())
        },
    )?;
    let committed = p95(&mut committed)?;
    if committed > bound {
        return refuse(format!(
            "{slices} workspace slices: p95 {committed} ms of tests, past {bound} ms"
        ));
    }
    let four = p95(&mut four)?;
    if four <= bound {
        return refuse(format!(
            "the model accepts the 4 slices run 49617248356 failed with: p95 {four} ms"
        ));
    }
    Ok(())
}
