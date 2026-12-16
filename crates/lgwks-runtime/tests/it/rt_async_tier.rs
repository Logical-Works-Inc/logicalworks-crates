//! Black-box acceptance for the async surface.
//!
//! These exercise the SDK the way a consumer does, through `lgwks_runtime` and never
//! `tokio`, and assert the invariants that justify the facade: bounded fan-out
//! never exceeds its limit and preserves input order, a panicking input comes
//! back to the awaiter as a typed `FanOutError::Panicked`, abort is
//! cancellation, and nothing this crate hands out can be started and then
//! forgotten.
//!
//! # What this file can no longer test, and why
//!
//! Two tests were removed with the API they exercised, rather than rewritten
//! around it. Both measured a *droppable* detached task, which is the shape the
//! crate no longer has:
//!
//! - "a handle spawning after its runtime is dropped reports cancellation"
//!   tested `Handle::spawn`. `Handle` can now only *drive* work
//!   ([`lgwks_runtime::rt::runtime::Handle::block_on`]), so the case cannot arise.
//! - "shutdown_timeout does not claim to abort started blocking work" needed a
//!   public `spawn_blocking`, whose handle was droppable. Nothing on the public
//!   surface starts work on the runtime's blocking pool any more, so the
//!   contract `Runtime::shutdown_timeout` documents is no longer observable
//!   from outside the crate. It is still the engine's behaviour and still
//!   documented; it is simply no longer reachable by a caller, which is a
//!   coverage loss recorded here rather than a test quietly weakened.
#![cfg(all(
    feature = "rt",
    feature = "time",
    feature = "sync",
    feature = "macros",
    feature = "io"
))]

use std::cell::Cell;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use lgwks_runtime::rt::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter, duplex};
use lgwks_runtime::rt::runtime::MAX_WORKER_THREADS;
use lgwks_runtime::rt::runtime::{Builder, Runtime};
use lgwks_runtime::rt::supervise::{Supervisor, TaskOutcome};
use lgwks_runtime::rt::sync::{CancellationToken, mpsc};
use lgwks_runtime::rt::task::{FanOutError, JoinError, JoinSet, join_all_bounded};
use lgwks_runtime::rt::time::{sleep, timeout};

/// What a test reports when its precondition did not hold.
///
/// The tests here cross three error domains (`BotError`, the engine's
/// `JoinError`, and `std::io`), so they return `Box<dyn Error>` and propagate
/// each with `?`. A mismatch is then a named failure carrying the reason,
/// rather than an unwind that reports only that something unwound.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Fail the calling task's assertion, carrying `message`.
///
/// The failure is the subject of the tests that call it: it must reach the
/// task that observes it. It rides a deliberately false assertion, the estate
/// form (`lgwks_std` `a_panicked_job_is_a_value_and_frees_its_slot`), because the
/// workspace forbids `panic` with no test carve-out. Declared to return `()` so
/// a future that calls it keeps a concrete output type.
fn explode(message: &'static str) {
    assert!(message.is_empty(), "{message}");
}

#[test]
fn free_block_on_runs_a_future() {
    assert_eq!(lgwks_runtime::script::block_on(async { 3u8 }), 3);
}

#[test]
fn an_explicit_worker_count_above_the_resource_bound_is_rejected() -> TestResult {
    let Some(workers) = NonZeroUsize::new(MAX_WORKER_THREADS + 1) else {
        return Err("the bound itself must exceed zero".into());
    };
    let Err(error) = Builder::new().worker_threads(Some(workers)).build() else {
        return Err("oversized worker count must be rejected".into());
    };
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    Ok(())
}

#[test]
fn runtime_spawns_and_joins_a_task() -> TestResult {
    let runtime = Runtime::new()?;
    let value = runtime.block_on(async {
        let mut tasks = JoinSet::new();
        tasks.spawn(async { 21u32 });
        let Some(joined) = tasks.join_next().await else {
            return Err("the set must yield the one task it holds".into());
        };
        Ok::<u32, Box<dyn std::error::Error>>(joined? * 2)
    })?;
    assert_eq!(value, 42);
    Ok(())
}

#[test]
fn select_picks_the_ready_branch() -> TestResult {
    let runtime = Runtime::new()?;
    let picked = runtime.block_on(async {
        lgwks_runtime::rt::select! {
            biased;
            value = async { 9u8 } => value,
            () = std::future::pending::<()>() => 0,
        }
    });
    assert_eq!(picked, 9);
    Ok(())
}

