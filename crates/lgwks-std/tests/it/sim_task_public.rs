//! Seeded simulation of the blocking pool through its public API (#264).
//!
//! `src/sim_task_pool.rs` drives the pool's bookkeeping with numbered jobs and
//! every interleaving a seed can schedule. What it cannot see is the contract a
//! caller relies on through `BlockingPool::spawn_blocking` and
//! `BlockingPool::try_spawn_blocking`: real closures on real pool threads,
//! results carried back through `JoinHandle`, a panic reaching its own awaiter
//! as `JoinError::Panicked` (ADR 0120), and the thread ceiling holding under a
//! burst. Each test owns its pool (ADR 0119). One seed draws each burst here:
//! how many jobs, how long each one works, and which of them fail. Every result
//! is checked against a reference computed from the seed alone, and folded into
//! a trace that the same seed must replay.

use std::error::Error;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use lgwks_std::task::{BlockingPool, JoinError, PoolShutdown, block_on, join_all};

use crate::rng::Rng;
use crate::seeded_sweep::seeded_stream;
use crate::seeded_sweep::{SWEEP_SEEDS, fold_usize, initial_trace, next_index};

/// What a test returns: a refused pool or a failed job ends it with the cause.
type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The pool's documented default thread ceiling.
const THREAD_CEILING: usize = 512;

/// The most jobs one seeded burst submits.
const MAX_BURST: usize = 2_048;

/// The most yields one seeded job spends working.
const MAX_WORK: usize = 64;

/// How long a test's closing shutdown may wait for its pool to drain.
const DRAIN: Duration = Duration::from_secs(30);

/// The value job `index` of the burst seeded by `seed` must return: computed
/// from the seed and position alone, so a result that crossed to another job
/// or another burst cannot match.
///
/// The value is an index-width number end to end, because the job returns it and
/// the trace folds it: the seed becomes the base through the same word-fold the
/// stream uses, and the position is added to it, so two positions of one burst
/// can never share a value and no conversion between the 64-bit seed and the
/// index width can truncate one.
fn expected(seed: u64, index: usize) -> usize {
    let mut stream = seeded_stream(seed);
    next_index(&mut stream).wrapping_add(index)
}

/// A burst drawn from `seed`: each job's position and how long it works.
fn burst(seed: u64) -> Vec<(usize, usize)> {
    let mut rng = Rng::new(seed);
    let jobs = rng.below(MAX_BURST).saturating_add(1);
    (0..jobs)
        .map(|index| (index, rng.below(MAX_WORK)))
        .collect()
}

/// Spends `work` yields, so jobs overlap on the pool's threads.
fn work_for(work: usize) {
    for _ in 0..work {
        std::thread::yield_now();
    }
}

/// Shuts `pool` down and requires every thread it started to be joined.
fn drained(pool: &BlockingPool) -> TestResult {
    match pool.shutdown(DRAIN) {
        PoolShutdown::Drained { .. } => Ok(()),
        left => {
            lgwks_std::trace::debug!(?left, "drained: the pool did not drain");
            Err(format!("the pool did not drain: {left:?}").into())
        }
    }
}

/// Runs the burst seeded by `seed` on `pool` and returns the results in the
/// order `join_all` hands them back.
fn run_burst(pool: &BlockingPool, seed: u64) -> TestResult<Vec<usize>> {
    let handles: Vec<_> = burst(seed)
        .into_iter()
        .map(|(index, work)| {
            pool.spawn_blocking(move || {
                work_for(work);
                expected(seed, index)
            })
        })
        .collect();
    let values = block_on(join_all(handles))
        .into_iter()
        .collect::<Result<Vec<_>, JoinError>>()?;
    Ok(values)
}

/// One seed's burst, checked against the reference, as its trace hash.
fn pool_trace(seed: u64) -> TestResult<u64> {
    let pool = BlockingPool::new();
    let mut trace = initial_trace();
    for (index, value) in run_burst(&pool, seed)?.into_iter().enumerate() {
        assert_eq!(
            value,
            expected(seed, index),
            "seed {seed:#x}: job {index} returned another job's value"
        );
        fold_usize(&mut trace, value);
    }
    drained(&pool)?;
    Ok(trace)
}

/// The trace a correct burst under `seed` folds, computed from the seed alone
/// with no pool: the independent oracle a replay is checked against.
fn reference_trace(seed: u64) -> u64 {
    let mut trace = initial_trace();
    for (index, _work) in burst(seed) {
        fold_usize(&mut trace, expected(seed, index));
    }
    trace
}

