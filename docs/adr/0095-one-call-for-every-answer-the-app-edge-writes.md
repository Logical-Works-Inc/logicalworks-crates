# ADR 0095: one call for every answer the app edge writes

Status: **accepted**, 2026-11-29. Implements #1177.

Stakeholders: the Director; app authors on `lgwks_bot::app`; operators who log, count and time requests, `larry serve`
first (Logical-Works-Inc/larry#504).
Concerns: a host blind to the answers the edge writes itself; an observer that slows or takes down the edge; a secret or
a caller's own words reaching a log or a metric label.
Requirements: INV-OBSERVE-1.
Viewpoint: the request viewpoint, following one request from its head to the answer written.
Elements and relations: `App::observe`, `App::observe_clock` and `Answered` in `app::observe`; the one exit of
`app::serve::ingress`; the cell mailbox's counted take.

## Context

A host's code ran in two places for a request: its authenticator and a matched route handler. The edge writes `400`,
`401`, `404`, `405`, `413`, `431`, `503`, `504` and the probe itself, so a host could write no access line, count no
status and time no answer.

## Decision

1. The edge handler has one exit. With an observer, it makes an owned record there and queues it without waiting.
2. One thread per serve calls the observer. The observer cannot see or change the response.
3. The queue is the cell `Mailbox`, bounded at 4,096. A push past it is counted, and the next call reads the count as
   `Answered::missed`. Calls plus every `missed` is the count of answers.
4. Each call runs under a thread that a panic may end; its owner joins it and starts another.
5. `Answered` names the method from a closed set, the registered route path, the status, the body bytes and the time on
   the app's observe clock. The tenant and principal appear only once the edge admitted the request.
6. `App::serve` closes the queue and joins the thread, so every waiting answer is heard before it returns.
7. An app with no observer starts no thread, reads no clock and allocates nothing more.

## Alternatives rejected

- **Call the observer on the driver.** A panic there drops the connection and loses the answer. Containing it needs
  `catch_unwind`, which this estate bans as a panic synonym. A slow call would hold a driver worker.
- **Block the edge when the queue is full.** A slow observer would then stall every tenant.
- **Hand over the raw path or headers.** A key or a tenant's data would reach logs and metric labels.
- **A task per answer.** Unbounded under a slow observer, and its order is lost.

## Consequences

- An observer slower than the load loses calls. It learns how many, and no answer waits for it.
- An observer that never returns holds the return of `App::serve`, as a command service that never returns does.
- Nothing is heard for a request the app never answered: a head the HTTP layer refused itself, a connection whose
  authenticator panicked, or a caller that left while its request was held.
- A tenant name from an unauthenticated refusal is not reported.
- `ADR 0020`'s uncounted probes are now countable on an app.
- A build with `panic = "abort"` ends the process on an observer's panic, as on any panic. No thread can stop that.
- With an observer, each answer wakes one thread. Over 30 paired rounds of 10,000 sequential requests on x86_64, the
  median p50 went from 80.5 µs to 89 µs. With none it was 79 µs against 79.5 µs on the base commit.

## Correspondence

Sits on the edge of ADR 0020 and ADR 0025.

## Verification

`tests/it/sim_app_edge/sim_observe.rs` drives a socket through each edge status. `app::sim_observe` runs a thousand
seeded callers of 64 tenants at once, a panicking observer and a stuck one. `examples/app_observe_cost.rs` times the
serve path with and without an observer.