#[test]
fn join_resolves_every_branch() -> TestResult {
    let runtime = Runtime::new()?;
    let pair = runtime.block_on(async { lgwks_runtime::rt::join!(async { 1u8 }, async { 2u8 }) });
    assert_eq!(pair, (1, 2));
    Ok(())
}

#[test]
fn timeout_distinguishes_elapsed_from_value() -> TestResult {
    let runtime = Runtime::new()?;
    let elapsed = runtime.block_on(timeout(
        Duration::from_millis(10),
        std::future::pending::<()>(),
    ));
    assert!(elapsed.is_err(), "an expired deadline must be an error");

    let ready = runtime.block_on(timeout(Duration::from_secs(5), async { 7u8 }));
    assert_eq!(ready.ok(), Some(7));
    Ok(())
}

#[test]
fn a_sleep_built_before_the_runtime_still_fires() -> TestResult {
    // tokio's own `sleep` panics here; the facade defers construction to poll.
    // A zero wait: the property is where the deadline is captured, not how long
    // it is, so the test spends no real time and races nothing.
    const NO_WAIT: Duration = Duration::ZERO;
    let timer = sleep(NO_WAIT);
    let runtime = Runtime::new()?;
    runtime.block_on(timer);
    Ok(())
}

#[test]
fn channel_carries_values_between_tasks() -> TestResult {
    let runtime = Runtime::new()?;
    let sum = runtime.block_on(async {
        let (tx, mut rx) = mpsc::channel::<u32>(8);
        let mut senders = JoinSet::new();
        for value in 1..=4u32 {
            let tx = tx.clone();
            senders.spawn(async move { tx.send(value).await });
        }
        drop(tx);
        let mut sum = 0;
        while let Some(value) = rx.recv().await {
            sum += value;
        }
        // Every send is joined rather than discarded: a send that failed inside
        // a task nobody joined would otherwise be invisible, and the received
        // total would still be correct for the values that did get through.
        while let Some(sent) = senders.join_next().await {
            let sent = sent?;
            assert!(
                sent.is_ok(),
                "the receiver outlives every sender, so no send may fail"
            );
        }
        Ok::<u32, Box<dyn std::error::Error>>(sum)
    })?;
    assert_eq!(sum, 10);
    Ok(())
}

/// Fan `inputs` numbered futures out under `limit`, each holding its slot for
/// `hold` and answering its index times `scale`.
///
/// Returns the outputs in the order the fan-out yielded them and the peak
/// number of futures that were running at once, which is what every bounded
/// fan-out test below asserts on. One harness, so the tests differ only in
/// the shape they drive.
fn fan_out(
    inputs: u32,
    limit: usize,
    hold: Duration,
    scale: u32,
) -> Result<(Vec<u32>, usize), Box<dyn std::error::Error>> {
    let runtime = Runtime::new()?;
    let current = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let outputs = runtime.block_on(async {
        let futures = (0..inputs).map(|index| {
            let current = Arc::clone(&current);
            let peak = Arc::clone(&peak);
            async move {
                // Bound: `inputs` futures exist in total and at most `limit`
                // run at once, so the count cannot approach `usize::MAX`.
                let now = current.fetch_add(1, SeqCst).saturating_add(1);
                peak.fetch_max(now, SeqCst);
                sleep(hold).await;
                current.fetch_sub(1, SeqCst);
                index.saturating_mul(scale)
            }
        });
        join_all_bounded(limit, futures).await
    })?;
    Ok((outputs, peak.load(SeqCst)))
}

#[test]
fn bounded_fanout_respects_the_limit_and_preserves_order() -> TestResult {
    let (outputs, observed) = fan_out(8, 2, Duration::from_millis(20), 10)?;
    assert_eq!(
        outputs,
        (0..8u32).map(|index| index * 10).collect::<Vec<_>>()
    );
    assert!(
        observed <= 2,
        "peak concurrency {observed} exceeded limit 2"
    );
    assert!(observed >= 1, "no task ever ran");
    Ok(())
}

#[test]
fn bounded_fanout_limit_one_is_sequential() -> TestResult {
    let (outputs, observed) = fan_out(5, 1, Duration::from_millis(5), 1)?;
    assert_eq!(outputs, vec![0, 1, 2, 3, 4]);
    assert_eq!(observed, 1);
    Ok(())
}

