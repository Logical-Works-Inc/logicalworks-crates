//! A real orphan among 1 to 256 idle threads, found by `own_children` (#1253).
//!
//! `own_children` is the list the adoption sweep reaps from. A subreaper's
//! orphan lands on its first live thread, which is the thread-group leader, so
//! the list must name the orphan whatever the number of idle threads the process
//! holds. Each seed draws the thread count, parks that many threads, lets a
//! middle shell fork a sleeper off its output and exit, and asks for the list.
//! The oracle is the pid the shell printed. The bug this catches: a read that
//! refuses a process with many threads, which leaves the sweep with no list and
//! every adopted zombie where it fell.

#![cfg(all(target_os = "linux", feature = "process"))]

use std::error::Error;

use lgwks_std::process::{
    Command, enable_child_subreaper, kill_process, own_children, reap_descendants,
};
use lgwks_std::seeded::Seeded;

use crate::idle_threads::Parked;
use crate::seeded_bytes::poll_within;
use crate::seeded_sweep::SWEEP_SEEDS;

/// What every test here returns.
type TestResult = Result<(), Box<dyn Error>>;

/// The most idle threads a seed draws.
const MAX_IDLE_THREADS: u64 = 256;

/// How many probes a wait on a process the test did not start may spend: a
/// count, not a duration, so the bound is the same on every run.
const PROBE_BUDGET: u32 = 1 << 20;

#[test]
/// The orphan is in the list at every drawn thread count, and the list is
/// sorted: the shape the sweep intersects with its own sets.
fn sim_real_proc_adoptee_found_by_the_sweep_read() -> TestResult {
    enable_child_subreaper()?;
    for seed in SWEEP_SEEDS {
        let mut draw = Seeded::from_seed(seed);
        let idle = usize::try_from(draw.below(MAX_IDLE_THREADS)?.saturating_add(1))?;
        let parked = Parked::start(idle)?;
        let middle = Command::new("sh")
            .arg("-c")
            .arg("sleep 30 >/dev/null 2>&1 & echo $!")
            .output()?;
        let orphan: i32 = String::from_utf8(middle.stdout)?.trim().parse()?;
        let listed = own_children();
        kill_process(orphan)?;
        let settled = poll_within(PROBE_BUDGET, || {
            let reaped = reap_descendants(&[orphan])?;
            Ok((reaped == vec![orphan]).then_some(reaped))
        })?;
        parked.release()?;
        let listed = listed?;
        assert!(
            listed.contains(&orphan),
            "seed {seed:#x}: orphan {orphan} missing from {listed:?} with {idle} idle threads"
        );
        assert!(
            listed.is_sorted(),
            "seed {seed:#x}: the list is sorted: {listed:?}"
        );
        assert!(
            settled.is_some(),
            "seed {seed:#x}: the signalled orphan was never reaped"
        );
    }
    Ok(())
}
