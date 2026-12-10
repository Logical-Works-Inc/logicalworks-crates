//! `task` owns synchronous future execution and zero-dependency concurrency
//! for CLI tools, DAG interpreters, polling loops, and test runners, enforcing
//! INV-TASK-ZERO-RUNTIME: futures are driven to completion on the current
//! thread using `std::task::Wake` and a condition variable, with zero background
//! reactors and zero external dependencies. Blocking work runs on a
//! [`BlockingPool`](crate::task::BlockingPool) the caller owns (ADR 0119), like a tokio
//! `Runtime`: each pool is bounded (512 threads, or the ceiling
//! [`with_threads`](crate::task::BlockingPool::with_threads) fixes), starts its threads on
//! first use, and lets them exit after ten idle seconds, so a pool with no blocking work
//! holds no thread. Two pools are two ceilings: one tenant's burst never queues behind
//! another's. [`shutdown`](crate::task::BlockingPool::shutdown) closes admission, lets
//! the admitted jobs finish, and joins every pool thread within a
//! caller-given deadline.
//!
//! Three primitives compose:
//!
//! - [`block_on`] drives one future to completion on the calling thread.
//! - [`join_all`] drives many futures concurrently on the calling thread and
//!   returns their outputs in input order.
//! - [`spawn_blocking`](crate::task::BlockingPool::spawn_blocking) runs one blocking closure
//!   on the pool and returns a future for its outcome, so a blocking syscall (file read,
//!   HTTP) does not stall the sibling futures driven by [`join_all`] or [`block_on`].
//!   [`try_spawn_blocking`](crate::task::BlockingPool::try_spawn_blocking) is the same with
//!   a bounded queue and a typed [`SpawnError`](crate::task::SpawnError) instead of an
//!   unbounded wait. A job's failure is a value, [`JoinError`](crate::task::JoinError), and
//!   nothing unwinds across the pool (ADR 0120).
//!
//! Together these replace `tokio`, `futures`, `pollster`, and `async-trait`
//! for applications that only need to await futures, await a bounded set of
//! them together, and keep blocking work off the driving thread.
//!
//! [`block_on`]: crate::task::block_on
//! [`join_all`]: crate::task::join_all

use std::fmt;
use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// [`JoinHandle`] and the two ways to hand the pool a job.
mod blocking;
/// [`block_on`] and [`join_all`]: driving futures on the calling thread.
mod executor;

#[cfg(test)]
use blocking::prepare;
pub use blocking::{JoinError, JoinHandle};
use blocking::{spawn_blocking_on, try_spawn_blocking_on};
pub use executor::{block_on, join_all, join_all_boxed};

mod owner;
/// The lock helpers every pool path shares.
mod sync;
use sync::{lock, wait, wait_timeout};

// ── the blocking pool ──────────────────────────────────────────────────────

/// Most threads one [`BlockingPool::new`] pool runs jobs on at once;
/// [`BlockingPool::with_threads`] fixes another ceiling.
///
/// Tokio's blocking pool uses the same default ceiling. It bounds what a burst
/// of blocking work can take from the OS: without it, ten thousand concurrent
/// calls were ten thousand threads, each reserving its own stack.
const MAX_BLOCKING_THREADS: usize = 512;

/// The smallest ceiling [`BlockingPool::with_threads`] accepts.
///
/// A pool without a thread can run nothing: every job would wait forever.
const MIN_BLOCKING_THREADS: usize = 1;

/// Most jobs [`BlockingPool::try_spawn_blocking`] lets wait for a thread
/// before it refuses.
const MAX_QUEUED_BLOCKING_JOBS: usize = 16_384;

/// How long a pool thread with no work waits for some before it exits.
const BLOCKING_KEEP_ALIVE: Duration = Duration::from_secs(10);

