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

1. **One pool mechanism, two pools.** `app::pool` serves commands and all other effects. An app has a pool for each,
   so slow asks use up neither the threads nor the places a held request needs. `CommandLimits` sets the size of both.
2. **The effects of one tenant keep their order.** Those that are not commands run one at a time, in log order, and
   what became of them is folded in that order, a lost answer's refusal in its place. One tenant so takes one thread
   at most. An effect the host refuses unrun is heard of at once, ahead of those still out.

   **A command starts after the other effects returned in front of it in its message have ended,** as before, so audit
   then pay holds. While it waits it holds no thread, and a place among the waiting commands. Those have the two
   ceilings of `CommandLimits` to themselves, so a tenant allowed one of each can still pay after an audit. It takes a
   place of the command pool when its turn comes; if there is none it is answered `503` then, as at a full pool. Past
   its deadline it is not run. An effect in front of it refused for its cap or the budget does not hold it. One
   refused for room does: the command is answered `503` and not run, or a host under load would pay without the audit.
   A command with nothing in front of it runs beside whatever its tenant has out.
3. **Two orders are given up, because each is the stall itself.** A request can be served before the effects of the
   requests before it are answered. And a request's reply goes out before its own effects have run: a client can hear
   `202` before the approval it speaks of is parked, or `200` before a send that a kill then loses. A handler whose
   reply must say that something happened returns a command, which holds the request, and replies from its `on`
   handler.
4. **The worker never waits.** Past a ceiling the effect does not run, and its handler hears `Refused` naming
   `app.pool`. A command there answers `503`, as ADR 0025 says.
5. **An answer waits for room, then becomes a refusal.** A pool thread waits up to 1 s, ahead of new submissions, and
   each message the worker ends makes room for the answer that came first, so a long batch keeps none out. Then the
   handler hears `Refused` naming `app.mailbox`, and for an answer past 2 MiB, `app.answer`. In both cases the effect
   ran. The names follow `app.budget`, so a handler reads one kind of answer for all.
6. **A refusal cannot be refused for room.** One a pool makes, for a lost answer or a command it did not run, goes to
   the back of the mailbox, past its bound, and keeps its permit until the worker takes it. One the worker makes goes
   beside the mailbox, which the worker empties by eight after each message, and counts against its tenant. At 1,024
   the tenant's requests are answered `503`. At 4,096, which only a handler that answers a refusal with several more
   refused effects can reach, one is dropped with a warning, and counted.
7. **A panic stays on its pool thread.** It is caught there and answered `Unavailable`. The effect is never tried
   again, and the drop of the payload is caught too. No worker ends, so it no longer counts towards the 64 crashes of
   ADR 0053. A fault of the host's own, or of a trace subscriber, can end a pool thread. It passes its tenant's turn
   on first. `Outbox::cut_off` stays, for a fault of the host's own between taking an effect and handing it over.
8. **The mailboxes close first, then the workers are joined, then the pools close.** Closing a mailbox wakes a pool
   thread that waits on it. A closing pool answers its queued commands `503`, and one that waits for an effect once
   that ends. It runs every other effect it had taken, because nobody would learn that it did not. Answers then have
   no reader. They are counted as refused.
9. **A tenant with an effect out keeps its place in its shard,** as one with a command out does, until the answer or
   refusal is folded. A client told early of a lost answer does not end it.
10. **An app with neither a provider nor an approval store starts no effect pool.** Others pay its threads, 32 unless
   set.

## Alternatives rejected

- **One pool for both kinds.** Slow asks would hold commands past the deadline their clients wait for.
- **Effects of one message in order, messages beside each other.** A consumer that sends two notices from two requests
  could see them swapped, and one tenant could take every thread.
- **Holding a tenant's requests until its effects are answered.** It keeps the old order and the old stall, for one
  tenant.
- **A reply held until its request's effects have run.** It keeps the old meaning of a `200`, and makes every client
  wait on every notice. `Effect::Command` already says which effect a reply waits for.
- **A command beside the effects in front of it.** It could pay, answer and commit before its audit had run.
- **A place in the command pool from hand-over.** Four tenants with slow asks could take all 1,024, and every other
  tenant would hear `503` while the threads were idle.
