//! The blocking pool's public journey, through pools this binary owns (#264,
//! ADR 0119).
//!
//! `sim_pool_lifetime` drives the crate-private pool directly; nothing outside
//! this crate can reach that. What only an outside caller can show is the
//! public contract: a `BlockingPool` built at a ceiling keeps it, a seeded
//! burst through `try_spawn_blocking` runs every job once, a shutdown with work
//! in flight reports what is left and a later one joins it, and a closed pool
//! refuses both entry points while a sibling pool keeps admitting work.
//!
//! The binary stands beside `tests/it` because the journey shuts its pool down,
//! and its cargo test name is `sim_task_pool_public`, which the
//! simulation-evidence lane counts. One journey, one seed, in order:
//!
//! 1. `BlockingPool::with_threads(ceiling)` fixes the ceiling; zero is refused.
//! 2. A seeded burst runs through `try_spawn_blocking`, every job returning its
//!    own value; its trace is the one the seed alone predicts.
//! 3. A second pool keeps its own ceiling beside the first.
//! 4. Shutdown lets the queued and running jobs finish and joins every thread.
//! 5. Admission is closed: both entry points refuse, the never-refusing one
//!    with `JoinError::Refused` as its awaiter's outcome, and the job never
//!    runs; a second shutdown has nothing left to join, and the sibling pool
//!    still runs work.
//!
//! A failure names its seed.

// Fixtures more than one module uses, declared here once: a file loaded as a
// module twice is two copies of every type in it, and clippy refuses it. This
// binary is its own crate root, so it declares what it uses under the names the
// other families already gave them.
#[path = "support/gate.rs"]
mod gate;
#[path = "support/rng.rs"]
mod rng;
#[path = "support/seeded_sweep.rs"]
mod seeded_sweep;

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use lgwks_std::task::{
    BlockingPool, JoinError, PoolConfigError, PoolShutdown, SpawnError, block_on, join_all,
};

use crate::gate::Gate;
use crate::rng::Rng;
use crate::seeded_sweep::seeded_stream;
use crate::seeded_sweep::{SWEEP_SEEDS, fold_usize, initial_trace, next_index};

/// What the journey returns: a refused pool or a failed job ends it with the
/// cause.
type JourneyResult<T = ()> = Result<T, Box<dyn Error>>;

/// The smallest ceiling a seed may draw: above one, so a burst of the drawn
/// size can be both under and over the ceiling.
const MIN_CEILING: usize = 2;

/// The largest ceiling a seed may draw. Small on purpose: a journey at 512
/// threads measures the host's thread budget, not the pool.
const MAX_CEILING: usize = 17;

/// Most jobs the burst submits.
const MAX_BURST: usize = 64;

/// Most jobs the shutdown journey leaves in flight at the deadline.
const MAX_GATED: usize = 8;

/// The deadline a shutdown of a burst of gated jobs is given once the gate
/// opens: the jobs are then ordinary work, and nothing here waits on a
/// machine's speed.
const GENEROUS: Duration = Duration::from_secs(30);

/// A deadline shorter than jobs held at a shut gate can take, so the report
/// under test is the one a caller gets when its patience runs out.
const TOO_SHORT: Duration = Duration::from_millis(50);

/// The value job `index` of a burst seeded by `seed` must return: computed
/// from the seed and position alone, so a result that crossed to another job
/// or another burst cannot match.
fn expected(seed: u64, index: usize) -> usize {
    // The value is an index-width number end to end: the seed becomes the base
    // through the shared word fold and the position is added to it, so two
    // positions of one burst can never share a value and no conversion between
    // the 64-bit seed and the index width can truncate one.
    let mut stream = seeded_stream(seed);
    next_index(&mut stream).wrapping_add(index)
}

/// The trace a correct burst of `jobs` jobs under `seed` folds, computed from
/// the seed alone with no pool: the independent oracle the burst replays to.
fn reference_trace(seed: u64, jobs: usize) -> u64 {
    let mut trace = initial_trace();
    for index in 0..jobs {
        fold_usize(&mut trace, expected(seed, index));
    }
    trace
}

/// The burst a seed draws: how many jobs, and how many yields each spends.
fn burst(seed: u64, jobs: usize) -> Vec<(usize, usize)> {
    let mut rng = Rng::new(seed);
    (0..jobs).map(|index| (index, rng.below(32))).collect()
}

/// Spends `work` yields, so the burst's jobs overlap on the pool's threads.
fn work_for(work: usize) {
    for _ in 0..work {
        std::thread::yield_now();
    }
}

/// Holds the burst's first job until a second job is running beside it, or
/// until [`COMPANY_YIELDS`] yields have passed.
///
/// Without it, "two jobs ran at once" is a claim about the host's scheduler: on
/// a fast machine the first job can finish its yields before the second is
/// submitted, and a correct pool reports a peak of one. Holding the first job
/// makes overlap a property of the pool. A pool with a ceiling of two or more
/// starts the second job on another thread and releases this wait; a pool that
/// ran jobs one at a time never does, and the peak assertion then names it.
fn wait_for_company(running: &AtomicUsize) {
    for _ in 0..COMPANY_YIELDS {
        if running.load(Ordering::SeqCst) >= 2 {
            return;
        }
        std::thread::yield_now();
    }
}

