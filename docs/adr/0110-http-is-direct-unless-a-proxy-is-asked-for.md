# ADR 0110: lgwks_std::http is direct unless a proxy is asked for

Status: **accepted**, 2026-12-07.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01ENYPYjYMqe515RFtWHpyDu
Director answer: "Accept (Recommended)"

Stakeholders: the Director; larry (gateway calls), logical-DB, secure-authority; every bot that fetches the internet.
Concerns: a bearer token or body never leaves through a proxy the process inherited and nobody chose.
Requirements: R10
Viewpoint: a service on a host whose shell exports `HTTPS_PROXY`, calling a neighbour on a private address.
Elements and relations: `lgwks_std::http::{Options::proxy, Proxy, Client, Error::ProxyBypassesAddressRule}`;
`http/exchange.rs` `agent_for`, `http/pool.rs` `Client::exchange`; ADR 0094 (address rule); epic #987.

## Context

ureq reads `ALL_PROXY`, `HTTPS_PROXY` and `HTTP_PROXY` when an agent is built, unless an address rule is set (ADR
0094 turns it off then). So a call to a neighbour on RFC 1918, ULA, `100.64/10`, an internal name or an `/etc/hosts`
alias goes through whatever proxy the shell exported, with its `Authorization` header (#1169). The rest of `http` reads
no ambient setting: `tls.rs` ignores `SSL_CERT_FILE`, and `lgwks_bot::domain::net` opts in at its own layer.

## Frontier

- Node `fetch` (undici) and Java `HttpClient` go direct unless a proxy is set in code.
- Go and curl honour the variables. Go never proxies loopback, hardcoded (golang#51416 disputes it).
- ureq 3.5 honours them with no loopback rule, picks one variable for every scheme (ureq#1134), has no CIDR in
  `no_proxy`, and holds its proxy per agent.

## Decision

- `Options::proxy(Proxy)` is stored as `Option<Proxy>` and merged like the address rule: a per-call `Options` without
  one keeps the client's, so a per-call header can never turn a proxy back on.
- Unset is `Proxy::Off`: no ambient variable is read.
- `Proxy::Environment` is scheme-aware: `HTTPS_PROXY` for https, `HTTP_PROXY` for http, `ALL_PROXY` after either, upper
  case before lower; `NO_PROXY` is honoured. A malformed proxy URL is a refusal, never a silent direct call.
- Its loopback seatbelt is judged on every hop, redirects included, on the canonical address: `localhost`,
  `*.localhost` and their trailing-dot forms, `127/8`, `::1`, `::ffff:127.0.0.0/104`, `0.0.0.0` and `[::]` go direct.
- A `Client` keeps one agent per route (direct, http proxy, https proxy), built with the `Client`, so keep-alive holds.
- `Environment` beside an address rule or a lookup is refused when the `Client` or exchange is built
  (`Error::ProxyBypassesAddressRule`): a proxy resolves the target, so the rule could not judge it.
- Egress sites opt in: `lgwks_bot::domain::net` and `lgwks_bot::script::fetch`.
- Each hop logs `direct` or the proxy's host, never its credentials.
- The default changes behaviour, so this ships in lgwks_std 6.0.0.

## Alternatives rejected

- The environment by default with a loopback carve-out (the first draft). RFC 1918, Tailscale and internal names
  still leak, and the carve-out is the only fence.

## Consequences

A consumer that relied on an exported proxy for outbound calls adds `.proxy(Proxy::Environment)` at its egress builder.
The decision reverses if an estate egress site cannot opt in without a second `Options`.

## Correspondence

Keeps ADR 0094: an address rule still turns every proxy off, and now refuses an explicit one.

## Verification

- `http::proxy::sim_proxy` checks 256 seeded environments against a model of this decision: scheme choice, case
  order, `NO_PROXY` and the seatbelt. It also covers every loopback form and its near misses, no variable read when
  `Off`, and the per-call merge. A malformed proxy is refused without echoing it, and a real `CONNECT` tunnel runs
  through a loopback proxy.
- `tests/it/sim_http_proxy.rs`: `Off` by default, and the refusal beside 64 seeded address rules.
- `sim_http_address::sim::the_environment_proxy_is_used_only_when_asked`: in a child process whose real
  `HTTP_PROXY` names a silent proxy, a ruled call and a default call reach the origin; only `Environment` reaches it.
- The redirect hop is judged by the same `Routes::agent_for_hop` call the first hop is, in `walk_with`.