- **A place in the effect pool while it waits.** A tenant allowed one effect has given it to the audit, so its payment
  would hear `503` every time.
- **Later answers sent down the refusals' lane, to keep them in order.** Nothing would bound their bytes there.
- **A larger mailbox.** It moves the size at which an answer is lost.
- **Queueing every answer whatever the mailbox holds.** The permits bound the count, but at 2 MiB each not the memory.
- **A new `EffectResult` variant.** More public surface for what `Refused` already says about the budget.
- **Threads started on demand.** Cheaper for an idle app, but a refused thread would then show up under load, not at
  start.

## Consequences

- **Breaking:** a client's answer no longer implies that the effects returned beside it have run, nor that an approval
  can be found by `Host::decide`. An app that relied on either returns a command after the effect, or as
  the effect, and replies from its `on` handler.
- A `Provider::dispatch` that waits an hour, for a timer or a person, holds its tenant's later effects, any command
  returned after it, and one thread. That command's deadline counts from hand-over, so it can lapse as it waits, and it
  keeps its place until its turn. So a command after an effect can hear `503` twice over: with too many waiting, and
  with no place at its turn. Slow effects of enough tenants can fill the pool of effects, and the places to wait.
- A client told `503` for a command must retry with its key: the effects in front of that command may have run, and
  they run again. The place to wait is free once the handler has heard, so a retry at once can meet a `503` again.
- Refusals from the pools can take a mailbox past its bound, by as many as the pools' permits. Until the worker has
  brought it below again, new requests hear `503`.
- What a message was refused is known to the worker that serves it. When a fault of the host's own ends that worker
  between a refusal for room and the command after it, the next worker does not know, and the command runs.
- A pool thread that a fault ends is not replaced while the host lives, and the effect it ran is not heard of.
- An app that set `command_limits` for its commands now has its other effects held to the same numbers. Both ceilings
  on those are at least 8, the most effects a message has, so a host with nothing out never refuses part of one.
- An effect's permit lasts until its answer is folded, so a slow worker makes the pool look fuller.
- A stuck worker with a full mailbox can hold every pool thread, for 1 s for each answer meant for it.
- A close waits for each call in progress, as it did on the workers.
- An instant answer now costs two thread hand-overs. `edge-load app-ask`, 64 connections, 64,000 posts, eight runs
  each in turn on a shared 4-core host, not a release build: median 107,600 posts a second before and 89,300 after,
  17% less. Decision 2's wait for a command and decision 5's room within a batch came after that run, which was not
  repeated.
- 1 s, 1,024 and 4,096 are estimates, not measurements. Not decided: limits of its own for the effect pool.
- The load #816 names is a row of the bench of #789, which this tree does not hold. A test runs it instead, without
  the delays, so it shows completion and no latency.

## Correspondence

Refines ADR 0025 decision 2 to all effects, and its decision 3 for them. Refines ADR 0053 decision 5 and the line of its
Verification that says an effect's provider counts as a crash: it ends no worker and counts no more. The `catch_unwind`
that section puts in the command pool is now in `app/pool.rs`, for both pools. Budgets stay as in ADR 0054.

## Verification

- `crates/lgwks-runtime/src/app/sim_effects.rs`, one simulation for each decision from 2 to 8 and 10, and the load run.
- `a_default_tenant_with_an_effect_out_keeps_its_place_until_it_is_answered` holds decision 9.
- `crates/lgwks-runtime/src/app/sim_effects_order.rs` holds the order of decisions 2 and 3, and the places a waiting
  command takes. It also holds room within a batch, a close behind an effect, a dying pool thread, and the place of a
  tenant whose answer was lost. `tests/it/app_approvals.rs` holds the approval a reply speaks of.
- `cell::mailbox::tests` holds the order of waiting answers, room within a batch and the owed lane.
- INV-APP-EFFECT-1 to INV-APP-EFFECT-5 and INV-APP-PANIC-1 in `crates/lgwks-runtime/src/rt/serve/INVARIANTS.md`.
