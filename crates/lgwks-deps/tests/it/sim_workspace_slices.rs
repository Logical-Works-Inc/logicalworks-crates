//! How many slices the workspace suite needs, under seeded suite orders.
//!
//! Source: run 49617248356 failed the run wall at 374 s with every job green:
//! workspace slice 1 of 4 ran 88 s of tests on a slow runner. The rows were cut
//! by hand to 10 slices, then 4, then 6, and stayed at 6 when the suite shrank to
//! a third. Requirement proved (ADR 0127, INV-CI-SLICE-1): in 95 of 100 orders the
//! suite can take, every workspace slice of `ci.yml` ends its tests in the time
//! the run leaves them, and one slice fewer does not, so the count follows the suite.
//!
//! The model is the suite as queue run 51224511297 timed it on the hosted runners
//! (4,217 tests): every test of 5 s or more by its time, and the rest spread
//! evenly. nextest slices by position, so each long test lands in a slice the order
//! picks, and a slice's tests take the longer of its longest test and its total
//! over the runner's 4 CPUs.

use std::fs;
use std::path::Path;

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_pr_routing::linux_rows;

const SEEDS: u64 = 1000;

/// Each workspace test of 5 s or more, in milliseconds.
const LONG_MS: [u64; 19] = [
    20_041, 17_039, 16_151, 13_348, 11_981, 11_951, 8_689, 8_629, 8_082, 7_924, 6_894, 6_777,
    6_468, 6_222, 5_992, 5_960, 5_537, 5_459, 5_071,
];

/// The other 4,198 tests together, in milliseconds; none reaches 5 s.
const REST_MS: u64 = 354_403;

/// The time a slice's tests have. The run's 300 s, less 144 s until they start (21 s to
/// the runner, 45 s of container and toolchain, 78 s of build) and 17 s for the required
/// row after them, is 139 s; a slow runner takes a fifth of that.
const LEFT_MS: u64 = 111_000;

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

#[test]
fn sim_the_workspace_slices_are_as_many_as_the_suite_needs() -> Result<(), Failure> {
    let slices = committed_slices()?;
    let (mut committed, mut short) = (Vec::new(), Vec::new());
    replay_sweep(
        "workspace-slices",
        SEEDS,
        |rng: &mut Rng, trace: &mut Trace| {
            let wall = longest_slice(slices, rng)?;
            let fewer = longest_slice(slices.saturating_sub(1), rng)?;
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
