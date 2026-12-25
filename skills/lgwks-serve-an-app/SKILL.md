---
name: lgwks-serve-an-app
description: Use when exposing a lgwks_runtime flow or per-tenant app over HTTP, scaffolding a one-file app, or reading what lgwks new, check, expand or run print. Covers serve and route, the App builder, tenancy at the edge, budgets, authentication and the refusals before it serves.
---

# Serving an app

The edge is feature `edge`, off by default. A serving app needs `script` and `edge`, as the scaffold writes.

## The one-file path

`cargo install lgwks_deps` gives the commands below. `lgwks new` writes a manifest that pins `lgwks_runtime` and `lgwks_std` exactly, and `app.rs`, one `script!` block that serves an echo route on `PORT`, else 9000. It refuses a non-empty directory.

| Command | Does | Exit |
|---|---|---|
| `lgwks new <name>` | Scaffold the two files | 0, or 2 |
| `lgwks check [file]` | Parse and admit the file without building | 0 OK, 2 refused |
| `lgwks expand [file]` | Print the Rust the `script!` block compiles to | 0, or 2 |
| `lgwks run [file]` | Build and serve, printing build times | 0, or 2 |

Every command takes `--json`. A refusal has `location` (`line:col`), `kind` (`unknown-word`, `bound-exceeded` or `malformed`), `message` and `suggestion`, the nearest word of the vocabulary. A file holds one `script!` block.

## The `serve` word

```text
flow drafts() -> u16:
    let served = serve on port from env PORT, at most 1000 runs in flight:
        route POST (body: DraftRequest) -> Draft:
            give back draft_reply(body).await?
    give back served.port()
```
The route line also names its path after the method (`docs/script-lexicon-5.md`). The `at most N runs in flight` ceiling is required and lies in `1..=65536`.

- Two tenants on one route never read each other's state.
- Past the ceiling the edge answers 503 with Retry-After and queues nothing. A body that does not decode is 400.
- A retry with the same idempotency key returns the first result and never runs the body twice.
- A served flow arms `SIGTERM` and `SIGINT` before it binds, and either drains the serve (ADR 0078).

## The `App` builder

Use it when a tenant's state is a plain value and a handler is a pure transition: `Fn(&mut S, Input) -> Vec<Effect>`, synchronous, with no await, no lock and no I/O.

```text
use lgwks_runtime::app::{App, Effect, Method, Principal, RequestHeaders};

let app = App::new("whoami")
    .state::<u64>()
    .authenticate(|tenant: &str, headers: &RequestHeaders<'_>| {
        let key = headers.bearer()?;
        if key == format!("key-{tenant}") {
            Principal::new(tenant)
        } else {
            None
        }
    })
    .route_as(Method::GET, "me", |_: &mut u64, who: &Principal, (): ()| {
        vec![Effect::reply(200, who.as_str().as_bytes().to_vec())]
    });
assert!(app.check().is_ok());
```
This is the doctest on `App::route_as` in `crates/lgwks-runtime/src/app.rs`. `app.serve(listener, &stop)` checks again and serves until the `EdgeStop`.

| Builder call | Effect |
|---|---|
| `route(method, path, handler)` | Body decoded as JSON `T`; one not sent as `application/json` or `+json` is 415; `GET` and `POST` only. A `GET` route answers `HEAD`, a verb the path does not take is 405 with `Allow`, an unknown path 404 |
| `route_as` and `authenticate` | A refusal is 401 with nothing read or queued; a head past 64 headers or 16 KiB is 431 |
| `on(tag, handler)` | Takes the answer to an effect the handler asked for |
| `grant(cap)` and `provider(p)` | An effect whose cap is not granted is answered `Refused` and never reaches the provider. `Provider::dispatch` runs on a pool off the workers, one effect of a tenant at a time and in order |
| `budget(BudgetLimits::new(units, window, tenants), clock)` | A unit allowance per tenant per window; one past it is `Refused` |
| `approvals(store)` | Parks `AwaitApproval` through the same store a flow's approval uses, once the provider has left it open: after the reply, before the `on` handler hears |
| `command_limits(limits)` | Bounds `Effect::Command` on its own pool, and every other effect on another of the same size |
| `observe(f)` and `observe_clock(c)` | One call per answer the edge writes, refusals included, on a thread of its own |
| `limits(EdgeLimits, clock)` | Every tenant's body bytes, in-flight cap and token-bucket rate: past the rate is 429 and past the cap 503, both with Retry-After, past the body 413, before the body is read (ADR 0107) |
| `tenant_limits(f)` | A tenant's own `EdgeLimits`, asked once on its first request; limits that admit nothing serve `limits` instead |

## TLS

Feature `tls` adds `app.serve_tls(listener, &tls, &stop)`. Use `Tls::from_pem(chain, key)?` to build `tls`. It refuses a chain with no certificate, a bad certificate, a missing or bad key, or a key that is not the leaf's own, and names the part as a `TlsRefusal` before anything binds. TLS 1.3 and 1.2 end in the process, with no reverse proxy. Handshakes run beside the accept loop, at most 1,024 at once and each within 10 seconds.

A request names its tenant in its path, as `t/{tenant}/{rest}` under a leading slash, and the health route names none and is answered by the edge itself. Each tenant owns its own state.

## What `check` refuses before it serves

- A name outside 1..=64 bytes, more than 256 routes or handlers, or a path past 256 bytes. Two routes on one verb and path.
- A handler that returns an effect whose cap was not granted, or a `route_as` with no authenticator.
- A budget with no window or tenants, an in-flight cap of 0, a rate with no refill or burst, a body past 64 MiB.

A plan from a model, at most 64 KiB, goes through `App::from_plan` and the same check.

## Traps

- A handler that blocks stalls its tenant's worker. Put slow work behind an effect and a `Provider`, which may block (ADR 0134).
- A request can be served before the effects of the last one are answered, and its reply goes out before its own effects run. A `200` beside a `Send` does not say it was sent, and an approval may not be there to decide when the client hears. When the reply must mean that it happened, return an `Effect::Command` with no reply, and reply from its `on` handler.
- A command starts after the other effects in front of it in the same `Vec` have ended, and does not run if one of them found no room (`app.pool`). A refusal for a cap or the budget does not stop it, though it spends from the same budget, so when the payment must not happen without the audit, return it from the audit's `on` handler. Its deadline runs while it waits. With too many commands waiting, or no room in the command pool at its turn, it is answered `503`; the effects in front of it may have run, and run again on a retry.
- `Refused` names why. After `app.mailbox` or `app.answer` the effect ran and only its answer is lost, so asking again acts twice. After any other name it did not run.
- Handlers run once per message and a client may retry, so a command honours the idempotency key in its body (ADR 0025).
- `authenticate` compares secrets however its author writes it, so compare a digest.
- One transition dispatches at most 8 effects and the rest are dropped and logged.

## Before you say done

- [ ] `lgwks check` prints OK, and `app.check()` is `Ok`.
- [ ] A test sends the same key twice and the body ran once.
- [ ] A test with two tenants on one route proves neither sees the other.
