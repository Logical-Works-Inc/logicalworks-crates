//! Tests of `lgwks_std::task` itself. Waking the executor across threads needs
//! a real second thread, so the tests start one with `thread::scope` or a named
//! `thread::Builder` whose handle the test joins. No test waits on wall time:
//! every "let the other side get there first" is a channel hand-off or an
//! observed state, so a loaded host changes how long a test takes and never
//! what it proves. The one bound is `settle`'s: a handle that never settles
//! is a hung pool, and it fails the test instead of holding the run open.

use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::task::{Context, Poll, Waker};

/// What a test returns: a failed job or a refused pool ends it with the cause.
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How long a pool test waits on a handle before it fails. A pool that loses a
/// job parks its awaiter for good: on 2026-12-10, 6 of the 9 mutants of the
/// pool's changed lines (#1248) hung these tests to the mutation gate's cap
/// instead of failing them. A handle settles in milliseconds, so this bound
/// changes no verdict of a working pool; it turns a hang into a failure.
const SETTLE_BUDGET: Duration = Duration::from_secs(15);

/// Wakes the test thread that parked on a pending handle.
struct Unpark(thread::Thread);

impl std::task::Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// `block_on` bounded by [`SETTLE_BUDGET`]: the handle's output, or a failure
/// that names the hang.
fn settle<F: Future>(future: F) -> F::Output {
    let started = Instant::now();
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        let left = SETTLE_BUDGET.saturating_sub(started.elapsed());
        assert!(
            !left.is_zero(),
            "the pool left a handle unsettled for {SETTLE_BUDGET:?}"
        );
        thread::park_timeout(left);
    }
}

#[test]
fn immediate_future_returns_value() {
    let result = block_on(async { 42 });
    assert_eq!(result, 42);
}

#[test]
fn yields_and_resumes() {
    async fn step() -> String {
        let first_part = async { "hello" }.await;
        let second_part = async { "world" }.await;
        format!("{first_part} {second_part}")
    }

    assert_eq!(block_on(step()), "hello world");
}

/// Resolves once another thread hands it a value through the shared slot.
///
/// The first poll finds no value, registers its waker, and only then tells the
/// other thread it has done so; the value therefore always arrives after the
/// pending poll and is delivered by the waker, never found on the first poll.
struct DeferredValue {
    value: Arc<Mutex<Option<i32>>>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    /// Told once the waker is registered, which is what the sender waits on.
    registered: mpsc::SyncSender<()>,
}

impl Future for DeferredValue {
    type Output = i32;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(value) = lock(&self.value).take() {
            return Poll::Ready(value);
        }
        *lock(&self.waker_slot) = Some(cx.waker().clone());
        // A full channel means an earlier poll already announced itself; the
        // sender needs one announcement, not one per poll, so a refused send
        // has nothing left to do.
        let _announced = self.registered.try_send(());
        Poll::Pending
    }
}

#[test]
fn threaded_waker_unparks() {
    let value: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
    let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
    let sender_value = Arc::clone(&value);
    let sender_slot = Arc::clone(&waker_slot);
    let (registered, on_registered) = mpsc::sync_channel(1);

    // Scoped, so the handing-off thread is joined before the test returns
    // instead of outliving it.
    thread::scope(|scope| {
        scope.spawn(move || {
            // The hand-off is load-bearing: the value is set only after
            // `block_on` has polled once and is waiting, so the wake below is
            // what resumes the future rather than a value found on the opening
            // poll. A closed channel means the future never pended.
            if on_registered.recv().is_err() {
                return;
            }
            *lock(&sender_value) = Some(100);
            if let Some(waker) = lock(&sender_slot).take() {
                waker.wake();
            }
        });

        let result = block_on(DeferredValue {
            value,
            waker_slot,
            registered,
        });
        assert_eq!(result, 100);
    });
}