/// How many yields the first job gives a second one to start beside it: counted
/// in yields, not read off a clock, so a replay waits the same number of turns.
const COMPANY_YIELDS: usize = 20_000_000;

/// One seeded burst through the public bounded entry point, as its trace.
///
/// The peak is asserted but not folded: how many threads the burst had free at
/// once is the host's scheduling, not the seed's fact. What the seed fixes —
/// and what the trace therefore holds — is every job's own value, in
/// submission order.
fn burst_trace(pool: &BlockingPool, seed: u64, jobs: usize) -> JourneyResult<u64> {
    let ceiling = pool.threads();
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::with_capacity(jobs);
    for (index, work) in burst(seed, jobs) {
        let running = Arc::clone(&running);
        let peak = Arc::clone(&peak);
        let holds_for_company = index == 0 && jobs >= 2;
        handles.push(pool.try_spawn_blocking(move || {
            let now = running.fetch_add(1, Ordering::SeqCst).saturating_add(1);
            peak.fetch_max(now, Ordering::SeqCst);
            if holds_for_company {
                wait_for_company(&running);
            }
            work_for(work);
            running.fetch_sub(1, Ordering::SeqCst);
            expected(seed, index)
        })?);
    }
    let mut trace = initial_trace();
    for (index, value) in block_on(join_all(handles)).into_iter().enumerate() {
        let value = value?;
        assert_eq!(
            value,
            expected(seed, index),
            "seed {seed:#x}: job {index} returned another job's value"
        );
        fold_usize(&mut trace, value);
    }
    let seen = peak.load(Ordering::SeqCst);
    assert!(
        seen <= ceiling,
        "seed {seed:#x}: {seen} jobs ran at once, over the ceiling of {ceiling}"
    );
    assert!(
        jobs < 2 || seen >= 2,
        "seed {seed:#x}: a burst of {jobs} jobs never ran two at once"
    );
    Ok(trace)
}

/// Steps 1 to 3: the ceiling, a burst checked against the seed's own trace,
/// and a second pool that keeps its own ceiling. Returns both pools.
fn build_and_burst(
    seed: u64,
    jobs: usize,
    ceiling: usize,
) -> JourneyResult<(BlockingPool, BlockingPool)> {
    // 1. The ceiling, fixed when the pool is built.
    let pool = BlockingPool::with_threads(ceiling)?;
    assert_eq!(
        pool.threads(),
        ceiling,
        "seed {seed:#x}: the pool keeps the ceiling it was built with"
    );
    assert_eq!(
        BlockingPool::with_threads(0).err(),
        Some(PoolConfigError::InvalidCeiling {
            requested: 0,
            minimum: 1
        }),
        "seed {seed:#x}: a ceiling below one can run nothing and must be refused"
    );

    // 2. A burst through the bounded entry point, against the seed's trace.
    assert_eq!(
        burst_trace(&pool, seed, jobs)?,
        reference_trace(seed, jobs),
        "seed {seed:#x}: the burst's trace must be the one the seed alone predicts"
    );

    // 3. A second pool is a second ceiling, and the first keeps its own.
    let other = ceiling.saturating_add(1);
    let sibling = BlockingPool::with_threads(other)?;
    assert_eq!(
        (pool.threads(), sibling.threads()),
        (ceiling, other),
        "seed {seed:#x}: two pools are two ceilings"
    );
    Ok((pool, sibling))
}

