# ADR 0111: one bounded connection loop under every HTTP edge

Status: **accepted**, 2026-12-07.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01ENYPYjYMqe515RFtWHpyDu
Director answer: "Accept (Recommended)"

Stakeholders: the Director; larry (gateway), every Logic OS service that fronts on `lgwks_bot`.
Concerns: a slow or idle caller holds no slot past a named clock, and an edge never accepts past its descriptors.
Requirements: R10
Viewpoint: an edge at 10,000 req/s on 1-2 vCPU, with 10,000 sockets open and a slowloris among them.
Elements and relations: `lgwks_bot::rt::conn::{Gate, TcpEdge, Watched, Handle, mark, Counters}`;
`lgwks_std::process::raise_open_files`; `app/serve.rs`, `app/tls.rs`, `rt/serve.rs`, `rt/edge.rs`; epic #1019, leaf #1025.

## Context

Every edge called `axum::serve` on a bare `TcpListener` (#1199). axum gives hyper no timer, so no head, idle or body
clock ran. Nothing capped the open connections, so an accept past the descriptor limit failed with `EMFILE`. The soft
descriptor limit is 256 on macOS and 1,024 on most Linux hosts, so even the default count was never reachable.

## Frontier

- nginx: `client_header_timeout` 60 s, `client_body_timeout` 60 s between reads, `keepalive_timeout` 75 s.
- Go `net/http`: no head timeout and no connection cap by default.
- Envoy's edge guide: 10,000 connections per listener, idle 1 h.
- An AWS ALB idles at 60 s, so a backend must idle longer. Go and nginx set `TCP_NODELAY`.

## Decision

- Three clocks per connection run on the declared `Clock`. Head: 20 s from a request's first byte to its parsed head.
  Idle: 90 s with no byte either way between requests. Body stall: 30 s with no progress on a body read the handler
  waits on. 90 s is above our client pool's 30 s, an ALB's 60 s and nginx's 75 s.
- The IO keeps the head and idle clocks. A layer on every router (`mark`) marks the head parsed and the answer
  ready, and reads the body under the stall clock. Timers re-arm lazily, so a busy connection arms none per request.
- `raise_open_files` raises the soft limit to the hard limit; on `EINVAL` it halves the step, at most 20 times. 256
  descriptors stay in reserve. The cap is `min(10,000, soft - 256)`, logged. Windows keeps 10,000.
- The connection permit is taken before the TCP accept, so a full edge leaves the rest in the kernel's backlog. On
  TLS it travels through the handshake; at most 1,024 handshakes run at once, each within 10 s.
- `rt::serve`'s `drain_grace` is its connection drain. The world edge keeps `drive` joined beside the loop.
- `TCP_NODELAY` is on for every stream. `Counters` hold open, accepted, the cap and closes by head, idle, body or
  drain; each edge logs them when it ends.

## Alternatives rejected

- hyper's `header_read_timeout` alone: it counts idle time as head time, so keep-alive and slowloris share one number.

## Consequences

A caller that trickles a head, idles past 90 s or stalls a body is closed and counted. A handler that never reads its
body is not on the stall clock. The decision reverses if `edge-load` is more than 5% below `axum::serve` on req/s or p99.

## Correspondence

Keeps ADR 0107: TLS sessions still handshake beside the accept loop, at most 1,024 at once, each within 10 s. Keeps
ADR 0056: `rt::serve`'s drain still joins or aborts every admitted run within `drain_grace`.

## Verification

- `rt::conn::sim_conn`: 2,048 seeded runs of 64 events (advances, client bytes, server writes, heads, answers) on a
  virtual clock against a model of these clocks, with the closes counted by reason. Also a slowloris at one byte
  per 10 s, the cap and its release, a drained close, and a body stalled 30 s.
- `process::open_files::sim_open_files`: 4,096 seeded limits against a model of the step-down;
  `tests/it/sim_open_files.rs` raises the real limit twice and gets the same answer.
- The TLS, app, serve and world-edge tests all run through the gate.