/// Why a [`BlockingPool`] did not accept a job. The job did not run.
#[derive(Debug)]
#[non_exhaustive]
pub enum SpawnError {
    /// Every pool thread is busy and the wait queue is full.
    AtCapacity {
        /// The thread ceiling (512).
        threads: usize,
        /// The queue bound that was reached (16,384).
        queued: usize,
    },
    /// The OS refused to start a thread, and no pool thread was alive to run
    /// the job later.
    Os(io::Error),
    /// The pool no longer admits work: [`BlockingPool::shutdown`] has been
    /// called. The job did not run.
    Shutdown,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::AtCapacity { threads, queued } => write!(
                formatter,
                "the blocking pool is at capacity: {threads} threads busy and {queued} jobs waiting"
            ),
            Self::Os(ref error) => write!(formatter, "could not start a blocking thread: {error}"),
            Self::Shutdown => {
                write!(
                    formatter,
                    "the blocking pool is shut down and admits no jobs"
                )
            }
        }
    }
}

impl std::error::Error for SpawnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Os(ref error) => Some(error),
            Self::AtCapacity { .. } | Self::Shutdown => None,
        }
    }
}

/// Why [`BlockingPool::with_threads`] did not build a pool.
///
/// The ceiling is fixed when the pool is built, so the only refusal is a
/// ceiling that could never run a job.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoolConfigError {
    /// A ceiling below one can never run a job.
    InvalidCeiling {
        /// The ceiling asked for.
        requested: usize,
        /// The smallest ceiling accepted.
        minimum: usize,
    },
}

impl fmt::Display for PoolConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidCeiling { requested, minimum } => write!(
                formatter,
                "a blocking pool of {requested} threads can run nothing; \
                 the smallest ceiling is {minimum}"
            ),
        }
    }
}

impl std::error::Error for PoolConfigError {}

/// What [`BlockingPool::shutdown`] found when its wait ended.
///
/// The wait is bounded by the deadline the caller passes. When every pool
/// thread finished inside it, each one was joined and none outlives the call
/// ([`PoolShutdown::Drained`]). When the deadline expired first, the threads
/// still working are reported by count ([`PoolShutdown::DeadlineExceeded`]);
/// they keep draining on their own — shutdown closes admission, it never
/// cancels work in flight — and their join handles stay registered, so a
/// later `shutdown` can wait for and join what is left of them.
#[must_use = "the report is the only record of threads still running"]
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoolShutdown {
    /// Every pool thread finished and was joined within the deadline.
    Drained {
        /// Threads joined, including any that had already exited on their
        /// idle keep-alive.
        threads: usize,
    },
    /// The deadline expired with work still in the pool.
    DeadlineExceeded {
        /// Threads that had finished and were joined by the deadline.
        joined: usize,
        /// Threads still executing jobs at the deadline.
        running: usize,
        /// Admitted jobs still waiting for a thread at the deadline.
        queued: usize,
    },
}

/// A bounded pool of threads for blocking work, owned by its caller
/// (ADR 0119).
///
/// Built like a tokio `Runtime` and handed to the code that blocks: a host
/// running many tenants builds one per tenant, so one tenant's burst never
/// queues behind another's and one tenant's shutdown never closes another's
/// pool. A clone is the same pool. Threads start on first use and leave after
/// ten idle seconds, so a pool with no work holds no thread.
///
/// # Examples
///
/// ```
/// use lgwks_std::task::{BlockingPool, JoinError, block_on, join_all};
///
/// let pool = BlockingPool::with_threads(4)?;
/// let sums = block_on(join_all((1..=3u64).map(|n| pool.spawn_blocking(move || n * n))));
/// let sums: Result<Vec<u64>, JoinError> = sums.into_iter().collect();
/// assert_eq!(sums?, [1, 4, 9]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct BlockingPool {
    /// The pool, shared by every clone and closed when the last one drops.
    pool: Arc<owner::Owner>,
}