#[test]
fn bounded_fanout_with_empty_input_resolves_immediately() -> TestResult {
    let runtime = Runtime::new()?;
    let outputs: Vec<u8> =
        runtime.block_on(join_all_bounded(4, Vec::<std::future::Ready<u8>>::new()))?;
    assert!(
        outputs.is_empty(),
        "no inputs must resolve to no outputs, not to a blocked fan-out"
    );
    Ok(())
}

#[test]
fn bounded_fanout_streams_a_large_input_without_exceeding_the_limit() -> TestResult {
    // 64 inputs over limit 4: order must hold and peak concurrency must stay
    // bounded even though the input count far exceeds the limit. Under the old
    // spawn-everything-up-front shape this held the limit only via a semaphore
    // while retaining all 64 tasks; the replenishing implementation never holds
    // more than `limit` tasks.
    let (outputs, observed) = fan_out(64, 4, Duration::from_millis(5), 3)?;
    assert_eq!(
        outputs,
        (0..64u32).map(|index| index * 3).collect::<Vec<_>>()
    );
    assert!(
        observed <= 4,
        "peak concurrency {observed} exceeded limit 4"
    );
    assert!(observed >= 1, "no task ever ran");
    Ok(())
}

/// The blocking-pool knob is accepted, and a runtime built with it drives work.
///
/// What this no longer measures is the bound itself. It used to observe the
/// ceiling by starting `spawn_blocking` calls on the runtime's pool, and that
/// entry point is gone with the rest of the droppable-handle surface, so the
/// pool is no longer reachable from outside the crate — the only remaining user
/// is the `fs` driver. The knob still bounds exactly that pool, which is what
/// its documentation now says; this test covers the part a caller can still
/// see, which is that a runtime built with the knob set is a working runtime.
#[test]
fn builder_accepts_a_blocking_pool_bound_and_still_drives_tasks() -> TestResult {
    let Some(max_blocking) = NonZeroUsize::new(4) else {
        return Err("4 is non-zero".into());
    };
    let runtime = Builder::new()
        .max_blocking_threads(Some(max_blocking))
        .build()?;
    let value = runtime.block_on(async {
        let mut tasks = JoinSet::new();
        tasks.spawn(async { 6u32 });
        let Some(joined) = tasks.join_next().await else {
            return Err("the set must yield the one task it holds".into());
        };
        Ok::<u32, Box<dyn std::error::Error>>(joined? * 7)
    })?;
    assert_eq!(value, 42);
    Ok(())
}

#[test]
fn bounded_fanout_treats_limit_zero_as_one() -> TestResult {
    let runtime = Runtime::new()?;
    let outputs = runtime.block_on(join_all_bounded(0, (0..4u32).map(std::future::ready)))?;
    assert_eq!(outputs, vec![0, 1, 2, 3]);
    Ok(())
}

#[test]
fn bounded_fanout_clamps_a_limit_above_max_permits() -> TestResult {
    // `Semaphore::new` panics above `MAX_PERMITS`; the facade clamps, so the
    // natural "unbounded" argument cannot abort the process.
    let runtime = Runtime::new()?;
    let outputs = runtime.block_on(join_all_bounded(
        usize::MAX,
        (0..4u32).map(std::future::ready),
    ))?;
    assert_eq!(outputs, vec![0, 1, 2, 3]);
    Ok(())
}

/// A failing input comes back to the awaiting task as a typed
/// `FanOutError::Panicked` carrying its payload, and never vanishes with the
/// input. The non-failing path through the same call is
/// `bounded_fanout_treats_limit_zero_as_one`.
#[test]
fn bounded_fanout_returns_a_panicking_input_to_the_awaiter() -> TestResult {
    let runtime = Runtime::new()?;
    let outcome = runtime.block_on(join_all_bounded(
        2,
        (0..2u8).map(|_| async {
            explode("input exploded");
        }),
    ));
    let error = match outcome {
        Err(FanOutError::Panicked(error)) => error,
        other => return Err(format!("a panicking input is Panicked, got {other:?}").into()),
    };
    let payload = error.into_panic();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    assert_eq!(
        message,
        Some("input exploded"),
        "the payload is the input's own"
    );
    Ok(())
}