#[test]
/// ADR 0120: a job that panics reaches its awaiter as `JoinError::Panicked`,
/// nothing unwinds on the awaiting thread, and the thread the panic ended
/// gives back its slot. At a ceiling of one a leaked slot would leave the next
/// job queued with no thread and the shutdown unable to drain, so the next
/// job's value and a `Drained` report are the proof. A second poll after
/// completion is `JoinError::Polled`, not an unwind. Source: tokio's
/// `JoinHandle` resolves to `Result<T, JoinError>` with `is_panic`.
fn a_panicked_job_is_a_value_and_frees_its_slot() -> TestResult {
    let pool = BlockingPool::with_threads(1)?;
    for round in 0..4u32 {
        let failed = block_on(pool.spawn_blocking(move || -> u32 {
            assert_eq!(round, u32::MAX, "deliberate");
            round
        }));
        assert!(
            matches!(failed, Err(JoinError::Panicked)),
            "round {round}: the panic is a value, got {failed:?}"
        );
    }
    assert_eq!(block_on(pool.spawn_blocking(|| 5u32))?, 5);

    let mut handle = pool.spawn_blocking(|| 6u32);
    let mut context = Context::from_waker(Waker::noop());
    let first = loop {
        match Pin::new(&mut handle).poll(&mut context) {
            Poll::Ready(value) => break value,
            Poll::Pending => std::thread::yield_now(),
        }
    };
    assert_eq!(first?, 6);
    assert!(
        matches!(
            Pin::new(&mut handle).poll(&mut context),
            Poll::Ready(Err(JoinError::Polled))
        ),
        "a poll after completion is a typed refusal, never an unwind"
    );
    drained(&pool)
}

