//! Matched-semantics async comparison: `lgwks_runtime::rt::supervise::Supervisor`
//! against pinned raw Tokio `JoinSet` + `Semaphore` + `CancellationToken`.
//!
//! # The fairness gate, and why it exists here
//!
//! A comparison between a facade and the engine it wraps is meaningless unless
//! both sides are doing **the same work, with the same bounds, and reporting the
//! same failures**. The existing rig (`main.rs`) already gates the synchronous
//! comparison on identical effect counts *and* identical condition evaluations;
//! this binary carries the same gate for the async comparison, and adds the two
//! facts a facade comparison is usually quietly missing:
//!
//! - **Same in-flight bound.** Both sides hold a permit for a task's whole life.
//!   A `JoinSet` alone has no ceiling — spawning 10,000 futures into it is
//!   *unbounded* — so the baseline here is `JoinSet` plus a `Semaphore`, which is
//!   the closest honest raw equivalent. A baseline without the bound would be
//!   measuring "the facade is slower" while the facade is the only one enforcing
//!   anything.
//! - **Same failure and cancellation semantics.** Every task that ends is
//!   accounted the same way: a returning body is a completion, a body dropped at
//!   a suspension point is an abort, and a cancellation is a cancellation. A
//!   baseline that dropped its `JoinError` would be trivially faster and would
//!   be measuring a program that does less.
//!
//! If either side's work count or bound differs by even one, the run **aborts**
//! rather than printing a ratio. A ratio computed on unequal work is the exact
//! failure the existing rig's evaluation counter was written to catch.
//!
//! # What this rig does not claim
//!
//! - It measures *this host*, at this profile, with this toolchain. Absolute
//!   numbers here are not a cross-platform claim.
//! - It compares the facade against a hand-written raw equivalent, not against a
//!   different scheduler. There is no third engine in this comparison, so this is
//!   a cost-decomposition measurement, not a leaderboard.
//! - The bare-loop floor is a separate scenario, reported as its own line and
//!   never multiplied into the facade/baseline ratio.
//!
//! # Running it
//!
//! ```sh
//! CARGO_TARGET_DIR=/tmp/lgwks-bench-async \
//!   cargo run --release --manifest-path bench/Cargo.toml --bin lgwks-bench-async
//! ```
//!
//! `--json=<path>` writes the machine-readable record; `--rounds=<n>` sets the
//! paired-round count (default 15); `--seed=<n>` fixes the seed so an interval
//! can be reproduced exactly.

// The rig's own statistics module, included by path rather than re-declared.
//
// One copy, for the same reason `sim/seed.rs` exists once and is included by
// every `sim_*` target: a second copy of the quantile and bootstrap arithmetic
// would drift from the one the synchronous rig reports with, and a reader
// comparing the two rigs would be comparing two different statistics under the
// same name. Both binaries call every item in it, so it needs no lint exception.
#[path = "../src/stats.rs"]
mod async_stats;

use std::future::Future;
use std::time::Duration;

pub(crate) use lgwks_std::trace::info;
// ── Allocation counting ─────────────────────────────────────────────────────

// The allocation counter, shared with `bench/` by path inclusion.
//
// It lives in its own file because a second copy of an instrument that produces
// published numbers is a second instrument, and a reader comparing the two rigs
// would be comparing two different measurements under one name. The allocator
// counts every allocation, so a timed round pays for the counter on both sides
// alike — see that file's module docs for what a window reads.
#[path = "../src/alloc_count.rs"]
mod alloc_count;
#[path = "../src/exit.rs"]
mod exit;

// ── The open-loop half ───────────────────────────────────────────────────────

// The open-loop generator, the log-bucketed recorder and the seeded model they
// are both checked against. One module, because the measurement and the model of
// the measurement share the schedule arithmetic (`intended_arrival`) and a second
// copy of that function is a second definition of what "the intended start" is.
mod openloop;

// `--flood-split`: INV-BOT-151's wall-clock half, a report beside the
// deterministic `sim_tenancy_flood` gate (#375).
mod flood;

