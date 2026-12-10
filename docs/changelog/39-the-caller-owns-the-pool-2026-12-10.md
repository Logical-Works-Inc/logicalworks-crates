# lgwks_std 7.0.0, lgwks_bot 12.0.0, drishti 0.4.0, lgwks_ast 6.3.0, lgwks_deps 9.3.1, lgwks_macros 2.2.1, lgwks_auth 0.3.3

Cut 2026-12-10. This release bumps all seven crates. `lgwks_std` takes a major
bump because the process-wide id generator and blocking pool are gone.
`lgwks_bot` and `drishti` take a major bump too, since their own public items
changed. The other four crates move up to the new `lgwks_std`.

## What a consumer notices

- `lgwks_std` has no hidden global state left. You build a `V7Generator` and a
  `BlockingPool` yourself and pass them, as you pass a runtime (ADR 0119, #1248).
- Joining a `lgwks_std::task::JoinHandle` gives a `Result<T, JoinError>`.
  A panicked job is now a value: it is not re-thrown, and its thread slot is
  freed (ADR 0120).
- Glob matching is faster, and so are edit distance and JSON strings (p50 on
  oracle, aarch64, #1195):

  | Call | Before | After |
  |---|---|---|
  | glob | 646 ns | 204 ns |
  | edit distance, 16x16 | 576 ns | 202 ns |
  | JSON parse | 589 ns | 429 ns |

  Results are the same as before: a differential sim holds each fast path to
  the old algorithm.
- The edit-distance score treats every whitespace scalar as a word separator,
  U+000B included.
- With cargo 1.98 the workspace builds from a git dependency (#1249).
- `lgwks new` pins `lgwks_bot` 12.0.0 and `lgwks_std` 7.0.0.

## lgwks_std 7.0.0 (major: removed functions)

Removed, each replaced by a method:

| Removed | Now |
|---|---|
| `id::Uuid::new_v7`, `id::Uuid::now_v7` | `V7Generator::new_v7`, `V7Generator::now_v7` |
| `task::spawn_blocking`, `task::try_spawn_blocking` | `BlockingPool::spawn_blocking`, `BlockingPool::try_spawn_blocking` |
| `task::configure_blocking_pool` | `BlockingPool::new`, `BlockingPool::with_threads` |
| `task::shutdown_blocking_pool` | `BlockingPool::shutdown(within)` |

`JoinHandle<T>` now resolves to `Result<T, JoinError>`, with four variants:
`Panicked`, `Refused`, `Polled` and `Abandoned`. If a job panics and no
replacement thread can start, the jobs still waiting resolve `Abandoned`. They
do not hang.

Glob matching tries the literal prefix and suffix of the pattern first. It
then runs a bit-parallel NFA in one 64-bit word, for patterns of up to 63
states. Larger patterns use the rolling rows, as before.

## lgwks_bot 12.0.0 (major: a changed signature)

- `read_stable_file` takes `pool: &BlockingPool`.
- Each domain, supervisor and sweeper owns its own pool. Every blocking call
  goes through one `domain::blocking::run`.
- A fetch the pool never ran is the only one that can be retried. A POST that
  panicked mid-send is never sent twice.

## drishti 0.4.0 (minor before 1.0: a removed item)

The broker audit fails closed and is written to a durable group-commit log
(ADR 0114). The `register` and `unregister` functions and the `AuditFn` type
are gone.

## lgwks_ast 6.3.0 (minor: a new public item)

- `scan::test_only_spans` and `TestSpan` give the one rule for test code
  (ADR 0113, #1100).
- A clean parse no longer builds recovery spans for every node. On 145 files
  (2.17 MB), `rust_readers` p99 went from 5536 to 4895 µs (#1147).

## lgwks_deps 9.3.1, lgwks_macros 2.2.1, lgwks_auth 0.3.3 (patch)

- These three crates build on `lgwks_std` 7.0.0. None of them exposes a
  `lgwks_std` type in its public API.
- The `ci-local` lane `contract-drift` refuses a member that sets
  `default-features = false` on a workspace dependency that is on by default.
  Cargo 1.98 rejects that manifest.
