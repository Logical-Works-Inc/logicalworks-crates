# Bounded background work: loops, fan-out and blocking

Pages of this guide: [tasks](background-work.md) ·
[child processes](background-processes.md) ·
[process results and confinement](process-results.md) ·
[loops, fan-out and blocking](bounded-loops.md) · [limits and tests](background-limits.md)

## `repeat`: a bound on iterations

`repeat(&token, budget, body)` is the only loop the module asks you to write, and
it cannot be written without a `Budget` (`crates/lgwks-runtime/src/rt/supervise.rs:58`).
The variants are `Iterations(NonZeroU64)`, `For(Duration)`, and `Ongoing`.

Two details that decide how tight your bound is:

- `Budget::For` checks its deadline between iterations, so a body that blocks for
  longer than the budget overruns it by one iteration
  (`crates/lgwks-runtime/src/rt/supervise.rs:307`). Cancellation is not subject to
  that slack, because it interrupts the body itself.
- Every iteration races the token rather than checking it between iterations.
  A cancel drops a body that is still awaiting, and the loop reports
  `Outcome::Cancelled` rather than `Outcome::Exhausted`, so a completed run is
  distinguishable from an interrupted one.
- The loop also yields the executor every `YIELD_INTERVAL` iterations
  (`crates/lgwks-runtime/src/rt/supervise.rs:291`), which is what keeps a body whose
  future is ready on its first poll from turning the whole loop into one
  uninterruptible poll. Without it a cancel ordered by another task could not be
  delivered until the budget ran out, and on a current-thread runtime the
  cancelling task could not be scheduled at all.

`Ongoing` is the unbounded budget, and it is bounded in the way that matters: it
is cancellation-terminated, not free-running. It ends when the supervisor that
owns the token ends.

## `join_all_bounded`: a ceiling on a fan-out

`rt::task::join_all_bounded(limit, futures)` (feature `sync`) spawns and awaits
at most `limit` tasks at once, spawning the next pending input as each completes
(`crates/lgwks-runtime/src/rt/task.rs:221`). Result `i` is the output of input `i`,
whichever completes first, which is the property `JoinSet::join_next` does not
give you.

The retained `JoinSet` never exceeds `limit` entries. Only the output vector
grows with input length, so fanning out over thousands of inputs needs no manual
chunking. A panicking input comes back as `Err(FanOutError::Panicked)`, never a
shorter vector, so the call ends in `?`.

## `BlockingPool`: a bounded pool the caller owns

`lgwks_std::task::BlockingPool` runs a closure on a blocking pool the caller
built and owns (ADR 0119), and returns a future for its result
(`crates/lgwks-std/src/task.rs:206`). `BlockingPool::new()` runs at most 512
threads at once, and `BlockingPool::with_threads(n)` sets another ceiling,
refusing zero with `PoolConfigError::InvalidCeiling`. A job submitted while
every thread is busy waits its turn, and a thread with no work for ten seconds
exits, so an idle pool holds none. Jobs that wait on each other must number
fewer than the ceiling, or the waiters hold every thread the awaited job needs.
Two pools are two ceilings: `lgwks_runtime` gives each grant set, supervisor,
sweeper and host policy its own, so one owner's burst cannot take another's
threads, and every domain one bot calls runs on its grant set's pool. When the
last handle to a pool drops, the pool closes and its idle threads leave at once.

`spawn_blocking` never refuses: its wait queue is not bounded.
`try_spawn_blocking` is the bounded form. When 16,384 jobs are already waiting
it refuses with `SpawnError::AtCapacity`. When no thread can be started it
refuses with `SpawnError::Os`. Either way the job never ran. `lgwks_runtime`'s
`net::Endpoint` poll uses the bounded form and reports a refusal as a
`Refused` domain error, because nothing was sent.

**A job's failure is a value, never an unwind (ADR 0120).** Awaiting a handle
gives `Result<T, JoinError>`: `Panicked` when the job panicked, `Refused` when
the pool never took it, `Abandoned` when the pool dropped it unrun because no
thread could be started, and `Polled` for a poll after the outcome was taken.
A panicked job's thread gives its slot back, and the pool starts a
replacement when jobs wait.

**The owner can shut its pool down.** `BlockingPool::shutdown(within)` closes
admission, lets the queued and running jobs finish, and joins every pool
thread inside the deadline. No thread outlives a `PoolShutdown::Drained`. It
never cancels queued or running work: a thread with no job leaves instead of
parking, and a parked thread is woken to take a waiting job or leave. When the
deadline expires first it reports
`PoolShutdown::DeadlineExceeded { joined, running, queued }`, the threads still
executing and the jobs still waiting, and their join handles stay registered so
a later shutdown joins them. After a shutdown both entry points refuse as
`SpawnError::Shutdown`; the never-refusing `spawn_blocking` resolves its
awaiter to `JoinError::Refused`. A dropped `JoinHandle` still does not stop its
thread. The pool's shutdown stops idle threads. It does not cancel a running
closure.

The tick still bounds its own fan-out on both adapters, because the wave loop
lives in the tick's observation phase rather than in either entry point.
`MAX_IN_FLIGHT_POLLS` is 32 (`crates/lgwks-runtime/src/ecs/watchdog.rs:36`), and
`observe_fold` polls sources in waves of that size. Chains beyond 32 are polled
in additional waves, so the cap holds regardless of how many chains a spec
declares.