/// Step 4: shutdown with `gated` jobs held at a shut gate. The first deadline
/// is shorter than the jobs can take, so it must report what is left rather
/// than cancel it; the gate then opens and a later shutdown joins the rest.
fn shutdown_with_gated_jobs(pool: &BlockingPool, seed: u64, gated: usize) -> JourneyResult {
    let ceiling = pool.threads();
    let gate = Arc::new(Gate::new());
    let mut inflight = Vec::with_capacity(gated);
    for index in 0..gated {
        let gate = Arc::clone(&gate);
        inflight.push(pool.spawn_blocking(move || {
            gate.pass();
            index
        }));
    }
    let report = pool.shutdown(TOO_SHORT);
    let first_drained = matches!(report, PoolShutdown::Drained { .. });
    // The threads the first shutdown left accounted as live; nothing starts a
    // thread between the two shutdowns, so the second must join at least these.
    let left_running = match report {
        PoolShutdown::DeadlineExceeded { running, .. } => running,
        PoolShutdown::Drained { .. } | _ => 0,
    };
    if gated == 0 {
        // An idle pool has no work to wait for, but it does have the threads
        // the burst left parked: the shutdown wakes them to leave and joins
        // them, and `Drained` counts every thread it joined, idle ones
        // included. A host that deschedules a leaving thread past the deadline
        // reports it with nothing queued.
        assert!(
            matches!(report, PoolShutdown::Drained { threads } if threads <= ceiling)
                || matches!(
                    report,
                    PoolShutdown::DeadlineExceeded { joined, running, queued: 0 }
                        if running > 0 && joined.saturating_add(running) <= ceiling
                ),
            "seed {seed:#x}: an idle pool joins its parked threads and has no job to report, \
             got {report:?}"
        );
    } else {
        assert!(
            matches!(report, PoolShutdown::DeadlineExceeded { running, .. } if running > 0),
            "seed {seed:#x}: {gated} jobs held at a shut gate cannot finish inside \
             {TOO_SHORT:?}, so the deadline must report the threads still running, got {report:?}"
        );
    }
    // The gate opens: a later shutdown waits for and joins what the deadline
    // left, and no job is cancelled by either.
    gate.release();
    let report = pool.shutdown(GENEROUS);
    assert!(
        matches!(report, PoolShutdown::Drained { .. }),
        "seed {seed:#x}: with the gate open every job finishes and every thread is joined, \
         got {report:?}"
    );
    let threads = match report {
        PoolShutdown::Drained { threads } => threads,
        PoolShutdown::DeadlineExceeded { .. } | _ => 0,
    };
    assert!(
        threads <= ceiling,
        "seed {seed:#x}: {threads} threads were joined under a ceiling of {ceiling}"
    );
    if gated > 0 {
        assert!(
            threads > 0,
            "seed {seed:#x}: {gated} jobs in flight left no thread to join"
        );
    } else if first_drained {
        assert_eq!(
            threads, 0,
            "seed {seed:#x}: the first shutdown drained the idle pool, so nothing is left"
        );
    } else {
        assert!(
            threads >= left_running,
            "seed {seed:#x}: the deadline left {left_running} threads live and the \
             drain joined only {threads}"
        );
    }
    let finished = block_on(join_all(inflight))
        .into_iter()
        .collect::<Result<Vec<_>, JoinError>>()?;
    assert_eq!(
        finished,
        (0..gated).collect::<Vec<_>>(),
        "seed {seed:#x}: shutdown let the queued and running jobs finish"
    );
    Ok(())
}

/// Step 5: admission is closed, a second shutdown has nothing left to join,
/// and the sibling pool still runs work.
fn admission_is_closed(pool: &BlockingPool, sibling: &BlockingPool, seed: u64) -> JourneyResult {
    let ran = Arc::new(AtomicBool::new(false));
    let witness = Arc::clone(&ran);
    assert!(
        matches!(
            pool.try_spawn_blocking(move || witness.load(Ordering::SeqCst)),
            Err(SpawnError::Shutdown)
        ),
        "seed {seed:#x}: a drained pool refuses the bounded entry point, typed"
    );
    // A second Arc for the never-refusing arm: that job is refused, so it never
    // runs, and `ran` is what proves it.
    let refused = Arc::clone(&ran);
    let outcome = block_on(pool.spawn_blocking(move || refused.load(Ordering::SeqCst)));
    assert!(
        matches!(outcome, Err(JoinError::Refused(SpawnError::Shutdown))),
        "seed {seed:#x}: the never-refusing entry point resolves its awaiter to the refusal, \
         got {outcome:?}"
    );
    assert!(
        !ran.load(Ordering::SeqCst),
        "seed {seed:#x}: a job refused after shutdown never ran"
    );
    assert_eq!(
        pool.shutdown(GENEROUS),
        PoolShutdown::Drained { threads: 0 },
        "seed {seed:#x}: a pool whose threads were all joined has nothing left to join"
    );
    assert_eq!(
        block_on(sibling.spawn_blocking(move || expected(seed, 0)))?,
        expected(seed, 0),
        "seed {seed:#x}: one pool's shutdown never closes another"
    );
    assert!(
        matches!(sibling.shutdown(GENEROUS), PoolShutdown::Drained { .. }),
        "seed {seed:#x}: the sibling pool drains on its own shutdown"
    );
    Ok(())
}

#[test]
fn the_public_pool_journey_builds_drains_joins_and_then_refuses() -> JourneyResult {
    let [seed, ..] = SWEEP_SEEDS;
    let mut rng = Rng::new(seed);
    let ceiling = rng
        .below(MAX_CEILING.saturating_sub(MIN_CEILING).saturating_add(1))
        .saturating_add(MIN_CEILING);
    let jobs = rng.below(MAX_BURST).saturating_add(1);
    let gated = rng.below(MAX_GATED.saturating_add(1));

    // 1-3. The ceiling, a burst against the seed's trace, and a sibling pool.
    let (pool, sibling) = build_and_burst(seed, jobs, ceiling)?;

    // 4. Shutdown, with a burst of gated jobs still in flight.
    shutdown_with_gated_jobs(&pool, seed, gated)?;

    // 5. Admission is closed; the sibling still runs work.
    admission_is_closed(&pool, &sibling, seed)
}