// ── The split sections ──────────────────────────────────────────────────────

mod allocation;
mod cli;
mod driver;
mod engine;
mod gate;
mod inflight;
mod ladder;
mod matrix;
mod overload;
mod rig;
mod saturation;
mod sides;
mod support;

#[cfg(test)]
mod sim_openloop;

use crate::allocation::allocation_attribution;
use crate::cli::{Flag, Options};
use crate::engine::Admission;
use crate::gate::GateRefusal;
use crate::inflight::in_flight_tiers;
use crate::ladder::tier_ladder;
use crate::matrix::workload_matrix;
use crate::openloop::{SimSpec, simulate};
use crate::overload::{OverloadShape, overload_and_recovery};
pub(crate) use crate::rig::Report;
use crate::rig::{BenchError, build_runtime, scratch_dir};
use crate::saturation::{SweepRun, body_for_bound, saturation_sweep};
use crate::sides::{ScenarioResult, bare_floor, baseline_side, facade_side, measure, mutant_check};
pub(crate) use crate::support::widen;
use crate::support::{host_load_average, micros, print_columns, print_row};

// The seeded simulation family names these at the crate root, exactly as it did
// before the split; the re-export keeps those paths resolving to the one item.
#[cfg(test)]
pub(crate) use crate::gate::SLO_P99_NANOS;
#[cfg(test)]
pub(crate) use crate::saturation::{
    GENERATOR_PLACEMENT_CEILING, MAX_OFFERED_RATE, SWEEP_MULTIPLIERS, capacity_per_second,
    ladder_clamped, sweep_arrivals, sweep_ladder,
};

/// Run one open-loop mode on a runtime of its own.
///
/// The open-loop modes drive a generator across every worker thread and are written
/// as one async body each, so each gets its own `block_on` here rather than being
/// nested inside a runtime the caller already owns: calling `block_on` from inside a
/// runtime is the documented way to deadlock a multi-threaded scheduler, and a
/// measurement rig that hangs is worse than one that refuses.
///
/// `workers` pins the scheduler's thread count and `None` takes the discovered default.
/// That is the closest this host comes to the estate's 1–2 vCPU profile, and the label
/// is deliberately narrower than that profile: see [`build_runtime`].
fn block_on_mode<F, Fut, E>(workers: Option<usize>, body: F) -> Result<(), BenchError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: Into<Box<dyn std::error::Error>>,
{
    block_on(workers, body())?.map_err(|refusal| BenchError::Mode(refusal.into()))
}

/// The one place the rig blocks on a future: a fresh runtime of `workers` threads, driven
/// from `main`'s synchronous thread and never from inside a runtime.
fn block_on<T>(workers: Option<usize>, future: impl Future<Output = T>) -> Result<T, BenchError> {
    Ok(build_runtime(workers)?.block_on(future))
}

/// [`block_on_mode`] for a mode that may produce a [`Report`]: the mode runs on the
/// runtime, and its report is written once `block_on` has returned.
fn block_on_report<F, Fut, E>(workers: Option<usize>, body: F) -> Result<(), BenchError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Option<Report>, E>>,
    E: Into<Box<dyn std::error::Error>>,
{
    let outcome = block_on(workers, body())?;
    if let Some(report) = outcome.map_err(|refusal| BenchError::Mode(refusal.into()))? {
        report.write()?;
    }
    Ok(())
}

