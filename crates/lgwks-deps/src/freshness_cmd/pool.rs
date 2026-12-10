//! A fixed set of workers drawing items from one cursor, for work that blocks.
//!
//! The in-flight bound is the number of workers, and nothing else: a worker
//! takes the next item only when it has finished its last, so no more than
//! [`workers_for`] items are ever in progress. That makes the bound a property
//! of construction rather than of a counter someone must remember to decrement,
//! and it is the only thing a caller can raise or lower. The workers run on a
//! `lgwks_std::task::BlockingPool` the call owns (ADR 0119), and are awaited
//! together, so nothing outlives the call that started it.
//!
//! A job that panics costs its own item and no other: the item's slot is
//! marked before the job runs, so the panic ends that worker with the mark as
//! the item's outcome, and the items it never reached run in the next round.
//! No unwind is caught (ADR 0120).

use std::fmt;
use std::iter::Enumerate;
use std::sync::{Arc, Mutex, MutexGuard};
use std::vec::IntoIter;

use lgwks_std::task::{BlockingPool, block_on, join_all};

/// The shared cursor over the items, each with its position.
type Cursor<I> = Mutex<Enumerate<IntoIter<I>>>;

/// One outcome slot per item, filled in place by the worker that ran it.
type Slots<T> = Mutex<Vec<Option<Result<T, PoolError>>>>;

/// Why an item has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PoolError {
    /// The job panicked on this item.
    Panicked,
    /// No worker could be started, so the item was never attempted.
    Refused {
        /// The blocking pool's reason.
        reason: String,
    },
    /// A worker ended without reporting this item. It cannot happen while the
    /// workers are well behaved; it is a result so the totals still add up if
    /// one is not.
    Lost,
}

impl fmt::Display for PoolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Panicked => formatter.write_str("the lookup panicked"),
            Self::Refused { ref reason } => write!(formatter, "no worker could start: {reason}"),
            Self::Lost => formatter.write_str("the lookup was lost"),
        }
    }
}

impl std::error::Error for PoolError {}

/// What a run produced.
#[derive(Debug)]
pub(super) struct Done<T> {
    /// One outcome per item, in the order the items were given.
    pub(super) results: Vec<Result<T, PoolError>>,
    /// How many workers ran, which is the most items that were ever in progress
    /// at once.
    pub(super) workers: usize,
}

/// How many workers serve `items` items under a bound of `limit`.
///
/// Never more than the bound, and never more than there is work for: a worker
/// with no item would only hold a thread.
pub(super) fn workers_for(limit: usize, items: usize) -> usize {
    limit.min(items)
}

/// Runs `job` on every item with at most `limit` in progress at once.
///
/// Results come back in input order whatever order the items finished in. The
/// work runs in rounds: a round ends when its workers have drained the cursor,
/// or when every one of them has ended with the item it panicked on. Each such
/// end spends one item, so the rounds end.
pub(super) fn run<I, T, F>(items: Vec<I>, limit: usize, job: F) -> Done<T>
where
    I: Send + 'static,
    T: Send + 'static,
    F: Fn(I) -> T + Send + Sync + 'static,
{
    let total = items.len();
    let cursor: Arc<Cursor<I>> = Arc::new(Mutex::new(items.into_iter().enumerate()));
    let slots: Arc<Slots<T>> = Arc::new(Mutex::new((0..total).map(|_| None).collect()));
    let job = Arc::new(job);
    let pool = BlockingPool::new();
    let mut refusal = None;
    let mut most = 0;
    loop {
        let workers = workers_for(limit, left(&cursor));
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let worker_cursor = Arc::clone(&cursor);
            let worker_slots = Arc::clone(&slots);
            let worker_job = Arc::clone(&job);
            match pool.try_spawn_blocking(move || {
                work(&worker_cursor, &worker_slots, worker_job.as_ref())
            }) {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    refusal = Some(error.to_string());
                    break;
                }
            }
        }
        if handles.is_empty() {
            break;
        }
        most = most.max(handles.len());
        // A worker that panicked left its item marked; its join says only
        // that it ended (ADR 0120), which is traced and already accounted for.
        for ended in block_on(join_all(handles))
            .into_iter()
            .filter_map(Result::err)
        {
            lgwks_std::trace::debug!(%ended, "freshness pool: a worker ended with its item");
        }
    }

    // With no worker started, every item is still on the cursor: say so for
    // each, rather than leaving a hole.
    let reason = match refusal {
        Some(reason) => reason,
        None => "the pool started no worker".to_owned(),
    };
    let filled = std::mem::take(&mut *lock(&slots));
    let results = filled
        .into_iter()
        .map(|slot| match slot {
            Some(outcome) => outcome,
            None if most == 0 => Err(PoolError::Refused {
                reason: reason.clone(),
            }),
            None => Err(PoolError::Lost),
        })
        .collect();
    Done {
        results,
        workers: most,
    }
}

/// One worker: takes the next item, runs the job on it, and repeats until the
/// cursor is empty.
///
/// The item's slot is marked [`PoolError::Panicked`] before the job runs and
/// overwritten with the value after it, so a job that panics ends this
/// worker's thread with the mark in place, and that mark is the outcome.
fn work<I, T, F>(cursor: &Cursor<I>, slots: &Slots<T>, job: &F)
where
    F: Fn(I) -> T,
{
    while let Some((position, item)) = next(cursor) {
        record(slots, position, Err(PoolError::Panicked));
        let value = job(item);
        record(slots, position, Ok(value));
    }
}

/// The next item, taking the lock for that and nothing else: the guard is
/// gone when this returns, so no lock is held across the job.
fn next<I>(cursor: &Cursor<I>) -> Option<(usize, I)> {
    lock(cursor).next()
}

/// How many items are still on the cursor.
fn left<I>(cursor: &Cursor<I>) -> usize {
    lock(cursor).len()
}

/// Write `outcome` into the slot at `position`.
fn record<T>(slots: &Slots<T>, position: usize, outcome: Result<T, PoolError>) {
    if let Some(slot) = lock(slots).get_mut(position) {
        *slot = Some(outcome);
    }
}

/// The guard of `mutex`, taken for one move in or out and nothing else.
///
/// A poisoned lock still guards consistent data: no guard is held across a
/// job, so the only thing ever done under it is moving one value.
fn lock<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod sim_pool;
