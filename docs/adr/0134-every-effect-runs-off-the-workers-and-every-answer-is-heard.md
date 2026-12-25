# ADR 0134: every effect runs off the workers, and every answer is heard

Status: **proposed**, 2026-12-25, for #816 under #1270.

Stakeholders: the Director; authors of apps on `lgwks_runtime::app`; authors of a `Provider`; its maintainers.
Concerns: one tenant's slow call stalls its neighbours; an answer is lost and its handler waits for ever; the order a
consumer relies on; a close that never ends; an effect that runs twice.
Requirements: R9, R10
Viewpoint: the effect viewpoint of ADR 0025, which maps an effect to the thread that serves it and the answer it hears.
Elements and relations: `app::pool` (threads, queue, ceilings, turns), `app::answers` (feeds, waits, refuses, counts),
`AppRunner` (checks and hands over), the mailbox and its owed lane, `HostCounts`; `Provider::dispatch` runs on a pool.

## Context

`AppRunner` called `Provider::dispatch` on the cell worker for every effect but a command, so an outside call of 40 ms
held each tenant of that worker for 40 ms. An answer that met a full mailbox, or was past 2 MiB, was dropped with a
debug line, and its `on` handler never ran. ADR 0025 had already put commands on a bounded pool.

## Decision

1. **One pool mechanism, two pools.** `app::pool` serves commands and all other effects. An app has a pool for each, so
   slow asks cannot use up the threads a held request needs. `CommandLimits` sets the size of both.
2. **The effects of one tenant keep their order.** Those that are not commands run one at a time, in log order, and
   their answers are folded in that order. One tenant so takes one thread at most. Commands stay concurrent, as before.
3. **A request does not wait for the effects before it.** That order is given up: it is the stall itself. A handler that
   needs it returns a command, which holds the request.
4. **The worker never waits.** Past a ceiling the effect does not run, and its handler hears `Refused` naming `app.pool`.
   A command there answers `503`, as ADR 0025 says.
5. **An answer waits for room, then becomes a refusal.** A pool thread waits up to 1 s, ahead of new submissions. After
   that the handler hears `Refused` naming `app.mailbox`, and for an answer past 2 MiB, `app.answer`. In both cases the
   effect ran. The names follow `app.budget`, so a handler reads one kind of answer for all.
6. **A refusal cannot be refused for room.** It goes on a lane beside the mailbox, which the worker empties by eight
   after each message. A refusal from a pool keeps the permit of its effect until the worker takes it. One the worker
   makes counts against its tenant. At 1,024 the tenant's requests are answered `503`. At 4,096, which only a handler
   that answers a refusal with several more refused effects can reach, one is dropped with a warning, and counted.
7. **A panic stays on its pool thread.** It is caught there and answered `Unavailable`. The effect is never tried again,
   and the drop of the payload is caught too. No worker ends, so it no longer counts towards the 64 crashes of ADR 0053.
   `Outbox::cut_off` stays, for a fault of the host's own between taking an effect and handing it over.
8. **The mailboxes close first, then the workers are joined, then the pools close.** Closing a mailbox wakes a pool
   thread that waits on it. A closing pool answers its queued commands `503` and runs every other effect it had taken,
   because nobody would learn that it did not. Answers then have no reader. They are counted as refused.
9. **A tenant with an effect out keeps its place in its shard,** as one with a command out does.
10. **An app with neither a provider nor an approval store starts no effect pool.** Others pay its threads, 32 unless set.

## Alternatives rejected

- **One pool for both kinds.** Slow asks would hold commands past the deadline their clients wait for.
- **Effects of one message in order, messages beside each other.** A consumer that sends two notices from two requests
  could see them swapped, and one tenant could take every thread.
- **Holding a tenant's requests until its effects are answered.** It keeps the old order and the old stall, for one tenant.
- **A larger mailbox.** It moves the size at which an answer is lost.
- **Queueing every answer whatever the mailbox holds.** The permits bound the count, but at 2 MiB each not the memory.
- **A new `EffectResult` variant.** More public surface for what `Refused` already says about the budget.
- **Threads started on demand.** Cheaper for an idle app, but a refused thread would then show up under load, not at start.

## Consequences

- A `Provider::dispatch` that waits an hour, for a timer or a person, holds its tenant's later effects and one thread.
- An app that set `command_limits` for its commands now has its other effects held to the same numbers.
- An effect's permit lasts until its answer is folded, so a slow worker makes the pool look fuller.
- A stuck worker with a full mailbox can hold every pool thread, for 1 s for each answer meant for it.
- A close waits for each call in progress, as it did on the workers.
- An instant answer now costs two thread hand-overs. `edge-load app-ask`, 64 connections, 64,000 posts, eight runs each in
  turn on a shared 4-core host, not a release build: median 107,600 posts a second before and 89,300 after, 17% less.
- 1 s, 1,024 and 4,096 are estimates, not measurements. Not decided: limits of its own for the effect pool.
- The load #816 names is a row of the bench of #789, which this tree does not hold. A test runs it instead, without the
  delays, so it shows completion and no latency.

## Correspondence

Refines ADR 0025 decision 2 to all effects, and its decision 3 for them. Refines ADR 0053 decision 5: a provider's panic
ends no worker, and the pool that catches it is now `app/pool.rs`. Budgets stay as in ADR 0054.

## Verification

- `crates/lgwks-runtime/src/app/sim_effects.rs`, one simulation for each decision from 2 to 8 and 10, and the load run.
- `a_default_tenant_with_an_effect_out_keeps_its_place_until_it_is_answered` holds decision 9.
- `cell::mailbox::tests` holds the rank of a waiting answer and the owed lane.
- INV-APP-EFFECT-1 to INV-APP-EFFECT-3 and INV-APP-PANIC-1 in `crates/lgwks-runtime/src/rt/serve/INVARIANTS.md`.