/// A tracked set is a cancellation, not a detach: dropping it stops its tasks.
///
/// This is the replacement for the test that pinned the old behaviour
/// (`dropping a JoinHandle detaches rather than cancels`) — the handle that
/// behaved that way no longer exists. The property still worth pinning is the
/// opposite one, because it is what makes the set a safe container: a caller who
/// lets the set go does not leave work running behind them. The task below is
/// released only after the set is dropped, so a detached task would set `ran`;
/// the wait is on the task's own end (its `done` sender dropping), never a timer.
#[test]
fn dropping_a_tracked_set_cancels_its_tasks() -> TestResult {
    let runtime = Runtime::new()?;
    let ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    runtime.block_on(async move {
        let (started_tx, mut started) = mpsc::channel::<()>(1);
        let (done_tx, mut done) = mpsc::channel::<()>(1);
        let release = CancellationToken::new();
        let released = release.clone();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let _held_until_the_task_ends = done_tx;
            if started_tx.send(()).await.is_err() {
                return;
            }
            released.cancelled_owned().await;
            flag.store(true, SeqCst);
        });
        if started.recv().await.is_none() {
            return Err("the task ended before it reported its start");
        }
        drop(tasks);
        // The task's future must be gone before the release, so a poll still
        // running on another worker when the set dropped cannot see the
        // release. A detach never closes `done`; the bound turns that into a
        // refusal instead of a hang.
        const DETACH_BOUND: Duration = Duration::from_secs(30);
        let closed = timeout(DETACH_BOUND, async { while done.recv().await.is_some() {} }).await;
        release.cancel();
        if closed.is_err() {
            return Err("dropping a JoinSet left its task running");
        }
        Ok(())
    })?;
    assert!(
        !ran.load(SeqCst),
        "dropping a JoinSet must cancel its tasks, not detach them"
    );
    Ok(())
}

#[test]
fn abort_is_cancellation() -> TestResult {
    let runtime = Runtime::new()?;
    let joined = runtime.block_on(async {
        let mut tasks = JoinSet::new();
        let handle = tasks.spawn(std::future::pending::<()>());
        handle.abort();
        tasks.join_next().await
    });
    let Some(Err(error)) = joined else {
        return Err("an aborted task yields a JoinError".into());
    };
    assert!(error.is_cancelled());
    Ok(())
}

#[test]
fn a_panicking_task_surfaces_as_a_join_error() -> TestResult {
    let runtime = Runtime::new()?;
    let joined = runtime.block_on(async {
        let mut tasks = JoinSet::new();
        tasks.spawn(async {
            explode("task exploded");
        });
        tasks.join_next().await
    });
    let Some(Err(error)) = joined else {
        return Err("a panicking task yields a JoinError".into());
    };
    assert!(error.is_panic());
    Ok(())
}

#[test]
fn a_handle_drives_work_from_a_non_runtime_thread() -> TestResult {
    let runtime = Runtime::new()?;
    let handle = runtime.handle();
    // A scoped OS thread and not a task: the claim is that a handle works from
    // a thread the runtime does not own, so the thread must be one the runtime
    // did not make. The scope owns it and joins it before returning, so its
    // panic is reported here and its handle cannot be leaked.
    let joined = std::thread::scope(|scope| scope.spawn(|| handle.block_on(async { 5u8 })).join());
    let Ok(value) = joined else {
        return Err("the spawned thread must not panic".into());
    };
    assert_eq!(value, 5);
    Ok(())
}

/// The cancellation primitive, exercised the way a supervisor uses it.
///
/// Every background task in this crate is tracked in a `JoinSet` and listens to
/// a `CancellationToken`. Before this test existed the second half
/// of that rule had no implementation to point at, so the rule was unenforceable
/// rather than merely unenforced.
#[test]
fn a_cancelled_token_stops_every_task_in_a_join_set() -> TestResult {
    const TASKS: usize = 32;
    let runtime = Runtime::new()?;
    let finished = Arc::new(AtomicUsize::new(0));
    let token = CancellationToken::new();

    let completed = runtime.block_on({
        let finished = Arc::clone(&finished);
        // `token` is moved in rather than cloned: the supervisor owns it, and no
        // handle outside this block needs it afterwards.
        async move {
            let (parked_tx, mut parked) = mpsc::channel::<()>(TASKS);
            let mut tasks = JoinSet::new();
            for _ in 0..TASKS {
                let waiting = token.clone();
                let counter = Arc::clone(&finished);
                let parked_tx = parked_tx.clone();
                tasks.spawn(async move {
                    // `cancelled_owned` and not `cancelled`: a spawned task must
                    // own everything it captures and outlive this scope, and
                    // `cancelled` borrows the token. The wait exists before
                    // the task reports, so the cancel arrives while it is held.
                    let wait = waiting.cancelled_owned();
                    if parked_tx.send(()).await.is_ok() {
                        wait.await;
                    }
                    counter.fetch_add(1, SeqCst);
                });
            }
            drop(parked_tx);

            // Every task has reached its wait; cancel from the same runtime but
            // a different task than any waiter — the shape a supervisor has.
            for _ in 0..TASKS {
                if parked.recv().await.is_none() {
                    break;
                }
            }
            token.cancel();

            while let Some(joined) = tasks.join_next().await {
                joined?;
            }
            Ok::<usize, JoinError>(finished.load(SeqCst))
        }
    })?;

    assert_eq!(
        completed, TASKS,
        "one cancel must release every parked task"
    );
    Ok(())
}

