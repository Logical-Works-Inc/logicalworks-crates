# ADR 0119: the UUIDv7 generator and the blocking pool are values the caller owns

Status: **accepted**, 2026-12-09.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_01Jqv4VRPGUZbHwdg3XbAjRB
Director answer: "Accept (Recommended)"

Stakeholders: every caller of `Uuid::new_v7`, `Uuid::now_v7`, `spawn_blocking`, `try_spawn_blocking`,
`configure_blocking_pool` and `shutdown_blocking_pool`; `lgwks_bot`'s runtime and domains; #946, which cannot land
while either static stands; logical_ci#251.
Concerns: process-global mutable state shared by every tenant and identity.
Requirements: R10
Viewpoint: a host running many tenants in one process, each of which must own its ceilings and its order.
Elements and relations: `lgwks_std::id::V7Generator`; `lgwks_std::task::BlockingPool`; `id/v7.rs`; `task.rs`;
`task/blocking.rs`; ADR 0010; ADR 0030; ADR 0120; #1248.

## Context

`lgwks_std` kept two process-global owners: `static SHARED: Mutex<V7Generator>` behind `Uuid::new_v7` and
`Uuid::now_v7`, and `static POOL: OnceLock<Arc<Pool>>` behind the free blocking-pool functions. Every tenant in a
process shared one v7 clamp and one blocking ceiling, one tenant's burst queued behind another's, and a shutdown
closed the pool for everyone. The commit guard refuses both (`multi-tenant/process-global-state`), and #946's
widened `unlogged-err-return` rule has to touch both files.

## Decision

- `V7Generator` is public and caller-owned. Its state (the last stamp and counter, and the carried random tail)
  sits behind its own lock. `V7Generator::new_v7(&self)` and `V7Generator::now_v7(&self)` carry the rules of the
  removed `Uuid::new_v7` and `Uuid::now_v7` unchanged: RFC 9562 section 6.2 method 1, strictly increasing per
  generator (INV-ID-2), and `now_v7` never refuses (INV-ID-4).
- `BlockingPool` is public and caller-owned, like a tokio `Runtime`. `BlockingPool::new()` uses the default
  ceiling of 512 threads and `BlockingPool::with_threads(n)` fixes another. Its methods `spawn_blocking`,
  `try_spawn_blocking` and `shutdown` replace the free functions, and `configure_blocking_pool` goes, because the
  ceiling is now fixed when the pool is built. A clone shares one pool.
- `lgwks_bot` holds one of each per runtime and hands the pool to the domains that block.
- `lgwks_std` takes a major version, and `lgwks_bot` follows in the same release.

## Alternatives rejected

- **Keep the statics.** That needs a guard exception, which is the Director's alone, and keeps tenants sharing one
  ceiling and one clamp.
- **A thread-local "current pool" behind the old free functions.** It keeps the call sites, but `spawn_blocking`
  with no pool entered would need a fallback, and that fallback is the process-global pool again.

## Consequences

- Order is promised per generator. Two generators may interleave: RFC 9562 section 6.2 promises monotonicity only
  within one generator, and a host that needs one order keeps one generator.
- Callers migrate by building the owner once and calling its method: `Uuid::new_v7()` becomes
  `generator.new_v7()` on a kept `V7Generator::new()`, `spawn_blocking(job)` becomes `pool.spawn_blocking(job)` on a
  kept `BlockingPool::new()`, and `configure_blocking_pool(n)` becomes `BlockingPool::with_threads(n)`.
- The static generator's lock covered two integer comparisons. The owned generator's lock is the same lock held in
  a value, so the work done per identifier does not change.

## Correspondence

Refines ADR 0010 (the clamped `now_v7`, now a method) and ADR 0030 (the blocking pool, now caller-owned). ADR 0120
lands with it, in the same major version. Unblocks #946's scan rule.

## Verification

- INV-ID-2 and INV-ID-4: `id::sim_v7`, `id::sim_v7_clamped`, `tests/it/sim_id_v7.rs`.
- INV-TASK-POOL-1: `two_pools_hold_their_own_ceilings_and_shutdowns`,
  `the_public_pool_journey_builds_drains_joins_and_then_refuses`.
- The commit guard's `multi-tenant/process-global-state` rule refuses a static owner coming back.

## What reverses it

A measured need for one order across generators in one process, which one shared `V7Generator` already gives.