/// The seeded open-loop model, run over the same bounds the sweep uses at every bound
/// small enough to sweep exhaustively.
///
/// Every world is simulated twice from its own seed, and the run exits non-zero unless
/// the two agree on the trace hash *and* on every reported figure. That is the same
/// property `tests/it/sim_*` families assert in-process, checked here on the path a
/// reader runs: a generator whose numbers cannot be reproduced from a seed are numbers
/// with no provenance.
fn open_loop_simulation() -> Result<(), BenchError> {
    info!("seeded open-loop simulation — the model the live driver is checked against");
    info!("one seed drives arrival jitter and body length; every world is replayed\n");
    print_columns(&[
        "seed",
        "bound",
        "world",
        "offered/s",
        "admitted",
        "refused",
        "p50 intended us",
        "p99 intended us",
        "p99 actual us",
        "trace hash",
    ]);

    // A permit of a 5 µs body sustains about 200,000 arrivals a second, so each
    // bound's ladder is derived from its own ceiling: a tenth of capacity (quiet), five
    // times capacity (past the knee), and the same five times on the refusal door. The
    // rates are derived rather than typed so a bound is never swept at a rate that does
    // not reach its knee — which would print a saturation arm that saturated nothing.
    const PERMITS_PER_SECOND: u64 = 200_000;
    let mut failures = Vec::new();
    for seed in [
        0x0000_0000_0000_0001_u64,
        0x5EED_0000_0000_0001,
        0xDEAD_BEEF_0000_0001,
    ] {
        for bound in [1_usize, 4, 64] {
            let permits = widen(bound);
            let ladder = [
                (
                    "quiet",
                    permits
                        .saturating_mul(PERMITS_PER_SECOND.div_euclid(10))
                        .max(1),
                    false,
                ),
                (
                    "past the knee",
                    permits.saturating_mul(PERMITS_PER_SECOND * 5),
                    false,
                ),
                (
                    "refusal door",
                    permits.saturating_mul(PERMITS_PER_SECOND * 5),
                    true,
                ),
            ];
            for (what, offered_rate, refuse) in ladder {
                let spec = SimSpec {
                    offered_rate,
                    arrivals: permits.saturating_mul(8),
                    bound,
                    service_min_nanos: 2_000,
                    service_max_nanos: 8_000,
                    jitter: true,
                    refuse_at_bound: refuse,
                    seed,
                };
                let first = simulate(&spec);
                let second = simulate(&spec);
                let replayed = first.trace_hash == second.trace_hash && first == second;
                if !replayed {
                    failures.push(format!(
                        "seed {seed} at bound {bound} at {offered_rate}/s did not replay: \
                         hash {} then {}",
                        first.trace_hash, second.trace_hash
                    ));
                }
                print_row(&[
                    format!("{seed:#x}"),
                    bound.to_string(),
                    what.to_owned(),
                    offered_rate.to_string(),
                    first.admitted.to_string(),
                    first.refused.to_string(),
                    micros(first.p50_intended_nanos),
                    micros(first.p99_intended_nanos),
                    micros(first.p99_actual_nanos),
                    format!("{:#018x}", first.trace_hash),
                ]);
            }
        }
    }
    info!("");

    if !failures.is_empty() {
        let refusal = Err(BenchError::NotReplayed(failures));
        lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "open_loop_simulation: returning an error to the caller");
        return refusal;
    }
    info!(
        "every seeded world replayed to the same trace hash; the p99-intended and \
         p99-actual columns are the coordinated-omission gap, measured on one world read \
         two ways"
    );
    Ok(())
}

/// The saturation and refusal doors are one sweep under two admissions;
/// `--saturation` wins when both are named, as it always has.
fn sweep_admission(options: &Options) -> Option<Admission> {
    if options.raised(Flag::Saturation) {
        Some(Admission::Backpressure)
    } else if options.raised(Flag::Refusal) {
        Some(Admission::Refuse)
    } else {
        None
    }
}

/// The overload run, at the bound the caller named.
fn run_overload(options: &Options) -> Result<(), BenchError> {
    let at_bound = options.overload_bound;
    // The overload run names its own bound, so the body cost is resolved here rather
    // than derived by the sweep: the same `body_for_bound` arithmetic, applied once.
    let at_body = body_for_bound(at_bound, options.capacity_target, options.body_micros);
    block_on_report(options.workers, || {
        overload_and_recovery(
            OverloadShape {
                bound: at_bound,
                knee_rate: options.knee,
                body_micros: at_body,
                baseline_window: Duration::from_secs(options.baseline_seconds),
                overload_window: Duration::from_secs(options.overload_seconds),
                recovery_seconds: Duration::from_secs(
                    options.recovery.seconds(options.baseline_seconds),
                ),
            },
            options.json.as_deref(),
        )
    })
}

