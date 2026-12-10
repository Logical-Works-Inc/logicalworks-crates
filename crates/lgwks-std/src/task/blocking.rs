//! [`JoinHandle`], [`JoinError`], and the two ways to hand a
//! [`BlockingPool`] a job: [`BlockingPool::spawn_blocking`], which never
//! refuses, and [`BlockingPool::try_spawn_blocking`], which refuses with a
//! typed reason.
//!
//! Nothing unwinds across the pool (ADR 0120). A job that panics ends its own
//! pool thread; the [`Completion`] it held is dropped by that unwind and
//! records [`JoinError::Panicked`] for the awaiter, and the pool's departure
//! guard gives the thread's slot back.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

#[cfg(doc)]
use super::{BlockingPool, join_all};
use super::{MAX_QUEUED_BLOCKING_JOBS, Pool, SpawnError, Work, lock};

/// Why a [`JoinHandle`] resolved without its job's value.
///
/// Variants are stable and machine-readable, and `#[non_exhaustive]` keeps a
/// future reason an additive change. The panic payload is not carried: a
/// caller that needs to know why the job failed logs it from inside the job.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use lgwks_std::task::{BlockingPool, JoinError, SpawnError, block_on};
///
/// let pool = BlockingPool::new();
/// pool.shutdown(Duration::from_secs(5));
/// match block_on(pool.spawn_blocking(|| 1)) {
///     Err(JoinError::Refused(SpawnError::Shutdown)) => {}
///     other => panic!("a closed pool refuses the job, got {other:?}"),
/// }
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum JoinError {
    /// The job panicked. Its pool thread ended with it and the pool gave the
    /// thread's slot back.
    Panicked,
    /// The pool did not accept the job: no thread could be started for it, or
    /// the pool was shut down. The job never ran.
    Refused(SpawnError),
    /// The handle was polled again after it had already resolved.
    Polled,
    /// The pool dropped the job without running it: its last thread ended and
    /// no other could be started to run what was waiting.
    Abandoned,
}

impl fmt::Display for JoinError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Panicked => formatter.write_str("the blocking job panicked"),
            Self::Refused(ref cause) => write!(formatter, "the blocking job was refused: {cause}"),
            Self::Polled => {
                formatter.write_str("the blocking job's handle was polled after it resolved")
            }
            Self::Abandoned => formatter.write_str(
                "the blocking job was dropped unrun: the pool had no thread left to run it",
            ),
        }
    }
}

impl std::error::Error for JoinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Refused(ref cause) => Some(cause),
            Self::Panicked | Self::Polled | Self::Abandoned => None,
        }
    }
}

/// One blocking job's completion state.
enum Job<T> {
    /// The pool thread is still running the closure, or it waits its turn.
    Running,
    /// The closure returned.
    Done(T),
    /// The job failed, was refused, or was dropped unrun.
    Failed(JoinError),
    /// A completed poll already took the outcome.
    Taken,
}

/// Completion state shared between a pool worker and its [`JoinHandle`],
/// behind one mutex.
///
/// The worker writes `job`; the awaiting task reads it and writes `waker`. They
/// are one struct under one lock so that a completion cannot land between the
/// poll's read of `job` and its registration of `waker`, the interleaving that
/// would lose a wakeup and hang the awaiter.
struct Shared<T> {
    /// The job's lifecycle state. `Running` until the worker records an
    /// outcome, `Taken` once the handle has moved the outcome out.
    job: Job<T>,
    /// The waker of the task awaiting this handle, replaced only when it would
    /// not already wake that task (`will_wake`). `None` until the first pending
    /// poll, and cleared by the worker after it wakes the task, so a later poll
    /// cannot wake a task that has already been resumed.
    waker: Option<Waker>,
}

/// A future for the outcome of one blocking job: its value, or the
/// [`JoinError`] that says why there is none.
///
/// Awaiting parks the current task until the job finishes; the worker wakes
/// the task's waker exactly once, whether the job returned, panicked, was
/// refused, or was dropped unrun. Nothing unwinds on the awaiting thread
/// (ADR 0120): a panicked job is [`JoinError::Panicked`], and a poll after the
/// outcome was taken is [`JoinError::Polled`] rather than the panic the
/// `Future` contract would permit.
pub struct JoinHandle<T> {
    /// The state this handle and its worker share. The `Arc` is held by both
    /// sides while the job runs and by neither once both are gone, so the
    /// job's result and its worker are released when the handle is dropped.
    shared: Arc<Mutex<Shared<T>>>,
}