#[test]
/// Every job of a seeded burst runs exactly once: none is lost in the queue and
/// none is handed to two threads.
fn every_job_of_a_seeded_burst_runs_exactly_once() -> TestResult {
    for seed in SWEEP_SEEDS {
        let pool = BlockingPool::new();
        let jobs = burst(seed);
        let runs: Arc<Vec<AtomicU32>> = Arc::new(jobs.iter().map(|_| AtomicU32::new(0)).collect());
        let handles: Vec<_> = jobs
            .into_iter()
            .map(|(index, work)| {
                let runs = Arc::clone(&runs);
                pool.spawn_blocking(move || {
                    work_for(work);
                    if let Some(count) = runs.get(index) {
                        count.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for joined in block_on(join_all(handles)) {
            joined?;
        }
        for (index, count) in runs.iter().enumerate() {
            assert_eq!(
                count.load(Ordering::SeqCst),
                1,
                "seed {seed:#x}: job {index} must run exactly once"
            );
        }
        drained(&pool)?;
    }
    Ok(())
}

#[test]
/// Results come back in submission order whatever order the jobs finish in,
/// and each is its own job's value.
fn results_return_in_submission_order() -> TestResult {
    for seed in SWEEP_SEEDS {
        pool_trace(seed)?;
    }
    Ok(())
}

#[test]
/// However large the burst, no more than the ceiling's threads run jobs at
/// once, and the burst does run concurrently rather than one job at a time.
fn a_burst_never_exceeds_the_thread_ceiling() -> TestResult {
    for seed in SWEEP_SEEDS {
        let pool = BlockingPool::new();
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = burst(seed)
            .into_iter()
            .map(|(_, work)| {
                let running = Arc::clone(&running);
                let peak = Arc::clone(&peak);
                pool.spawn_blocking(move || {
                    let now = running.fetch_add(1, Ordering::SeqCst).saturating_add(1);
                    peak.fetch_max(now, Ordering::SeqCst);
                    work_for(work.saturating_add(MAX_WORK));
                    running.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        let jobs = handles.len();
        for joined in block_on(join_all(handles)) {
            joined?;
        }
        let seen = peak.load(Ordering::SeqCst);
        assert!(
            seen <= THREAD_CEILING,
            "seed {seed:#x}: {seen} jobs ran at once, over the {THREAD_CEILING}-thread ceiling"
        );
        assert!(
            jobs < 2 || seen >= 2,
            "seed {seed:#x}: a burst of {jobs} jobs never ran two at once"
        );
        drained(&pool)?;
    }
    Ok(())
}

#[test]
/// A job that panics fails its own awaiter only: every sibling still returns
/// its own value, and the panic does not take a pool thread's later jobs down.
fn a_panicking_job_fails_only_its_own_awaiter() -> TestResult {
    for seed in SWEEP_SEEDS {
        let pool = BlockingPool::new();
        let mut rng = Rng::new(seed);
        let jobs = burst(seed);
        let failing: Vec<bool> = jobs.iter().map(|_| rng.below(8) == 0).collect();
        // Every job is submitted before any is awaited, so the failing ones
        // run beside their siblings rather than one at a time.
        let mut handles = Vec::with_capacity(jobs.len());
        for (index, work) in jobs {
            // `failing` was drawn with one entry per job, so this position is
            // one it holds; the index is bounded by the draw that filled it.
            let Some(&fails) = failing.get(index) else {
                continue;
            };
            handles.push(pool.spawn_blocking(move || {
                work_for(work);
                assert!(!fails, "seed {seed:#x}: job {index} fails on purpose");
                expected(seed, index)
            }));
        }
        for (index, handle) in handles.into_iter().enumerate() {
            let outcome = block_on(handle);
            let Some(&fails) = failing.get(index) else {
                continue;
            };
            match outcome {
                Ok(value) => {
                    assert!(!fails, "seed {seed:#x}: job {index} was meant to fail");
                    assert_eq!(
                        value,
                        expected(seed, index),
                        "seed {seed:#x}: job {index} returned another job's value"
                    );
                }
                Err(error) => {
                    assert!(
                        fails && matches!(error, JoinError::Panicked),
                        "seed {seed:#x}: job {index} failed as {error:?} although it should not"
                    );
                }
            }
        }
        drained(&pool)?;
    }
    Ok(())
}

#[test]
/// Below the queue bound the bounded entry point never refuses: a refusal is
/// reserved for a full queue, and a burst that fits must all run.
fn try_spawn_blocking_below_the_queue_bound_never_refuses() -> TestResult {
    for seed in SWEEP_SEEDS {
        let pool = BlockingPool::new();
        let mut handles = Vec::new();
        for (index, work) in burst(seed) {
            handles.push(pool.try_spawn_blocking(move || {
                work_for(work);
                expected(seed, index)
            })?);
        }
        for (index, value) in block_on(join_all(handles)).into_iter().enumerate() {
            assert_eq!(
                value?,
                expected(seed, index),
                "seed {seed:#x}: job {index} returned another job's value"
            );
        }
        drained(&pool)?;
    }
    Ok(())
}

#[test]
/// Two pools are two ceilings (ADR 0119): a pool of one thread runs its jobs
/// one at a time while a sibling pool keeps its own threads, and shutting one
/// down leaves the other admitting work.
fn two_pools_hold_their_own_ceilings_and_shutdowns() -> TestResult {
    let narrow = BlockingPool::with_threads(1)?;
    let wide = BlockingPool::new();
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..64usize)
        .map(|index| {
            let running = Arc::clone(&running);
            let peak = Arc::clone(&peak);
            narrow.spawn_blocking(move || {
                let now = running.fetch_add(1, Ordering::SeqCst).saturating_add(1);
                peak.fetch_max(now, Ordering::SeqCst);
                work_for(MAX_WORK);
                running.fetch_sub(1, Ordering::SeqCst);
                index
            })
        })
        .collect();
    for (index, value) in block_on(join_all(handles)).into_iter().enumerate() {
        assert_eq!(value?, index);
    }
    assert_eq!(
        peak.load(Ordering::SeqCst),
        1,
        "a pool of one thread never ran two jobs at once"
    );
    drained(&narrow)?;
    assert!(
        matches!(
            block_on(narrow.spawn_blocking(|| 1u32)),
            Err(JoinError::Refused(_))
        ),
        "a shut pool refuses its own work"
    );
    assert_eq!(
        block_on(wide.spawn_blocking(|| 2u32))?,
        2,
        "a sibling pool's shutdown does not close this one"
    );
    drained(&wide)
}

#[test]
/// The replay and divergence oracles: one seed, one trace, and two seeds,
/// two traces.
fn a_burst_replays_its_trace_and_distinct_seeds_diverge() -> TestResult {
    for seed in SWEEP_SEEDS {
        assert_eq!(
            pool_trace(seed)?,
            reference_trace(seed),
            "seed {seed:#x}: the pool's trace must be the one the seed alone predicts"
        );
    }
    let [first, second, ..] = SWEEP_SEEDS;
    assert_ne!(
        pool_trace(first)?,
        pool_trace(second)?,
        "seeds {first:#x} and {second:#x} must drive different bursts"
    );
    Ok(())
}