/// The workload matrix, against a scratch directory of its own under the host's
/// own temp root rather than a path baked into the source, so it is portable and
/// leaves nothing in the working tree.
fn run_matrix(options: &Options) -> Result<(), BenchError> {
    let dir = scratch_dir("lgwks-matrix")?;
    // The async rows run on the runtime; the durable rows drive the blocking file
    // journal, so they run once that runtime has stopped.
    let mut matrix = block_on(options.workers, workload_matrix())?;
    matrix.durable_rows(&dir);
    if let Err(error) = std::fs::remove_dir_all(&dir) {
        lgwks_std::trace::debug!(%error, dir = %dir.display(), "workload_matrix: the scratch directory was left behind");
    }
    // The rows that passed stay on the record even when one refused.
    let (report, refusal) = match matrix.finish(options.json.as_deref()) {
        Ok(report) => (report, None),
        Err(mut refusal) => (refusal.report.take(), Some(refusal)),
    };
    if let Some(report) = report {
        report.write()?;
    }
    match refusal {
        Some(refusal) => Err(BenchError::Mode(Box::new(refusal))),
        None => Ok(()),
    }
}

/// The provenance every mode's numbers need, printed before the mode's own table so
/// a pasted excerpt carries it. `available_parallelism` is what the runtime would
/// otherwise discover for itself, so the discovered case is printed as the same
/// number the scheduler would have used rather than as the word "default".
///
/// Structured fields rather than an interpolated line: a value the host would not
/// report is absent from the record, not printed as a placeholder a reader could
/// take for a measurement.
fn announce_host(options: &Options) {
    let (load, load_source) = host_load_average();
    let cores = match std::thread::available_parallelism() {
        Ok(count) => Some(count.get()),
        Err(error) => {
            lgwks_std::trace::debug!(%error, "main: the host's parallelism is unreadable");
            None
        }
    };
    let workers = options.workers;
    info!(
        cores,
        workers,
        workers_source = if workers.is_some() {
            "named"
        } else {
            "discovered (available_parallelism)"
        },
        load = load.as_deref(),
        load_source,
        "host"
    );
}

/// Run the one mode the command line named; the first in this order wins when
/// several are named, and none named is the default suite.
fn dispatch(options: &Options) -> Result<(), BenchError> {
    let (workers, json) = (options.workers, options.json.as_deref());
    if options.raised(Flag::FloodSplit) {
        // A report, never a gate: the claim's gate is `sim_tenancy_flood`, and a
        // wall-clock ratio on a shared host reads the host (#375).
        return block_on_mode(workers, || flood::flood_split(options.rounds));
    }
    if options.raised(Flag::SimOpenLoop) {
        // The seeded model runs alone and exits non-zero when a replay diverges: a
        // simulation whose traces do not reproduce is a simulation whose numbers
        // cannot be attributed to a seed, and the gate on it has to be as loud as
        // the fairness gate's.
        return open_loop_simulation();
    }
    if let Some(admission) = sweep_admission(options) {
        return block_on_mode(workers, || {
            saturation_sweep(
                SweepRun {
                    admission,
                    window: Duration::from_secs(options.window_seconds),
                    capacity_target: options.capacity_target,
                    body_override: options.body_micros,
                    body_kind: options.body_kind,
                    cpu_ns_per_round: 0.0,
                    cpu_rounds_override: options.cpu_rounds,
                    workers,
                },
                json,
            )
        });
    }
    if options.raised(Flag::Inflight) {
        return block_on_report(workers, || in_flight_tiers(options.tier, workers, json));
    }
    if options.raised(Flag::Overload) {
        return run_overload(options);
    }
    if options.raised(Flag::AllocAttribution) {
        return block_on_report(workers, || allocation_attribution(json));
    }
    if options.raised(Flag::Matrix) {
        return run_matrix(options);
    }
    if options.raised(Flag::MutantCheck) {
        // The negative control runs alone and exits: a run that also produced a
        // table would leave a reader unable to tell which number the refusal
        // referred to.
        return block_on_mode(workers, mutant_check);
    }
    if options.raised(Flag::Tiers) {
        return block_on_report(workers, || tier_ladder(json));
    }
    default_suite(options)
}