impl BlockingPool {
    /// A pool of at most 512 threads, the ceiling tokio's blocking pool also
    /// uses: it bounds what a burst of blocking work can take from the OS,
    /// where ten thousand concurrent calls would otherwise be ten thousand
    /// threads, each reserving its own stack.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::task::BlockingPool;
    ///
    /// let pool = BlockingPool::new();
    /// assert_eq!(pool.threads(), 512);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            pool: owner::Owner::handle(Pool::new(MAX_BLOCKING_THREADS, start_os_thread)),
        }
    }

    /// A pool of at most `threads` threads.
    ///
    /// # Errors
    ///
    /// [`PoolConfigError::InvalidCeiling`] when `threads` is below one: such a
    /// pool could never run a job.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::task::{BlockingPool, PoolConfigError};
    ///
    /// assert_eq!(BlockingPool::with_threads(8)?.threads(), 8);
    /// assert!(matches!(BlockingPool::with_threads(0), Err(PoolConfigError::InvalidCeiling { .. })));
    /// # Ok::<(), PoolConfigError>(())
    /// ```
    pub fn with_threads(threads: usize) -> Result<Self, PoolConfigError> {
        if threads < MIN_BLOCKING_THREADS {
            #[cfg(feature = "trace")]
            crate::trace::debug!(
                requested = threads,
                minimum = MIN_BLOCKING_THREADS,
                "BlockingPool::with_threads: a ceiling below one can run nothing"
            );
            return Err(PoolConfigError::InvalidCeiling {
                requested: threads,
                minimum: MIN_BLOCKING_THREADS,
            });
        }
        Ok(Self {
            pool: owner::Owner::handle(Pool::new(threads, start_os_thread)),
        })
    }

    /// The most threads this pool runs jobs on at once.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::task::BlockingPool;
    ///
    /// let pool = BlockingPool::with_threads(2)?;
    /// assert_eq!(pool.clone().threads(), 2, "a clone is the same pool");
    /// # Ok::<(), lgwks_std::task::PoolConfigError>(())
    /// ```
    #[must_use]
    pub fn threads(&self) -> usize {
        self.pool.ceiling
    }

    /// Run `job` on this pool and return a future for its outcome.
    ///
    /// The job is handed to a pool thread at once; the returned future is what
    /// carries the outcome back to the driving task. Awaiting it inside
    /// [`join_all`] therefore overlaps the blocking job with its siblings
    /// instead of serializing them.
    ///
    /// Bound: at most [`BlockingPool::threads`] threads run jobs at once. A
    /// job submitted while all of them are busy waits in a queue and runs when
    /// one frees up, in submission order. Jobs that wait on *each other* must
    /// therefore number fewer than the ceiling, or the waiters hold every
    /// thread the awaited job needs. This entry point never refuses and its
    /// queue is not bounded; [`BlockingPool::try_spawn_blocking`] is the
    /// bounded form, for callers not already bounding their own fan-out.
    ///
    /// The outcome is [`JoinError::Panicked`] when the job panicked, and
    /// [`JoinError::Refused`] when the OS refused to start the first thread or
    /// the pool was already shut down; the closure then never runs. Success,
    /// panic and refusal each wake the awaiting task exactly once.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::task::{BlockingPool, block_on};
    ///
    /// let pool = BlockingPool::new();
    /// assert_eq!(block_on(pool.spawn_blocking(|| "read from disk".len()))?, 14);
    /// # Ok::<(), lgwks_std::task::JoinError>(())
    /// ```
    pub fn spawn_blocking<F, T>(&self, job: F) -> JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        // Nothing is written to stderr here, opt-in or otherwise. A trace line
        // per job would flood callers that treat stderr as a machine-readable
        // channel; a caller that wants to trace the spawn holds the call site.
        spawn_blocking_on(&self.pool, job)
    }

    /// Run `job` on this pool, or refuse it with a typed reason.
    ///
    /// The same threads and ceiling as [`BlockingPool::spawn_blocking`], with a
    /// bounded queue: when 16,384 jobs are already waiting, the job is refused
    /// and never runs. A refused job is dropped without running.
    ///
    /// # Errors
    ///
    /// [`SpawnError::AtCapacity`] when the queue is full, [`SpawnError::Os`]
    /// when no thread could be started to run the job, and
    /// [`SpawnError::Shutdown`] once [`BlockingPool::shutdown`] has been
    /// called.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::task::{BlockingPool, SpawnError, block_on};
    ///
    /// let pool = BlockingPool::new();
    /// let handle = pool.try_spawn_blocking(|| 2 + 2)?;
    /// assert_eq!(block_on(handle)?, 4);
    /// pool.shutdown(std::time::Duration::from_secs(5));
    /// assert!(matches!(pool.try_spawn_blocking(|| 0), Err(SpawnError::Shutdown)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn try_spawn_blocking<F, T>(&self, job: F) -> Result<JoinHandle<T>, SpawnError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        try_spawn_blocking_on(&self.pool, job)
    }

    /// Close this pool's admission, let its admitted jobs finish, and join
    /// every pool thread — or report, inside `within`, the threads still
    /// running.
    ///
    /// Queued and running jobs are never cancelled: the threads drain the
    /// queue and exit instead of parking, so the pool empties by finishing its
    /// work. A thread that has already exited on its idle keep-alive is still
    /// joined. When the deadline expires first the report is
    /// [`PoolShutdown::DeadlineExceeded`], naming what is left; those threads
    /// finish and leave on their own, and a second call waits for and joins
    /// them. From the first call on, every job is refused as
    /// [`SpawnError::Shutdown`] and its closure never runs. Other pools are
    /// untouched.
    ///
    /// # Examples
    ///
    /// ```
    /// let report = lgwks_std::task::BlockingPool::new().shutdown(std::time::Duration::from_secs(5));
    /// assert!(matches!(report, lgwks_std::task::PoolShutdown::Drained { .. }));
    /// ```
    pub fn shutdown(&self, within: Duration) -> PoolShutdown {
        self.pool.shutdown(within)
    }
}

