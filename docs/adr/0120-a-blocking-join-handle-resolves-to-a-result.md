# ADR 0120: a blocking JoinHandle resolves to a Result, and nothing unwinds across the pool

Status: **accepted**, 2026-12-09.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_01H797LgEQLNavT9V6wrK3bt
Director answer: "Accept (Recommended)"

Stakeholders: every awaiter of an `lgwks_std::task::JoinHandle`; the blocking pool's thread accounting; #1248.
Concerns: a panic carried across threads by `catch_unwind` and re-raised by `resume_unwind`, which are panics by
another name; a failure that reaches the caller as an unwind instead of a value.
Requirements: R10
Viewpoint: a caller that awaits blocking work and must decide what a failed job means.
Elements and relations: `lgwks_std::task::JoinHandle`; `lgwks_std::task::JoinError`; `task/blocking.rs`;
`task.rs`; ADR 0119; #1248.

## Context

ADR 0119 has to edit `task/blocking.rs`. The commit guard judges that file whole, and it caught each job's panic
on the pool thread (`catch_unwind`) and re-raised it on the awaiter (`resume_unwind`). A second poll after
completion also unwound.

## Decision

- `JoinHandle<T>` is a `Future<Output = Result<T, JoinError>>`.
- `JoinError` is a typed, `#[non_exhaustive]` enum:
  - `Panicked`: the job unwound;
  - `Refused(SpawnError)`: no thread could run the job, or the pool was closed;
  - `Polled`: the handle was polled again after it completed;
  - `Abandoned`: the pool dropped the job unrun, because its last thread ended and no other could be started to
    run what was waiting. Without it, such a job's awaiter would never wake.
- The pool thread does not catch panics. A drop guard in the worker records `Panicked` on the handle and wakes the
  awaiter while the thread unwinds. The thread's own unwind ends it, and a departure guard counts it finished and
  starts a replacement when jobs wait, so the ceiling is never leaked. When no replacement can start, the waiting
  jobs are dropped and their guards record `Abandoned`.
- The panic payload is not carried back. `Panicked` names that the job failed, not why.

## Alternatives rejected

- **Keep `catch_unwind` and `resume_unwind`.** That needs a guard change, which is the Director's alone.
- **An await that aborts the process on a panicked job.** One bad job would end every tenant.

## Consequences

Every awaiter handles the `Result`: `let value = handle.await;` becomes `let value = handle.await?;` in a function
whose error converts from `JoinError`, or a `match` that maps `Panicked`, `Refused` and `Abandoned` to the caller's
own error. This lands in the same `lgwks_std` major version as ADR 0119.

## Correspondence

Lands with ADR 0119 (#1248), which forced the edit to `task/blocking.rs`. Refines ADR 0030's blocking pool.

## Verification

- `a_panicked_job_is_a_value_and_frees_its_slot` (`tests/it/sim_task_public.rs`).
- `a_panic_with_no_replacement_abandons_the_waiting_jobs_instead_of_hanging` (`task::tests`).
- The commit guard refuses `catch_unwind`, `resume_unwind` and `abort` in the file.

## What reverses it

A caller that measurably needs the original panic payload. A payload-carrying variant can be added later, because
`JoinError` is non-exhaustive.