fn main() -> std::process::ExitCode {
    exit::exit_code(run())
}

/// The whole run: install the trace, read the arguments, dispatch the mode.
fn run() -> Result<(), BenchError> {
    // The report is this binary's output, and it goes through the estate's tracing
    // like every other line the workspace emits: levelled, filterable through
    // `LGWKS_LOG`, and written through a handle whose errors the subscriber owns
    // rather than through `println!`, which panics on a closed pipe.
    lgwks_std::trace::install_default("lgwks-bench-async")?;
    let options = cli::parse(std::env::args_os().skip(1)).inspect_err(|error| {
        lgwks_std::trace::debug!(error = ?error, "main: refusing an argument");
    })?;
    announce_host(&options);
    dispatch(&options)
}

/// The scenarios the default suite measures: name, tasks, in-flight bound.
const SCENARIOS: [(&str, usize, usize); 4] = [
    ("quiet-async-bot", 256, 8),
    ("high-fanout", 2048, 32),
    ("at-capacity", 512, 4),
    ("single-permit", 512, 1),
];

/// The allocation report: one round of each side, counted in a window of its own.
fn allocation_report(workers: Option<usize>) -> Result<(), BenchError> {
    block_on(workers, async {
        // Counting runs in its own window, taken strictly around one round of each
        // side and never mixed with a timed round: the counter is a relaxed atomic
        // add on the allocation path, so counting during a timing run would
        // attribute the counter's cost to the code under test.
        alloc_count::reset();
        alloc_count::start();
        let (_, facade_tally) = facade_side(1_024, 8).await;
        alloc_count::stop();
        let (facade_allocs, facade_bytes) = alloc_count::snapshot();

        alloc_count::reset();
        alloc_count::start();
        let (_, baseline_tally) = baseline_side(1_024, 8).await;
        alloc_count::stop();
        // Each window was reset immediately before it was counted, so the
        // snapshot after it *is* the window's total; nothing is subtracted.
        let (baseline_allocs, baseline_bytes) = alloc_count::snapshot();

        info!("allocation report (1024 tasks at bound 8, counted separately from timing):");
        info!("  facade   {facade_allocs:>8} allocations, {facade_bytes:>10} bytes");
        info!("  baseline {baseline_allocs:>8} allocations, {baseline_bytes:>10} bytes");
        let per_task_facade = async_stats::float(facade_allocs) / 1_024.0;
        let per_task_base = async_stats::float(baseline_allocs) / 1_024.0;
        info!(
            "  per task: facade {per_task_facade:.2}, baseline {per_task_base:.2} \
             (a ratio, and an absolute; both are reported)"
        );
        if facade_tally != baseline_tally {
            info!(
                "  void: the two sides did different work \
                 (facade {facade_tally:?}, baseline {baseline_tally:?})"
            );
        }
    })
}

/// Measure every scenario on one runtime, as before: the rounds of all four share
/// its warmed workers.
fn scenario_results(options: &Options) -> Result<Vec<ScenarioResult>, BenchError> {
    let rounds = options.rounds;
    block_on(options.workers, async {
        let mut results = Vec::new();
        for (name, total, bound) in SCENARIOS {
            results.push(measure(name, total, bound, rounds).await?);
        }
        Ok::<_, GateRefusal>(results)
    })?
    .map_err(|refusal| BenchError::Mode(Box::new(refusal)))
}

