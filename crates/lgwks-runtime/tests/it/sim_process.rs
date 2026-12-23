//! Simulation family: the supervised process, driven by a seeded sweep.
//!
//! Every scenario drives the **real** runner — the real
//! [`Supervisor::run_process`](lgwks_runtime::rt::supervise::Supervisor::run_process),
//! the real process-group ownership and cleanup, and real `sh`/`printf`
//! children — through the shared rig in [`sim`]. Nothing here is a mock: a
//! process runner tested against a fake process proves only that the fake
//! tolerates the runner.
//!
//! The seed chooses what a run *does* — how many bytes a child writes, what the
//! capture ceiling is, how it exits, whether a deadline stops it, whether the
//! run future is dropped early — and the run must satisfy the same properties
//! whichever it chose. The test sweeps its seeds twice and requires
//! the two trace hashes to match, so a nondeterministic run fails even when
//! every assertion happens to pass.
//!
//! | Family | Property it pins |
//! |---|---|
//! | `mix` | truncation arithmetic is `min(total, limit)` with `truncated = total > limit`; exit codes, signals, deadline stops, cleanup receipts and early drops all match their drawn scenario |
//!
//! The five scenarios take turns by seed, so each one runs eight times.

#![cfg(all(
    unix,
    feature = "rt",
    feature = "time",
    feature = "sync",
    feature = "process"
))]

use crate::sim;

// The pid-file scratch directory and the group-absence wait are shared with the
// other process test targets, so there is one copy of each.
use crate::process_probe;

use std::error::Error;
use std::num::NonZeroUsize;
use std::time::Duration;

use lgwks_runtime::rt::process::ProcessSpec;
use lgwks_runtime::rt::runtime::Runtime;
use lgwks_runtime::rt::supervise::{CleanupReceipt, Supervisor};

use process_probe::{drop_after_pid, wait_group_stopped};

use sim::Band;

/// What a scenario reports when a precondition did not hold.
type TestResult = Result<(), Box<dyn Error>>;

/// The seeds this family sweeps: eight for each of the five scenarios.
const SEEDS: u64 = 40;

/// A shell spec running `script` with both streams captured to `limit`.
fn captured(script: &str, limit: NonZeroUsize) -> ProcessSpec {
    let mut spec = ProcessSpec::new("sh");
    spec.arg("-c").arg(script);
    spec.capture_stdout(limit);
    spec.capture_stderr(limit);
    spec
}

/// A shell spec running `script` with its streams inherited.
fn plain(script: &str) -> ProcessSpec {
    let mut spec = ProcessSpec::new("sh");
    spec.arg("-c").arg(script);
    spec
}

/// Run `spec` to completion on a fresh single-slot supervisor.
fn run(
    runtime: &Runtime,
    spec: &ProcessSpec,
) -> Result<lgwks_runtime::rt::process::ProcessRun, Box<dyn Error>> {
    let mut supervisor = Supervisor::new(1);
    Ok(runtime.block_on(supervisor.run_process(spec))?)
}

// ── Scenario kinds ──────────────────────────────────────────────────────────

/// A child writes `total` zero bytes; the retained head is `min(total, limit)`.
fn output_case(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    let drawn = sim.rng().between(1, 2048);
    let total = sim.rng().between(1, 20000);
    let limit = NonZeroUsize::new(usize::try_from(drawn)?).ok_or("a limit is drawn from one up")?;
    let script = format!("head -c {total} /dev/zero");
    let run = run(runtime, &captured(&script, limit))?;
    let expected = usize::try_from(total.min(drawn))?;
    assert_eq!(
        run.stdout().bytes().len(),
        expected,
        "retained bytes must be min(total, limit): total={total} limit={limit}"
    );
    assert!(
        run.stdout().bytes().iter().all(|byte| *byte == 0),
        "the retained head of a zero stream is zeros"
    );
    assert_eq!(
        run.stdout().total_bytes(),
        u64::from(total),
        "the exact total is reported even when truncated"
    );
    assert_eq!(
        run.stdout().truncated(),
        total > drawn,
        "truncation is exactly total > limit"
    );
    sim.record("output");
    sim.trace.record_number("limit", u64::from(drawn));
    sim.trace.record_number("total", u64::from(total));
    sim.trace
        .record_number("retained", run.stdout().bytes().len());
    sim.trace
        .record_number("truncated", u64::from(run.stdout().truncated()));
    Ok(())
}