/// A child token is cancellable on its own, and cancelling it must not disturb
/// the sibling that shares its parent.
#[test]
fn cancelling_one_child_leaves_its_sibling_running() -> TestResult {
    let runtime = Runtime::new()?;
    let parent = CancellationToken::new();
    let stopped = parent.child_token();
    let surviving = parent.child_token();
    let ran_to_completion = Arc::new(AtomicBool::new(false));

    let outcome = runtime.block_on({
        let ran_to_completion = Arc::clone(&ran_to_completion);
        // Two clones: one the supervisor cancels, one the task waits on. They
        // are the same token, so the cancel reaches the waiter.
        let controller = stopped.clone();
        let surviving_still_live = surviving.clone();
        // `parent` is moved rather than cloned: it is needed only inside this
        // block, to release the sibling once the claim has been asserted.
        async move {
            let (parked_tx, mut parked) = mpsc::channel::<()>(2);
            let stopped_parked = parked_tx.clone();
            let mut tasks = JoinSet::new();
            tasks.spawn(async move {
                let wait = stopped.cancelled_owned();
                if stopped_parked.send(()).await.is_ok() {
                    wait.await;
                }
                "stopped"
            });
            tasks.spawn(async move {
                let wait = surviving.cancelled_owned();
                if parked_tx.send(()).await.is_ok() {
                    wait.await;
                }
                ran_to_completion.store(true, SeqCst);
                "survivor"
            });

            // Both children hold their waits before the one cancel lands. Two
            // signals, counted: each child keeps its sender until it ends, so
            // waiting for the channel to close would wait on the cancel below.
            for _ in 0..2 {
                if parked.recv().await.is_none() {
                    break;
                }
            }
            // Only the one child: a supervisor abandoning a single subtask must
            // not take its siblings with it.
            controller.cancel();

            // The sibling must still be live *after* its peer was cancelled —
            // that is the claim. It is asserted here rather than after the join
            // because the join below deliberately does not wait for it.
            let sibling_survived = !surviving_still_live.is_cancelled();

            // Release the sibling's own wait so the set can be drained. This is
            // the parent cancel, not a second child cancel: the point is that
            // the sibling was stopped by the parent, never by its peer.
            parent.cancel();

            let mut seen = Vec::new();
            while let Some(joined) = tasks.join_next().await {
                seen.push(joined?);
            }
            seen.sort_unstable();
            Ok::<(Vec<&str>, bool), JoinError>((seen, sibling_survived))
        }
    })?;

    let (seen, sibling_survived) = outcome;
    assert_eq!(
        seen,
        vec!["stopped", "survivor"],
        "both tasks must finish once released"
    );
    assert!(
        sibling_survived,
        "cancelling one child must leave its sibling live, not cancel it too"
    );
    assert!(
        ran_to_completion.load(SeqCst),
        "the sibling of a cancelled child must run to completion"
    );
    // No assertion that `parent` is live: the test cancels it deliberately to
    // release the sibling. The direction being tested is the other one —
    // cancelling a *child* must not reach the parent — and that is covered in
    // the unit tests, where the parent has no sibling to release.
    Ok(())
}

/// A token cancelled before it is awaited still releases its task.
///
/// This is the race a supervisor actually hits: the decision to stop can land
/// before the worker reaches its wait. A primitive that only wakes *registered*
/// waiters would hang here forever.
#[test]
fn a_token_cancelled_before_the_await_still_releases_the_task() -> TestResult {
    let runtime = Runtime::new()?;
    let token = CancellationToken::new();
    // Cancelled with no waiter in existence at all.
    token.cancel();

    let outcome = runtime.block_on(async move {
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            token.cancelled_owned().await;
            "released"
        });
        tasks.join_next().await
    });

    let Some(joined) = outcome else {
        return Err("the JoinSet must yield one result".into());
    };
    assert_eq!(
        joined?, "released",
        "a pre-cancelled token must still release its waiter"
    );
    Ok(())
}