impl Default for BlockingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for BlockingPool {
    /// The ceiling and the live counts, never the queued jobs themselves.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.pool.state);
        formatter
            .debug_struct("BlockingPool")
            .field("threads", &self.pool.ceiling)
            .field("live", &state.live)
            .field("queued", &state.queue.len())
            .field("draining", &state.draining)
            .finish()
    }
}

/// One job, with its result already wired to its handle.
type Work = Box<dyn FnOnce() + Send>;

/// A pool thread's own OS handle, as distinct from the awaitable
/// [`JoinHandle`] a caller holds: one is joined by a shutdown, the other is
/// awaited by the task the job's result belongs to.
type ThreadHandle = thread::JoinHandle<()>;

/// One [`BlockingPool`]'s queue, accounting and threads.
struct Pool {
    /// Queue and thread accounting, under one lock.
    state: Mutex<PoolState>,
    /// Signalled once per job handed to an idle thread, and by every thread
    /// that leaves the pool.
    work_ready: Condvar,
    /// The most threads alive at once.
    ceiling: usize,
    /// How long a thread with no work waits before it leaves. A
    /// [`BlockingPool`] always uses [`BLOCKING_KEEP_ALIVE`]; the seeded
    /// lifetime family builds pools with a short one, so many burst/idle
    /// cycles cost milliseconds rather than the ten seconds each would take.
    keep_alive: Duration,
    /// Starts one thread running [`Pool::run`]. A [`BlockingPool`] starts an
    /// OS thread and hands back its join handle; a test pool can refuse, which
    /// is how a refusal is exercised without exhausting the machine's threads.
    /// A closure, not a `fn` pointer, so a fixture's starter carries its own
    /// state in the pool it serves instead of in a process-wide static.
    start: Starter,
}

/// What starts one pool thread: see [`Pool::start`].
type Starter = Box<dyn Fn(Arc<Pool>, Handoff) -> io::Result<ThreadHandle> + Send + Sync>;

/// What the pool's lock guards, and every transition on it.
mod state;
use state::{Admitted, PoolState, Refused, Woken};

/// The body every pool thread runs: its handed-off first job, then the pool
/// loop until the thread is told to leave.
///
/// Shared so a starter that adds an epilogue — the seeded lifetime family's,
/// which holds a thread in the window between leaving the accounting and
/// being marked finished — composes this instead of repeating the sequence and
/// drifting from it.
///
/// A job that panics unwinds out of this function and ends the thread
/// (ADR 0120). The [`Departure`] guard is dropped by that unwind and gives the
/// thread's slot back; on a normal return `Pool::run` has already left the
/// accounting, so the guard is disarmed first.
fn serve_pool(pool: &Arc<Pool>, first: Handoff) {
    let mut departure = Departure { pool, armed: true };
    let work = lock(&first).take();
    drop(first);
    if let Some(work) = work {
        work();
    }
    pool.run();
    departure.armed = false;
}