#[test]
fn join_all_empty_resolves_immediately() {
    let output: Vec<u8> = block_on(join_all(std::iter::empty::<std::future::Ready<u8>>()));
    assert!(output.is_empty());
}

#[test]
fn join_all_preserves_input_order_across_completion_order() -> TestResult {
    // The jobs finish in the order 2, 3, 1 by construction: the third waits for
    // the second to finish, and the first for the third. Input order must
    // still be what comes back. A broken hand-off is the job's own error, so
    // it reaches the assertion named instead of as a stand-in value.
    let pool = BlockingPool::new();
    let (second_done, after_second) = mpsc::sync_channel::<()>(1);
    let (third_done, after_third) = mpsc::sync_channel::<()>(1);
    let output = block_on(join_all(vec![
        pool.spawn_blocking(move || {
            after_third
                .recv()
                .map(|()| 1u32)
                .map_err(|broken| broken.to_string())
        }),
        pool.spawn_blocking(move || {
            second_done
                .send(())
                .map(|()| 2u32)
                .map_err(|broken| broken.to_string())
        }),
        pool.spawn_blocking(move || {
            after_second.recv().map_err(|broken| broken.to_string())?;
            third_done
                .send(())
                .map(|()| 3u32)
                .map_err(|broken| broken.to_string())
        }),
    ]));
    let mut values = Vec::with_capacity(output.len());
    for joined in output {
        values.push(joined??);
    }
    assert_eq!(values, vec![1, 2, 3]);
    Ok(())
}

#[test]
fn join_all_runs_children_concurrently() -> TestResult {
    // Both jobs block on a shared barrier: the pair can only complete if
    // the two dedicated threads are alive at the same time.
    let pool = BlockingPool::new();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            pool.spawn_blocking(move || {
                barrier.wait();
                7u32
            })
        })
        .collect();
    let output = block_on(join_all(handles))
        .into_iter()
        .collect::<Result<Vec<_>, JoinError>>()?;
    assert_eq!(output, vec![7, 7]);
    Ok(())
}

struct CountPolls {
    polls: Arc<AtomicUsize>,
}

impl Future for CountPolls {
    type Output = usize;
    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<usize> {
        // `fetch_add` yields the count before this poll, so the 1-based
        // poll ordinal is one past it. Saturating rather than `+`: the
        // counter is bounded by the test's poll count, far below
        // `usize::MAX`.
        let n = self
            .polls
            .fetch_add(1, AtomicOrdering::SeqCst)
            .saturating_add(1);
        Poll::Ready(n)
    }
}

/// Pends on first poll, wakes the group from another thread, then resolves.
struct PendingThenReady {
    polls: Arc<AtomicUsize>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    /// The waker thread, owned here so the test joins it rather than
    /// dropping a handle on the floor.
    waker_thread: Option<thread::JoinHandle<()>>,
    /// Why no waker thread could be started, for the test to report: with
    /// no thread there is no wake, so the future would never resolve and the
    /// test would hang instead of naming the cause.
    spawn_refusal: Option<io::Error>,
}

impl Future for PendingThenReady {
    type Output = usize;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<usize> {
        // See `CountPolls::poll`: the ordinal is `fetch_add`'s prior value
        // plus one, saturating against a bound the test cannot reach.
        let n = self
            .polls
            .fetch_add(1, AtomicOrdering::SeqCst)
            .saturating_add(1);
        if n > 1 {
            return Poll::Ready(n);
        }
        let this = self.get_mut();
        // Registered before the thread starts, so the thread always finds it:
        // a wake that lands before the group waits is kept by the executor's
        // flag, so no pause is needed to order the two.
        *lock(&this.waker_slot) = Some(cx.waker().clone());
        let slot = Arc::clone(&this.waker_slot);
        match thread::Builder::new()
            .name("pending-then-ready-waker".to_owned())
            .spawn(move || {
                if let Some(waker) = lock(&slot).take() {
                    waker.wake();
                }
            }) {
            Ok(joined) => this.waker_thread = Some(joined),
            Err(error) => this.spawn_refusal = Some(error),
        }
        Poll::Pending
    }
}