impl<T> JoinHandle<T> {
    /// Whether the job has finished and left its value for the first poll.
    ///
    /// Test-only: it lets a test reach the "ready before the first poll" state
    /// by observing it rather than by waiting a guessed amount of wall time.
    #[cfg(test)]
    pub(super) fn is_done(&self) -> bool {
        matches!(lock(&self.shared).job, Job::Done(_))
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = lock(&self.shared);
        match std::mem::replace(&mut state.job, Job::Taken) {
            Job::Done(value) => Poll::Ready(Ok(value)),
            Job::Failed(error) => Poll::Ready(Err(error)),
            Job::Taken => Poll::Ready(Err(JoinError::Polled)),
            Job::Running => {
                state.job = Job::Running;
                // `as_ref` rather than `&state.waker`: it yields an
                // `Option<&Waker>` the arm patterns match exactly, and it ends
                // its borrow of `state` before the assignment below.
                let replace = match state.waker.as_ref() {
                    Some(existing) => !existing.will_wake(cx.waker()),
                    None => true,
                };
                if replace {
                    state.waker = Some(cx.waker().clone());
                }
                Poll::Pending
            }
        }
    }
}

impl<T> fmt::Debug for JoinHandle<T> {
    /// Reports whether the job is still running, never the value.
    ///
    /// `T` carries no `Debug` bound here on purpose: the handle is awaited for
    /// its value, and a caller that only wants to log which job is outstanding
    /// should not have to make the payload printable to do it. The job state is
    /// the one fact the handle holds, so it is the whole of what is printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.shared);
        let state = match state.job {
            Job::Running => "running",
            Job::Done(_) => "done",
            Job::Failed(_) => "failed",
            Job::Taken => "taken",
        };
        f.debug_struct("JoinHandle").field("state", &state).finish()
    }
}

/// The worker's side of one job: it records the outcome on the handle and
/// wakes the awaiter exactly once.
///
/// It lives inside the job's closure, so it is dropped in every way the job
/// can end: after the value is recorded (a no-op), by the unwind of a job that
/// panicked ([`JoinError::Panicked`]), or with a closure the pool dropped
/// without running ([`JoinError::Abandoned`]). That is how a failure reaches
/// the awaiter with no `catch_unwind`.
struct Completion<T> {
    /// The state the handle polls.
    shared: Arc<Mutex<Shared<T>>>,
    /// Set as the job starts: a drop after it with no outcome recorded is the
    /// job's own unwind, and one before it is a job the pool never ran.
    started: bool,
}

impl<T> Completion<T> {
    /// Records `outcome` unless one is already recorded, and wakes the
    /// awaiter outside the lock.
    fn finish(&self, outcome: Job<T>) {
        let mut state = lock(&self.shared);
        if !matches!(state.job, Job::Running) {
            return;
        }
        state.job = outcome;
        let waker = state.waker.take();
        drop(state);
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Drop for Completion<T> {
    fn drop(&mut self) {
        let failure = if self.started {
            JoinError::Panicked
        } else {
            JoinError::Abandoned
        };
        self.finish(Job::Failed(failure));
    }
}

/// Run `job` on `pool`, whatever the pool answers: a refusal reaches the
/// awaiter as [`JoinError::Refused`].
pub(super) fn spawn_blocking_on<F, T>(pool: &Arc<Pool>, job: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (handle, work) = prepare(job);
    if let Err(error) = pool.submit(work, None) {
        #[cfg(feature = "trace")]
        crate::trace::debug!(%error, "spawn_blocking: the refusal is the awaiter's outcome");
        lock(&handle.shared).job = Job::Failed(JoinError::Refused(error));
    }
    handle
}

/// Run `job` on `pool` with a bounded queue, or refuse it with a typed reason.
pub(super) fn try_spawn_blocking_on<F, T>(
    pool: &Arc<Pool>,
    job: F,
) -> Result<JoinHandle<T>, SpawnError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (handle, work) = prepare(job);
    pool.submit(work, Some(MAX_QUEUED_BLOCKING_JOBS))?;
    Ok(handle)
}

/// The handle a caller awaits and the type-erased work that fills it.
pub(super) fn prepare<F, T>(job: F) -> (JoinHandle<T>, Work)
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let shared = Arc::new(Mutex::new(Shared {
        job: Job::Running,
        waker: None,
    }));
    let completion = Completion {
        shared: Arc::clone(&shared),
        started: false,
    };
    let work: Work = Box::new(move || {
        let mut completion = completion;
        completion.started = true;
        let value = job();
        completion.finish(Job::Done(value));
    });
    (JoinHandle { shared }, work)
}