/// Gives a pool thread's slot back when a job's panic unwinds the thread.
struct Departure<'pool> {
    /// The pool the thread served.
    pool: &'pool Arc<Pool>,
    /// Cleared once `Pool::run` returns, having left the accounting itself.
    armed: bool,
}

impl Drop for Departure<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.pool.depart_unwinding();
        }
    }
}

/// Start one named OS thread serving `pool`, and hand back its join handle.
///
/// The thread owns its reference to the pool and runs the job in `first`
/// before it ever takes the lock. The handle is registered in the pool's state
/// under the same lock that counted the start, so a shutdown can never observe
/// a thread it cannot join.
fn start_os_thread(pool: Arc<Pool>, first: Handoff) -> io::Result<ThreadHandle> {
    thread::Builder::new()
        .name("lgwks-blocking".into())
        .spawn(move || serve_pool(&pool, first))
}

/// A new thread's first job. Shared rather than moved into the thread's
/// closure because a thread that fails to start drops its closure, and the
/// job must come back to be queued or refused rather than vanish with it.
type Handoff = Arc<Mutex<Option<Work>>>;

/// Join one pool thread, reporting a panic rather than resuming it.
///
/// A job that panics ends its thread (ADR 0120), and its awaiter already holds
/// [`JoinError::Panicked`], so the unwind is reported here as a trace event
/// and nothing more; the thread still counts as finished, because `join`
/// returning is the fact a shutdown waits on.
fn join_pool_thread(handle: ThreadHandle) {
    if let Err(_payload) = handle.join() {
        #[cfg(feature = "trace")]
        crate::trace::debug!("join: a pool thread ended on a job's panic");
    }
}

impl Pool {
    /// An empty pool of at most `ceiling` threads, started by `start`. Its
    /// threads leave after [`BLOCKING_KEEP_ALIVE`].
    fn new(
        ceiling: usize,
        start: impl Fn(Arc<Self>, Handoff) -> io::Result<ThreadHandle> + Send + Sync + 'static,
    ) -> Self {
        Self::tuned(ceiling, start, BLOCKING_KEEP_ALIVE)
    }

    /// [`Pool::new`] with the keep-alive the caller asks for. Private because
    /// the production pool's keep-alive is [`BLOCKING_KEEP_ALIVE`] and a
    /// ceiling is the only thing a caller may choose; the seeded lifetime
    /// family uses this to reach the idle-exit path in milliseconds.
    fn tuned(
        ceiling: usize,
        start: impl Fn(Arc<Self>, Handoff) -> io::Result<ThreadHandle> + Send + Sync + 'static,
        keep_alive: Duration,
    ) -> Self {
        Self {
            state: Mutex::new(PoolState::new()),
            work_ready: Condvar::new(),
            ceiling,
            keep_alive,
            start: Box::new(start),
        }
    }

    /// A pool thread is unwinding out of a job that panicked (ADR 0120): it leaves the
    /// accounting and wakes a waiting shutdown. When jobs wait and no thread is idle, a
    /// replacement starts with the first, so a panic never strands the queue behind busy
    /// threads; when none can start and none is left, each waiting job is dropped unrun
    /// and its handle resolves to [`JoinError::Abandoned`] instead of hanging.
    fn depart_unwinding(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        state.live = state.live.saturating_sub(1);
        self.work_ready.notify_all();
        // A thread parks only on an empty queue and every later job claims a
        // parked one, so with one idle each waiting job already has its wakeup;
        // with none, a busy thread may never finish, so a replacement starts.
        let Some(work) = (state.idle == 0).then(|| state.take()).flatten() else {
            return;
        };
        if let Err((unrun, error)) = self.start_with(&mut state, work) {
            // The OS refused a thread: a live one reaches the job in turn.
            if state.live > 0 {
                unrun
                    .into_iter()
                    .for_each(|work| state.queue.push_front(work));
                return;
            }
            let stranded = std::mem::take(&mut state.queue);
            #[cfg(feature = "trace")]
            crate::trace::debug!(
                %error,
                abandoned = stranded.len().saturating_add(1),
                "depart: no thread could replace a panicked one; its waiting jobs are dropped unrun"
            );
            // Unlocked first: each dropped job resolves its handle and wakes its awaiter.
            drop(state);
            drop(unrun);
            drop(stranded);
            drop(error);
        }
    }