#[test]
fn join_all_never_repolls_a_completed_future() {
    let fast_polls = Arc::new(AtomicUsize::new(0));
    let slow_polls = Arc::new(AtomicUsize::new(0));
    let fast: Pin<Box<dyn Future<Output = usize>>> = Box::pin(CountPolls {
        polls: Arc::clone(&fast_polls),
    });
    let mut slow = PendingThenReady {
        polls: Arc::clone(&slow_polls),
        waker_slot: Arc::new(Mutex::new(None)),
        waker_thread: None,
        spawn_refusal: None,
    };
    let output = block_on(join_all(vec![fast, Box::pin(&mut slow)]));
    assert_eq!(output, vec![1, 2]);
    // The waker thread belongs to this test: joined here, never detached.
    let Some(joined) = slow.waker_thread.take() else {
        assert!(
            slow.spawn_refusal.is_none(),
            "the waker thread must start: {:?}",
            slow.spawn_refusal
        );
        return;
    };
    // A panicking waker thread fails the test here rather than counting as a
    // joined thread; its own message is already on stderr from the hook.
    assert!(joined.join().is_ok(), "the waker thread panicked");
    // The fast child resolved on its first poll. When the slow child wakes
    // the group, only the incomplete set may be polled again, so the fast
    // child's count must stay at one.
    assert_eq!(fast_polls.load(AtomicOrdering::SeqCst), 1);
    assert_eq!(slow_polls.load(AtomicOrdering::SeqCst), 2);
}

#[test]
fn join_all_boxed_matches_join_all_and_accepts_boxes() {
    let plain = block_on(join_all(vec![std::future::ready(1), std::future::ready(2)]));
    let boxed: Vec<Pin<Box<dyn Future<Output = i32>>>> = vec![
        Box::pin(std::future::ready(1)),
        Box::pin(std::future::ready(2)),
    ];
    assert_eq!(plain, vec![1, 2]);
    assert_eq!(block_on(join_all_boxed(boxed)), vec![1, 2]);

    let empty: Vec<Pin<Box<dyn Future<Output = i32>>>> = Vec::new();
    assert_eq!(block_on(join_all_boxed(empty)), Vec::<i32>::new());
}

/// Wakers parked on one latch, released together when it opens.
#[derive(Default)]
struct Latch {
    open: AtomicBool,
    parked: Mutex<Vec<Waker>>,
}

/// Pends until the latch opens, counting every poll.
struct Waiter {
    latch: Arc<Latch>,
    polls: Arc<AtomicUsize>,
}

impl Future for Waiter {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.polls.fetch_add(1, AtomicOrdering::SeqCst);
        if self.latch.open.load(AtomicOrdering::SeqCst) {
            return Poll::Ready(());
        }
        lock(&self.latch.parked).push(cx.waker().clone());
        Poll::Pending
    }
}

/// Wakes itself `wakes` times, then opens the latch and resolves.
struct Busy {
    wakes: usize,
    latch: Arc<Latch>,
    polls: Arc<AtomicUsize>,
}

