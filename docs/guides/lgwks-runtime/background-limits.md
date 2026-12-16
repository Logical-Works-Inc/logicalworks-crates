# Bounded background work: limits and tests

Pages of this guide: [tasks](background-work.md) ·
[child processes](background-processes.md) ·
[process results and confinement](process-results.md) ·
[loops, fan-out and blocking](bounded-loops.md) · [limits and tests](background-limits.md)

## The limits

These are the places the bounds stop applying.

**A bound on tasks is not a bound on time.** `crates/lgwks-runtime/src/rt.rs:86`
states it: this is not a scheduler with realtime guarantees, and future
completion order across worker threads is not deterministic. Only the result
order of `join_all_bounded` is. The same applies to a child process: the
supervisor bounds how many run at once and guarantees the kill reaches the group,
not how quickly the OS tears the group down.

**Cancellation drops a future. That is not the same as stopping a thread.** The
implementation races each iteration with `token.run_until_cancelled(body(...))`
(`crates/lgwks-runtime/src/rt/supervise/repeat.rs:168`), which drops the body's future. A
body that is awaiting returns promptly. What happens to work a body handed to
another thread is not established by the inspected source: `spawn_blocking`
hands the closure to a pool thread and offers no abort, and its bound is a
thread ceiling, not a deadline. If your body blocks a thread, treat the
supervisor's cancel as a request, not as an interruption.

**`spawn` can deadlock with itself.** The module documents this one
(`crates/lgwks-runtime/src/rt/supervise.rs:80`): `spawn` awaits a permit, so a caller
that holds the last permits inside a task this supervisor owns waits for a slot
that task will never release. The bound is a backpressure contract, not a queue.
If you need to keep producing past the ceiling, use `try_spawn` and decide what
the refusal means.

**`Drop` aborts rather than joins.** A supervisor that goes out of scope cancels
and aborts, and does not wait. Use `shutdown().await` when you need tasks
finished before continuing. It gives a cooperative body a bounded wall-clock
grace to return before the abort lands, so a task that observed its token is
reported `Cancelled` and one that ignored it as `Aborted`. The grace is time and
not a count of yields, which matters on a multi-threaded runtime. `yield_now`
only reschedules the yielding task, so it cannot give a body parked on another
worker the thread wakeup its return needs. A counted grace reported cancelled
work as aborted (`crates/lgwks-runtime/src/rt/supervise.rs:510`). A body that
returns is settled the moment it does, so the grace is a ceiling on the wait and
not a cost charged to every shutdown.

**`lgwks_std::task` has no cancellation primitive.** Its `block_on`, `join_all`,
and `spawn_blocking` are for a build with no async runtime. There is a
`JoinHandle`, and no abort and no token.

## What the tests exercise

`crates/lgwks-runtime/src/rt/supervise/tests.rs:1` runs the module's own tests under the
ordinary workspace test run. They cover these cases:

- An iteration budget stops at its limit.
- An `Ongoing` budget stops at a cancel.
- Cancellation interrupts a body that is still awaiting.
- `try_spawn` refuses at the bound and does not grow.
- The retained set stays at the bound across 64 spawns.
- A dropped supervisor cancels its tasks.
- `shutdown` drains every task.

Four tests are the regression for the terminal-outcome reports. A panicking task
is not counted as a success, and its payload is preserved. A task that panicked
after an effect is not reported as one that finished. Cooperative cancellation
and abort are told apart. A shutdown that outlives the report cap still hands
every outcome over.

The black-box acceptance for `spawn_process` is
`crates/lgwks-runtime/tests/it/rt_process.rs`, run with `--features full`. A zero
exit reports `Completed`, and a non-zero exit reports `Failed` with its status
and counts in `Stats::failed`. A cancelled command is killed **with its
grandchild**: a shell records both its own and its backgrounded `sleep`'s pid,
and the test asserts both are gone. A command that cannot start returns
`NotFound` without consuming a slot.

The drain regression is in `crates/lgwks-runtime/tests/it/rt_async_tier.rs`: on a
real multi-threaded runtime, a body that returns on its cancellation is
reported `Cancelled` and not `Aborted`.

The Landlock acceptance on Linux is `crates/lgwks-runtime/tests/it/sim_landlock.rs`.
Seeded grant sets decide every read for the child and its `setsid -w`
grandchild, and 16 and 100 concurrent tenants never read each other's files.
The kernel applies a 1,000-rule allowlist whole, and invalid, missing-path and
foreign-platform allowlists start nothing. An allowlist holds at most 4,096 rules
and 1 MiB of path bytes (ADR 0072). The example
`crates/lgwks-runtime/examples/landlock_cost.rs` times that 1,000-rule spawn at
p50, p95 and p99.