    /// Queue `work` and make sure a thread will run it.
    ///
    /// An idle thread is woken if there is one; otherwise a thread is started
    /// while the pool is under its ceiling; otherwise the job waits for the
    /// next thread to finish. `queue_limit` bounds the wait queue.
    fn submit(self: &Arc<Self>, work: Work, queue_limit: Option<usize>) -> Result<(), SpawnError> {
        let mut state = lock(&self.state);
        let admitted = match state.admit(work, queue_limit, self.ceiling) {
            Ok(admitted) => admitted,
            Err(Refused::AtCapacity(_refused)) => {
                // `admit` refuses at capacity only for a named queue limit, so
                // that limit is the bound this refusal reports. If a caller ever
                // reaches here without one, the observed queue depth is the
                // nearest queue fact the refusal can still name.
                let queued = match queue_limit {
                    Some(limit) => limit,
                    None => state.queue.len(),
                };
                let refusal = Err(SpawnError::AtCapacity {
                    threads: self.ceiling,
                    queued,
                });
                #[cfg(feature = "trace")]
                crate::trace::debug!(error = ?refusal.as_ref().err(), "submit: the blocking pool refused a job");
                return refusal;
            }
            Err(Refused::Draining(_refused)) => {
                let refusal = Err(SpawnError::Shutdown);
                #[cfg(feature = "trace")]
                crate::trace::debug!(error = ?refusal.as_ref().err(), "submit: the blocking pool is shut down");
                return refusal;
            }
        };
        match admitted {
            Admitted::Woke => {
                self.work_ready.notify_one();
                Ok(())
            }
            Admitted::Queued => Ok(()),
            Admitted::Start(work) => match self.start_with(&mut state, work) {
                Ok(()) => Ok(()),
                // A starter reports failure only when its thread never ran,
                // so the job is still in the slot; an empty slot means the
                // thread took it after all.
                Err((None, _taken)) => Ok(()),
                Err((Some(work), error)) => match state.start_failed(work) {
                    // A live thread will reach the job when it finishes its
                    // own.
                    None => Ok(()),
                    Some(_unrun) => {
                        let refusal = Err(SpawnError::Os(error));
                        #[cfg(feature = "trace")]
                        crate::trace::debug!(error = ?refusal.as_ref().err(), "submit: no blocking thread could be started");
                        refusal
                    }
                },
            },
        }
    }

    /// Start one thread with `work` as its first job, counted and registered
    /// under the lock the caller holds. On failure the OS's error comes back
    /// with the job, or `None` when the thread took the job before failing.
    fn start_with(
        self: &Arc<Self>,
        state: &mut PoolState,
        work: Work,
    ) -> Result<(), (Option<Work>, io::Error)> {
        let first = Arc::new(Mutex::new(Some(work)));
        match (self.start)(Arc::clone(self), Arc::clone(&first)) {
            Ok(handle) => {
                // The reap comes before the count, not after it: the exited
                // threads of earlier bursts are released here, while the new
                // one is still unheld, which is what keeps the list within
                // the ceiling.
                state.reap_finished_threads();
                state.started();
                state.handles.push(handle);
                Ok(())
            }
            Err(error) => {
                #[cfg(feature = "trace")]
                crate::trace::debug!(%error, "start: the OS refused a pool thread");
                Err((lock(&first).take(), error))
            }
        }
    }