impl Future for Busy {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.polls.fetch_add(1, AtomicOrdering::SeqCst);
        if self.wakes == 0 {
            self.latch.open.store(true, AtomicOrdering::SeqCst);
            for waker in lock(&self.latch.parked).drain(..) {
                waker.wake();
            }
            return Poll::Ready(());
        }
        self.wakes = self.wakes.saturating_sub(1);
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

#[test]
fn a_wake_polls_only_the_child_that_woke() {
    // One busy child wakes itself `wakes` times while `waiters` children
    // sit silent, then releases them. Polling only the woken child costs
    // `wakes + 1` busy polls plus two per waiter. A group that re-polls
    // every pending child on every wake costs about `waiters · wakes`,
    // which is what this count refuses.
    for (waiters, wakes) in [
        (1usize, 0usize),
        (10, 3),
        (1_000, 50),
        (10_000, 20),
        (100_000, 5),
    ] {
        let latch = Arc::new(Latch::default());
        let polls = Arc::new(AtomicUsize::new(0));
        // The busy child goes last, so every waiter has parked before it
        // first runs, whatever `wakes` is.
        let mut children: Vec<Pin<Box<dyn Future<Output = ()>>>> = (0..waiters)
            .map(|_| -> Pin<Box<dyn Future<Output = ()>>> {
                Box::pin(Waiter {
                    latch: Arc::clone(&latch),
                    polls: Arc::clone(&polls),
                })
            })
            .collect();
        children.push(Box::pin(Busy {
            wakes,
            latch: Arc::clone(&latch),
            polls: Arc::clone(&polls),
        }));
        let output = block_on(join_all_boxed(children));
        assert_eq!(output.len(), waiters.saturating_add(1));
        assert_eq!(
            polls.load(AtomicOrdering::SeqCst),
            wakes
                .saturating_add(1)
                .saturating_add(waiters.saturating_mul(2)),
            "{waiters} waiters beside a child waking {wakes} times"
        );
    }
}

/// A gate every job waits on, and the peak number of jobs inside it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: std::sync::Condvar,
    entered: std::sync::Condvar,
    inside: AtomicUsize,
    peak: AtomicUsize,
}

impl Gate {
    fn pass(&self) {
        let now = self
            .inside
            .fetch_add(1, AtomicOrdering::SeqCst)
            .saturating_add(1);
        self.peak.fetch_max(now, AtomicOrdering::SeqCst);
        let mut open = lock(&self.open);
        // Announced under the lock the waiter checks `inside` under, so an
        // entry between its check and its wait is never missed.
        self.entered.notify_all();
        while !*open {
            open = wait(&self.opened, open);
        }
        drop(open);
        self.inside.fetch_sub(1, AtomicOrdering::SeqCst);
    }

    /// Waits until `floor` jobs are inside the gate at once, or `budget`
    /// has passed, and returns how many are inside. The wait ends on the
    /// condition, so a slow host costs wall time and never the verdict.
    fn await_inside(&self, floor: usize, budget: Duration) -> usize {
        let started = Instant::now();
        let mut open = lock(&self.open);
        loop {
            let inside = self.inside.load(AtomicOrdering::SeqCst);
            let left = budget.saturating_sub(started.elapsed());
            if inside >= floor || left.is_zero() {
                return inside;
            }
            open = wait_timeout(&self.entered, open, left).0;
        }
    }

    fn release(&self) {
        *lock(&self.open) = true;
        self.opened.notify_all();
    }
}

#[test]
fn no_more_than_the_ceiling_run_at_once_and_every_job_completes() -> TestResult {
    for jobs in [100usize, 1_000, 10_000] {
        let pool = BlockingPool::new();
        let gate = Arc::new(Gate::default());
        let mut handles = Vec::with_capacity(jobs);
        for index in 0..jobs {
            let gate = Arc::clone(&gate);
            handles.push(pool.try_spawn_blocking(move || {
                gate.pass();
                index
            })?);
        }
        // The pool must reach `floor` jobs at once before the gate opens.
        // A fixed pause asserted the host's thread-start speed instead: at
        // load 145 only 42 threads had started inside 200 ms.
        let floor = jobs.min(MAX_BLOCKING_THREADS).min(64);
        gate.await_inside(floor, Duration::from_secs(60));
        gate.release();
        let output = settle(join_all(handles))
            .into_iter()
            .collect::<Result<Vec<_>, JoinError>>()?;
        assert_eq!(output, (0..jobs).collect::<Vec<_>>(), "{jobs} jobs");
        let peak = gate.peak.load(AtomicOrdering::SeqCst);
        assert!(
            peak <= MAX_BLOCKING_THREADS,
            "{jobs} jobs: {peak} ran at once, over the ceiling"
        );
        assert!(
            peak >= floor,
            "{jobs} jobs: only {peak} ran at once; the pool is not running in parallel"
        );
    }
    Ok(())
}