/// The crate's own thesis: its verbs are deliberately not `Send`, so a domain
/// may hold thread-local state.
///
/// There is no spawn for a future like this. Every spawn-based path in this
/// crate requires `Send`, which is precisely the property the crate's verbs
/// violate on purpose, so the way to run one is to **drive** it: await it, or
/// hand a set of them to [`lgwks_std::task::join_all_boxed`], which polls them
/// on the calling thread and returns their outputs in input order. This replaces
/// the test that used `LocalSet` for the same purpose; `LocalSet` was itself a
/// spawn surface, so it went with the others.
#[test]
fn a_non_send_future_is_driven_rather_than_spawned() -> TestResult {
    let runtime = Runtime::new()?;
    let observed = runtime.block_on(async {
        // `Rc` and `Cell` are the point: these futures cannot be `Send`, so no
        // spawn in this crate would accept them.
        let shared = Rc::new(Cell::new(0u8));
        let first = {
            let held = Rc::clone(&shared);
            async move {
                held.set(7);
                held.get()
            }
        };
        let second = {
            let held = Rc::clone(&shared);
            async move { held.get() + 1 }
        };
        // Boxed so both inputs share one type: `join_all` is generic over a
        // single `F`, and two `async` blocks are two distinct types. This is
        // exactly the type-erasure boundary `join_all_boxed` exists for.
        let futures: Vec<Pin<Box<dyn Future<Output = u8>>>> =
            vec![Box::pin(first), Box::pin(second)];
        lgwks_std::task::join_all_boxed(futures).await
    });
    assert_eq!(
        observed,
        vec![7, 8],
        "a non-`Send` future must run to completion without a spawn"
    );
    Ok(())
}

/// `rt::io` is what makes the drivers composable: without the traits in scope a
/// consumer can open a socket or a pipe but cannot read from it.
#[test]
fn io_traits_compose_over_a_duplex_stream() -> TestResult {
    let runtime = Runtime::new()?;
    let echoed = runtime.block_on(async {
        let (client, server) = duplex(64);
        let mut writer = BufWriter::new(client);
        let mut reader = BufReader::new(server);
        writer.write_all(b"ping\n").await?;
        writer.flush().await?;
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        Ok::<String, std::io::Error>(line)
    })?;
    assert_eq!(
        echoed, "ping\n",
        "a buffered reader must recover the written line"
    );
    Ok(())
}

/// `Supervisor::shutdown` must report a body that returned on its own as
/// `Cancelled`, on the runtime flavour a consumer actually builds.
///
/// This is a regression, and the defect it pins was invisible until the process
/// tests needed it: the grace before the abort was counted in `yield_now`
/// calls, and `yield_now` reschedules *the yielding task*. On the current-thread
/// executor the crate's unit tests use, that hands the other task the CPU
/// immediately, so eight yields were always enough and the shape looked correct.
/// On a multi-threaded runtime the parked body is on another worker and needs a
/// thread wakeup — an OS event no number of local reschedules waits for — so the
/// abort won the race and a *cancelled* task was reported as `Aborted`. A
/// supervisor whose outcomes cannot be told apart is the one thing its report
/// exists to prevent, so the grace is now a wall-clock bound and this test is
/// what holds it there.
#[test]
fn a_cancelled_body_is_reported_cancelled_on_a_multi_threaded_runtime() -> TestResult {
    let runtime = Runtime::new()?;
    let outcomes = runtime.block_on(async {
        let mut supervisor = Supervisor::default();
        supervisor
            .spawn(|token| async move {
                // Parked, and cooperative: it returns the instant the token is
                // cancelled, but it never completes on its own. Cancelling it and
                // waiting for the runtime to notice is the whole test.
                token
                    .run_until_cancelled(std::future::pending::<()>())
                    .await;
            })
            .await;
        // Let the body reach its wait: a task that has not been polled yet would
        // be cancelled before it ever parked, which tests nothing. The supervisor
        // offers no "has it started" signal, and inventing one for a test would be
        // a production change made for the test's convenience — the body is ready
        // from the moment it is spawned, so a scheduler round-trip is enough.
        for _ in 0..64 {
            lgwks_runtime::rt::task::yield_now().await;
        }
        let report = supervisor.shutdown().await;
        report.into_outcomes().map_err(|retained| {
            std::io::Error::other(format!("a non-process task retained cleanup: {retained:?}"))
        })
    })?;
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, TaskOutcome::Cancelled { .. })),
        "a body that returned on its cancellation is cancelled, not aborted: {outcomes:?}"
    );
    Ok(())
}