    /// One pool thread: run queued jobs, wait for more, exit when idle for
    /// [`BLOCKING_KEEP_ALIVE`] — or at once once the pool drains.
    fn run(&self) {
        let mut state = lock(&self.state);
        loop {
            if let Some(work) = state.take() {
                drop(state);
                // A job that panics unwinds out of here and ends this thread;
                // `serve_pool`'s departure guard gives the slot back.
                work();
                state = lock(&self.state);
                continue;
            }
            if state.park_or_retire() {
                // A thread leaving can be the last one a shutdown waits for,
                // and this exit can race one: say so under its lock.
                self.work_ready.notify_all();
                return;
            }
            loop {
                let (guard, waited) = wait_timeout(&self.work_ready, state, self.keep_alive);
                state = guard;
                match state.woken(waited.timed_out()) {
                    Woken::Resume => break,
                    Woken::Exit => {
                        self.work_ready.notify_all();
                        return;
                    }
                    // Spurious, or the broadcast a draining pool makes when
                    // admission closes: the drain rules decide whether this
                    // thread works or leaves.
                    Woken::Wait => match state.drain_wake() {
                        Woken::Resume => break,
                        Woken::Exit => {
                            self.work_ready.notify_all();
                            return;
                        }
                        Woken::Wait => {}
                    },
                }
            }
        }
    }

    /// Close admission, wait for the drain, and join what the deadline let
    /// finish.
    ///
    /// Admission closes first, under the pool's lock, so a submit that races
    /// the shutdown is either admitted before the flag or refused as
    /// [`SpawnError::Shutdown`]; there is no third outcome. The wait that
    /// follows is bounded by `within`: the last thread to leave wakes this
    /// waiter, and a deadline that expires first reports, by count, the
    /// threads still running and the jobs still waiting for one. Handles of
    /// threads that had not finished stay registered, so a later shutdown
    /// joins them; a thread never outlives a `Drained` report.
    fn shutdown(self: &Arc<Self>, within: Duration) -> PoolShutdown {
        let deadline = Instant::now().checked_add(within);
        let mut state = lock(&self.state);
        state.begin_drain();
        // Every parked thread re-checks under this lock: it takes a waiting
        // job or leaves, so the drain needs nobody to submit again.
        self.work_ready.notify_all();
        loop {
            if state.live == 0 {
                let threads = state.handles.len();
                let handles = std::mem::take(&mut state.handles);
                drop(state);
                for handle in handles {
                    join_pool_thread(handle);
                }
                return PoolShutdown::Drained { threads };
            }
            let now = Instant::now();
            if deadline.is_some_and(|until| now >= until) {
                let running = state.live;
                let queued = state.queue.len();
                let mut joined = 0usize;
                let mut outstanding = Vec::new();
                for handle in std::mem::take(&mut state.handles) {
                    // `is_finished` never blocks: the deadline has passed, so
                    // this joins only what already ended and keeps the rest.
                    if !handle.is_finished() {
                        outstanding.push(handle);
                        continue;
                    }
                    join_pool_thread(handle);
                    joined = joined.saturating_add(1);
                }
                state.handles = outstanding;
                drop(state);
                return PoolShutdown::DeadlineExceeded {
                    joined,
                    running,
                    queued,
                };
            }
            let wait = match deadline {
                // No finite deadline: wait in keep-alive chunks, woken by
                // each thread that leaves.
                None => self.keep_alive,
                Some(until) => until.saturating_duration_since(now),
            };
            let (guard, _) = wait_timeout(&self.work_ready, state, wait);
            state = guard;
        }
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

// The seeded generator and replay harness the simulation families share,
// declared here once: a file loaded as a module twice is two copies of every
// type in it, which clippy refuses. Each family uses them under the names they
// already had, so a new family cannot diverge in how it seeds or replays.
#[cfg(test)]
#[path = "../tests/support/rng.rs"]
mod rng;
#[cfg(test)]
#[path = "../tests/support/seeded_sweep.rs"]
mod seeded_sweep;

#[cfg(test)]
#[path = "sim_task_pool.rs"]
mod sim_pool;

#[cfg(test)]
// This module is about the pause: a shutdown has to release a *parked* thread,
// and only a real wait lets the thread reach its park first. It waits with
// `thread::park_timeout`, the synchronous wait this workspace sanctions in
// place of the banned `thread::sleep`, in a test binary whose only executor is
// the one under test.
#[path = "sim_pool_lifetime.rs"]
mod sim_pool_lifetime;

#[cfg(test)]
mod tests;