#[test]
fn past_the_queue_bound_a_job_is_refused_with_a_typed_reason() {
    const OFFERED: usize = 100_000;
    let pool = BlockingPool::new();
    let gate = Arc::new(Gate::default());
    let mut accepted = Vec::new();
    let mut refused = 0usize;
    for _ in 0..OFFERED {
        let gate = Arc::clone(&gate);
        match pool.try_spawn_blocking(move || gate.pass()) {
            Ok(handle) => accepted.push(handle),
            Err(error) => {
                assert!(
                    matches!(
                        error,
                        SpawnError::AtCapacity {
                            threads: MAX_BLOCKING_THREADS,
                            queued: MAX_QUEUED_BLOCKING_JOBS,
                        }
                    ),
                    "refused for the wrong reason: {error}"
                );
                refused = refused.saturating_add(1);
            }
        }
    }
    gate.release();
    let ceiling = MAX_QUEUED_BLOCKING_JOBS.saturating_add(MAX_BLOCKING_THREADS);
    assert!(
        (MAX_QUEUED_BLOCKING_JOBS..=ceiling).contains(&accepted.len()),
        "{} accepted, outside [{MAX_QUEUED_BLOCKING_JOBS}, {ceiling}]",
        accepted.len()
    );
    assert_eq!(accepted.len().saturating_add(refused), OFFERED);
    let completed = settle(join_all(accepted))
        .into_iter()
        .filter(Result::is_ok)
        .count();
    assert!(
        completed >= MAX_QUEUED_BLOCKING_JOBS,
        "every accepted job ran"
    );
    assert!(gate.peak.load(AtomicOrdering::SeqCst) <= MAX_BLOCKING_THREADS);
}

/// A starter that never starts a thread, as when the OS is out of them.
fn refuse_to_start(_pool: Arc<Pool>, _first: Handoff) -> io::Result<ThreadHandle> {
    Err(io::Error::new(
        io::ErrorKind::OutOfMemory,
        "injected: no thread",
    ))
}

/// Starts a thread only while no other holds the pool: the caller's `Arc`
/// and the clone handed to this starter are two, and every live thread holds
/// one more. A `fn` pointer captures nothing, so the pool's own reference
/// count is the one per-pool fact it can read without a process-wide counter.
fn first_only(pool: Arc<Pool>, first: Handoff) -> io::Result<ThreadHandle> {
    if Arc::strong_count(&pool) <= 2 {
        start_os_thread(pool, first)
    } else {
        refuse_to_start(pool, first)
    }
}

/// On a one-thread `pool`, a job that panics once a second job is queued
/// behind it: the panicking job's handle, then the queued job's (value 2).
fn a_panic_with_one_job_queued_behind_it(pool: &Arc<Pool>) -> (JoinHandle<u32>, JoinHandle<u32>) {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    let failing = spawn_blocking_on(pool, move || -> u32 {
        held.pass();
        assert_eq!(
            held.inside.load(AtomicOrdering::SeqCst),
            usize::MAX,
            "deliberate"
        );
        0
    });
    gate.await_inside(1, Duration::from_secs(60));
    let queued = spawn_blocking_on(pool, || 2u32);
    assert_eq!(
        lock(&pool.state).queue.len(),
        1,
        "the second job waits behind the first"
    );
    gate.release();
    (failing, queued)
}

