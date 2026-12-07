# ADR 0107: the app edge serves TLS in process and holds each tenant to its own limits

Status: **accepted**, 2026-12-06.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01T9ho11f6gxLfhohFDyTaFj
Director answer: "Fix it properly"

Stakeholders: the Director; larry (larry#210: no plaintext off loopback); every service served through `lgwks_bot::app`.
Concerns: no plaintext on a public bind; one bursting tenant must not take the edge from its neighbours.
Requirements: R4, R10
Viewpoint: an operator who binds a public port and serves many tenants from one process.
Elements and relations: `lgwks_bot::app::{App::serve_tls, Tls, TlsRefusal, EdgeLimits, App::limits, App::tenant_limits}`;
`app/tls.rs`, `app/limits.rs`, `app/serve.rs`; `lgwks_deps` feature `edge-tls`; ADR 0095 (one exit for every answer).

## Context

`App::serve` spoke plaintext only, and larry refused a public bind unless `LARRY_SERVE_PLAINTEXT=1`. The register's
note sent TLS to an OS reverse proxy. Every tenant shared one set of bounds: a 1 MiB body and the mailbox, with no rate
and no cap on requests in flight, so one tenant could fill the edge for all of them (#1042).

## Decision

`App::serve_tls(listener, &Tls, &stop)` terminates TLS 1.3 and 1.2 in process. It runs on rustls and ring, the
estate's one provider, through tokio-rustls. `Tls::from_pem` checks the chain and key before anything binds, and a missing part, a bad
part or a key that is not the leaf's own is a typed `TlsRefusal`. Handshakes run on an owned set beside the accept loop,
at most 1,024 at once and each within 10 seconds; at the cap the loop stops accepting and the backlog queues the rest.

`App::limits(EdgeLimits, Clock)` and `App::tenant_limits(fn)` set a tenant's body bytes, requests in flight and a
token-bucket rate. The gate runs after authentication and before the body read. Past the rate is `429`, past the cap is
`503`, both with `Retry-After`, and past the body ceiling is `413`. The bucket counts milli-tokens on the injected
clock, so a replay gives the same verdicts. The defaults are today's, and with them the gate keeps no state.

## Alternatives rejected

- A reverse proxy (nginx, Caddy). It is a second process to deploy and watch, keys and requests cross loopback in
  plaintext, and the edge cannot tie a session to a tenant.
- Limits in the cell, after the mailbox. A refused request would already hold a queue slot and its body.

## Consequences

`tls` is a default-off feature of `lgwks_bot`; it adds tokio-rustls, 2 crates over `edge`. Measured on one Linux box,
release, 64 connections and 128,000 posts over 64 tenants, three passes each: TLS answered every post at 41,241 to 46,533
req/s and p99 3.99 to 4.31 ms, with a peak server RSS of 12.1 to 12.5 MiB. Plaintext gave 44,618 to 50,959 req/s, p99 3.72
to 3.97 ms and 10.7 to 10.9 MiB. The decision reverses if TLS costs more than a quarter of plaintext's throughput.

## Correspondence

Keeps ADR 0095: every refusal leaves through the edge's one exit. Retires the `tokio-rustls` deferral of #728.

## Verification

`sim_tls_*` (refusals by name, a session served like plain HTTP, plaintext refused, 64 silent callers hold no one)
and `sim_limits_*` (429, 413, 503, refused limits, a seeded token-bucket model): INV-BOT-EDGE-TLS-1, INV-BOT-EDGE-LIMITS-1.