/// A child exits with a code drawn from the seed.
fn exit_case(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    let code = sim.rng().between(0, 7);
    let script = format!("exit {code}");
    let run = run(runtime, &plain(&script))?;
    assert_eq!(
        run.exit_code(),
        Some(i32::try_from(code)?),
        "the drawn exit code must survive"
    );
    assert!(!run.deadline_fired(), "no deadline was set");
    sim.record("exit");
    sim.trace.record_number("code", u64::from(code));
    let exited = run.exit_code().ok_or("an exited child reports its code")?;
    sim.trace.record_number("exit-code", u64::try_from(exited)?);
    Ok(())
}

/// A child kills itself with SIGTERM; the signal is reported, not a code.
fn signal_case(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    let run = run(runtime, &plain("kill -TERM $$"))?;
    assert_eq!(run.exit_code(), None, "a signal death has no exit code");
    assert_eq!(run.signal(), Some(15), "the terminating signal is reported");
    sim.record("signal");
    let signal = run.signal().ok_or("a signalled child reports its signal")?;
    sim.trace.record_number("signal", u64::try_from(signal)?);
    Ok(())
}

/// A deadline stops a child that would otherwise run for seconds.
fn deadline_case(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    let millis = sim.rng().between(20, 100);
    let mut spec = plain("sleep 5");
    spec.deadline(Duration::from_millis(u64::from(millis)));
    let run = run(runtime, &spec)?;
    assert!(
        run.deadline_fired(),
        "the supervisor's stop must be reported as a deadline"
    );
    assert_eq!(run.status(), None, "the deadline stopped the child");
    assert_ne!(
        *run.cleanup(),
        CleanupReceipt::CleanupFailed,
        "the group kill must have been delivered"
    );
    sim.record("deadline");
    sim.trace.record_number("millis", u64::from(millis));
    sim.trace
        .record_number("deadline-fired", u64::from(run.deadline_fired()));
    Ok(())
}

/// The run future is dropped mid-flight; the group it owned must be gone.
fn drop_case(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    let dir = sim.scratch("process-mix")?;
    let pid_file = dir.join("child.pid");
    // The descendant is forked before the pid is written, so the drop lands
    // after the fork (T20), never while one is in progress.
    let script = format!("sleep 5 & echo $$ > {}; wait", pid_file.display());
    let spec = plain(&script);
    let pid = runtime.block_on(async {
        let mut supervisor = Supervisor::new(1);
        lgwks_runtime::rt::time::timeout(
            Duration::from_secs(5),
            drop_after_pid(supervisor.run_process(&spec), &pid_file),
        )
        .await
        .ok()
        .flatten()
    });
    let pid =
        pid.ok_or_else(|| std::io::Error::other("the dropped run never started its child"))?;
    let stopped = wait_group_stopped(pid, Duration::from_secs(2));
    assert!(
        stopped,
        "an early drop must leave no process of its group running: {}",
        process_probe::describe_group(pid)
    );
    sim.record("drop");
    Ok(())
}

/// The scenario this seed takes, by turns.
fn mix(sim: &mut sim::Sim, runtime: &Runtime) -> TestResult {
    match sim.seed.wrapping_rem(5) {
        0 => output_case(sim, runtime),
        1 => exit_case(sim, runtime),
        2 => signal_case(sim, runtime),
        3 => deadline_case(sim, runtime),
        _ => drop_case(sim, runtime),
    }
}

// ── The sweep ───────────────────────────────────────────────────────────────

/// One runtime serves every seed, so the sweep measures the runner rather than
/// runtime construction.
#[test]
fn a_run_is_reported_as_it_ended() -> TestResult {
    let runtime = Runtime::new()?;
    sim::assert_replays(Band::new(0, SEEDS), |sim| mix(sim, &runtime))
}

/// The rig drives a real child, not a stand-in for one.
#[test]
fn the_sweep_drives_a_real_child() -> TestResult {
    let runtime = Runtime::new()?;
    let run = run(&runtime, &plain("exit 0"))?;
    assert_eq!(
        run.exit_code(),
        Some(0),
        "the seeded sweep must observe a real process exit"
    );
    Ok(())
}