/// ADR 0120: when the last thread is unwound by a panicking job and no
/// replacement can start, every job still waiting resolves to
/// `JoinError::Abandoned` instead of leaving its awaiter parked forever, and
/// the pool's accounting reads no thread alive.
#[test]
fn a_panic_with_no_replacement_abandons_the_waiting_jobs_instead_of_hanging() {
    let pool = Arc::new(Pool::new(1, first_only));
    let (failing, waiting) = a_panic_with_one_job_queued_behind_it(&pool);
    assert!(matches!(settle(failing), Err(JoinError::Panicked)));
    assert!(
        matches!(settle(waiting), Err(JoinError::Abandoned)),
        "the queued job is abandoned, never left to hang"
    );
    assert_eq!(
        lock(&pool.state).live,
        0,
        "the panicked thread gave its slot back"
    );
}

/// ADR 0120, the other half: when a panicking job unwinds a one-thread pool's
/// only thread and a replacement *can* start, the job queued behind it runs
/// and returns its value. A pool that abandoned the queue here, as it may only
/// when no replacement starts, would lose work it had accepted (risk review of
/// #1252).
#[test]
fn a_panic_on_the_only_thread_starts_a_replacement_that_runs_the_queued_job() {
    let pool = Arc::new(Pool::new(1, start_os_thread));
    let (failing, queued) = a_panic_with_one_job_queued_behind_it(&pool);
    assert!(matches!(settle(failing), Err(JoinError::Panicked)));
    assert!(
        matches!(settle(queued), Ok(2)),
        "the replacement thread ran the job queued behind the panic"
    );
}

#[test]
fn a_thread_that_cannot_start_refuses_the_job_and_it_never_runs() {
    let pool = &Arc::new(Pool::new(4, refuse_to_start));
    let ran = Arc::new(AtomicBool::new(false));
    let witness = Arc::clone(&ran);
    let (_handle, work) = prepare(move || witness.store(true, AtomicOrdering::SeqCst));
    // Not `unreachable!`: a refusal of another shape is a finding, not a
    // proof that this test is wrong about its own input, so the report says
    // which shape arrived instead of asserting that none could.
    let observed = match pool.submit(work, Some(8)) {
        Err(SpawnError::Os(error)) => {
            format!("{:?}: {error}", error.kind())
        }
        other => format!("a refusal of another shape: {other:?}"),
    };
    assert_eq!(
        observed, "OutOfMemory: injected: no thread",
        "a thread that cannot start refuses the job, and the OS's own error is the source"
    );
    let state = lock(&pool.state);
    assert!(
        state.queue.is_empty() && state.live == 0,
        "a refused job leaves nothing queued and no thread counted"
    );
    drop(state);
    assert!(
        !ran.load(AtomicOrdering::SeqCst),
        "a refused job never runs"
    );
}

#[test]
fn spawn_blocking_reports_a_refusal_to_its_awaiter_as_the_job_failing() {
    let pool = Arc::new(Pool::new(4, refuse_to_start));
    let outcome = settle(spawn_blocking_on(&pool, || 7u32));
    assert!(
        matches!(outcome, Err(JoinError::Refused(SpawnError::Os(_)))),
        "the awaiter receives the SpawnError itself, got {outcome:?}"
    );
}

#[test]
fn a_failed_start_beside_a_live_thread_leaves_the_job_to_that_thread() -> TestResult {
    let pool = Arc::new(Pool::new(4, first_only));
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    let first = spawn_blocking_on(&pool, move || {
        held.pass();
        thread::current().id()
    });
    let second = spawn_blocking_on(&pool, || thread::current().id());
    assert_eq!(lock(&pool.state).live, 1, "the second start was refused");
    gate.release();
    let (first, second) = (settle(first)?, settle(second)?);
    assert_eq!(
        first, second,
        "the live thread ran the job its sibling could not start"
    );
    Ok(())
}

#[test]
fn spawn_blocking_returns_value() -> TestResult {
    assert_eq!(settle(BlockingPool::new().spawn_blocking(|| 99u32))?, 99);
    Ok(())
}