/// Print the scenario table and return each scenario's JSON row.
fn report_results(results: &[ScenarioResult]) -> Vec<String> {
    info!(
        "{:<16} {:>7} {:>7} {:>11} {:>11} {:>11} {:>11} {:>9}",
        "scenario", "tasks", "bound", "facade p50", "facade p99", "base p50", "base p99", "ratio"
    );
    let mut rows = Vec::with_capacity(results.len());
    for result in results {
        let mut facade_times = result.facade.clone();
        let mut base_times = result.baseline.clone();
        let facade_p50 = async_stats::quantile(&mut facade_times, 0.50);
        let facade_p99 = async_stats::quantile(&mut facade_times, 0.99);
        let base_p50 = async_stats::quantile(&mut base_times, 0.50);
        let base_p99 = async_stats::quantile(&mut base_times, 0.99);
        let ratio = facade_p50 / base_p50;
        // Paired ratio distribution: the unit of analysis is the per-round
        // ratio, so drift that moves both legs of a round cancels.
        let paired: Vec<f64> = result
            .facade
            .iter()
            .zip(result.baseline.iter())
            .map(|(facade, base)| facade / base)
            .collect();
        let (lo, hi) = async_stats::bootstrap_median_ci(&paired, 2_000, 0.95, 0x5EED);
        let distinguishes = async_stats::distinguishes_parity(lo, hi);
        info!(
            "{:<16} {:>7} {:>7} {:>11.6} {:>11.6} {:>11.6} {:>11.6} {:>8.2}x",
            result.name,
            result.total,
            result.bound,
            facade_p50,
            facade_p99,
            base_p50,
            base_p99,
            ratio
        );
        let parity = if distinguishes {
            "distinguishes"
        } else {
            "spans parity"
        };
        info!("                 95% CI on the paired ratio: [{lo:.2}, {hi:.2}] ({parity})");
        rows.push(format!(
            "{{\"scenario\":\"{}\",\"tasks\":{},\"bound\":{},\"facade_p50\":{},\
             \"facade_p99\":{},\"baseline_p50\":{},\"baseline_p99\":{},\
             \"ratio\":{},\"ci_lo\":{},\"ci_hi\":{},\"distinguishes\":{},\
             \"completed\":{},\"cancelled\":{},\"aborted\":{},\"work_units\":{}}}",
            result.name,
            result.total,
            result.bound,
            facade_p50,
            facade_p99,
            base_p50,
            base_p99,
            ratio,
            lo,
            hi,
            distinguishes,
            result.tally.completed,
            result.tally.cancelled,
            result.tally.aborted,
            result.tally.work_units,
        ));
    }
    rows
}

/// Write the machine-readable record. The rows are joined rather than concatenated
/// with a separator: a trailing comma is a syntax error and a missing one is a
/// syntax error too, and a results file that only parses for some row counts is a
/// record nobody can rely on.
fn write_record(
    path: &str,
    rounds: usize,
    floor_time: impl std::fmt::Display,
    rows: &[String],
) -> Result<(), BenchError> {
    let joined = rows.join(",\n");
    let body = format!(
        "{{\n\"tool\":\"lgwks-bench-async\",\n\"rounds\":{rounds},\n\
         \"fairness\":\"paired; aborted on any work-count mismatch\",\n\
         \"floor_seconds\":{floor_time},\n\"scenarios\":[\n{joined}]\n}}\n"
    );
    std::fs::write(path, body)?;
    info!("wrote {path}");
    Ok(())
}

/// The default suite: the four scenarios, paired and gated on identical work.
fn default_suite(options: &Options) -> Result<(), BenchError> {
    info!("lgwks_runtime async matched-semantics comparison (facade vs raw tokio)");
    info!("Every round is paired and gated on identical work; a mismatch aborts the run.\n");

    // The bare floor is measured first, before any runtime is built, so it is
    // genuinely the same counter bump with no scheduler underneath it.
    let (floor_time, floor_units) = bare_floor(4096);

    if options.raised(Flag::AllocReport) {
        allocation_report(options.workers)?;
        info!("");
    }

    let rows = report_results(&scenario_results(options)?);
    info!(
        "\nbare synchronous floor (no scheduler): {floor_time:.6}s for {floor_units} units.\n\
         It is a reference line, never a multiplier on the ratio above."
    );

    if let Some(path) = options.json.as_deref() {
        write_record(path, options.rounds, floor_time, &rows)?;
    }
    Ok(())
}