/// A pool's ceiling is the one it was built with (ADR 0119): `threads`
/// reports it, and a ceiling below one is refused before any pool exists.
#[test]
fn a_pool_keeps_the_ceiling_it_was_built_with_and_refuses_one_below_one() -> TestResult {
    assert_eq!(BlockingPool::new().threads(), MAX_BLOCKING_THREADS);
    assert_eq!(BlockingPool::with_threads(6)?.threads(), 6);
    assert_eq!(
        BlockingPool::with_threads(0).err(),
        Some(PoolConfigError::InvalidCeiling {
            requested: 0,
            minimum: 1
        })
    );
    Ok(())
}

/// After a shutdown both entry points refuse, the job never runs, and the
/// never-refusing one fails its awaiter with the typed refusal as the
/// payload. The drain, deadline and parked-thread arms are the seeded
/// journeys in `sim_pool_lifetime`.
#[test]
fn after_a_shutdown_admission_is_refused_and_the_job_never_runs() {
    let pool = Arc::new(Pool::new(2, start_os_thread));
    let warm = spawn_blocking_on(&pool, || 3u32);
    assert_eq!(settle(warm).ok(), Some(3));
    assert_eq!(
        pool.shutdown(Duration::from_secs(10)),
        PoolShutdown::Drained { threads: 1 }
    );

    let ran = Arc::new(AtomicBool::new(false));
    let witness = Arc::clone(&ran);
    // The bounded arm, through the pool's own submit: a refusal it hands
    // back leaves the caller no handle, so the refused one is dropped
    // rather than awaited.
    let (refused, work) = prepare(move || witness.store(true, AtomicOrdering::SeqCst));
    assert!(
        matches!(pool.submit(work, Some(8)), Err(SpawnError::Shutdown)),
        "the bounded entry point refuses with the typed reason"
    );
    drop(refused);

    // The never-refusing arm, through the entry point that hands a handle
    // back whatever happened: the refusal is the job's failure.
    let outcome = settle(spawn_blocking_on(&pool, || 11u32));
    assert!(
        matches!(outcome, Err(JoinError::Refused(SpawnError::Shutdown))),
        "the never-refusing entry point resolves its awaiter to the refusal, got {outcome:?}"
    );
    assert!(!ran.load(AtomicOrdering::SeqCst), "a refused job never ran");
}

#[test]
fn spawn_blocking_result_ready_before_first_poll() -> TestResult {
    let handle = BlockingPool::new().spawn_blocking(|| 1234u32);
    // Observed, not waited out: the first poll below happens only once the
    // job has recorded its value, which is the state this test is about.
    while !handle.is_done() {
        thread::yield_now();
    }
    assert_eq!(settle(handle)?, 1234);
    Ok(())
}

/// Source: the fourth Opus risk review of #1252: on a pool of two, a panic
/// beside a busy thread freed its slot without starting a thread for the job
/// queued behind it, so a job waiting on that queued one hung (ADR 0120).
/// Requirement: the queued job runs on the freed slot while the other thread
/// is still busy. The waiter's bound turns a stranded queue into a failure.
#[test]
fn a_panic_beside_a_busy_thread_starts_a_replacement_for_the_queued_job()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = BlockingPool::with_threads(2)?;
    // One message each, so a capacity of one never blocks a sender.
    let (ran_tx, ran_rx) = mpsc::sync_channel::<()>(1);
    let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
    let waiter = pool.spawn_blocking(move || ran_rx.recv_timeout(Duration::from_secs(10)).is_ok());
    let panicking = pool.spawn_blocking(move || {
        let released = release_rx.recv().is_ok();
        assert!(
            !std::hint::black_box(released),
            "deliberate: it panics once a job waits"
        );
    });
    let queued = pool.spawn_blocking(move || ran_tx.send(()).is_ok());
    release_tx.send(())?;
    assert!(matches!(block_on(panicking), Err(JoinError::Panicked)));
    assert!(block_on(queued)?, "the queued job ran");
    assert!(
        block_on(waiter)?,
        "the queued job ran on the freed slot while the waiter held the other thread"
    );
    Ok(())
}
