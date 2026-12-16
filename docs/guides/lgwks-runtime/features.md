# lgwks_runtime features

Every feature here is declared in `crates/lgwks-runtime/Cargo.toml`. Read the
section that matches the build you want, because two of these features have a
consequence the name does not carry.

## Defaults

```toml
default = ["script", "ecs", "trace", "wire", "ron"]
script = ["rt", "time", "sync", "macros", "dep:lgwks_ast", "lgwks_ast/script", "lgwks_deps/script", "wire", "ecs"]
```
That is the `cargo add lgwks_runtime` build: `script!`, the four driver features it
stands on, the ECS substrate and the encodings the journal persists through. It
pulls tokio through the `lgwks_deps` storefront, and `lgwks_deps` is the only
crate in the workspace that authors a `tokio` edge. The set is the portable
boundary: `wasm32-wasip1` builds exactly these defaults (ADR 0003).

## The full table

| Feature | Requires | Adds |
|---|---|---|
| `rt` | | `rt::runtime` (`Runtime`, `Builder`, `Handle`, `block_on`), `rt::task` |
| `time` | `rt` | `rt::time`: `sleep`, `sleep_until`, `timeout`, `timeout_at`, `interval`, `Instant`, `Elapsed` |
| `sync` | `rt`, `time` | `rt::sync`: `CancellationToken`, `mpsc`, `oneshot`, `broadcast`, `watch`, `Mutex`, `RwLock`, `Semaphore`, `Notify`, `Barrier`, `OnceCell`; and `rt::supervise` |
| `macros` | `rt` | the `join!`, `select!`, and `try_join!` re-exports at the crate root |
| `io` | `rt` | `rt::io`: `AsyncRead`, `AsyncWrite`, `AsyncBufRead`, `BufReader`, `BufWriter`, `duplex`, `copy` |
| `net` | `io` | `rt::net`: `TcpListener`, `TcpStream`, `UdpSocket`, `lookup_host` |
| `process` | `io`, `sync` | `rt::process`: `ProcessSpec` describes a child, with `StdioPolicy::Capture` for a bounded stream. Run one with `Supervisor::spawn_process` (reported later) or `Supervisor::run_process` (returns its `ProcessRun`). They are the only ways: `Child` and its pipes are not exported |
| `fs` | `io` | `rt::fs`: an async filesystem, a blocking-threadpool wrapper |
| `edge` | `net`, `script` | `rt::edge`: the HTTP edge, axum on the driver, every request answered by a `RequestFeed` from its own tenant's state (ADR 0006 R4), and the world driven beside it on its wakes and `Every` deadlines (R5); the `edge-load` binary |
| `tls` | `edge` | `App::serve_tls` and `Tls::from_pem`: TLS 1.2 and 1.3 terminated in process on rustls and ring, handshakes on an owned set (ADR 0107); the `edge-load` modes `app-tls` and `hit-tls`. Off by default |
| `signal` | `rt` | `rt::signal`: OS signal streams. Compiled only on `unix` or `windows` (`crates/lgwks-runtime/src/rt.rs:142`) |
| `ephemeral` | | `EffectScope::ephemeral()`, `RunId::mint()`, `EnvironmentId::mint()`. Host-only: minting needs OS entropy, and `lgwks_std::random` is linux/macOS/windows only. Off by default for the same reason `signal` is: the default set is built for `wasm32-wasip1` |
| `script` | `rt`, `time`, `sync`, `macros`, `wire`, `ecs` | `script!`, `try_join!` and the `script` module, the supported interface; reads flows through `lgwks_ast`'s `script` reader. On by default |
| `ecs` | `wire` | the tick substrate, `Bot` and the four verbs; the bot owns its tick state and compiles no third-party ECS (W3, #1003). On by default |
| `trace` | | `lgwks_std::trace` without its installer. On by default |
| `wire` | | the wire encoding the journal, the tenant store and the effect keys persist through. On by default |
| `ron` | | the RON notation `FlowSpec` reads. On by default |
| `inspect` | | structural code inspection through `lgwks_ast` (every grammar) |
| `profile` | `ecs` | the per-stage profiler |
| `legacy` | | the `lgwks_std` legacy format codecs |
| `testing` | `script`, `ephemeral` | the run-store conformance suite a caller runs against their own store |
| `sealed` | `script` | journal and run-store records sealed at rest, each under its own data key (#785) |
| `full` | | every feature above |

The module gates are in `crates/lgwks-runtime/src/rt.rs:123`. `rt::supervise` and
`rt::sync` are both behind `sync`, so disabling `sync` removes the supervisor as
well as the channels.

## `--no-default-features` is the process-only build

It removes tokio, every `rt` driver, `script!`, the tick substrate and the encodings, so
a consumer that only supervises processes never compiles them (#687,
[ADR 0007](../../adr/0007-process-only-defaults.md)). It is a narrow build, not
the supported surface.

Every build keeps `lgwks_std` with `json`, `hash`, `trace` and `random`: JSON for
the documents, BLAKE3 for the content identities and the tracing facade for the
diagnostics. `net` adds `lgwks_std/http`, so no TLS stack is compiled without it.

## `io` is not implied by `rt`

A consumer reading from a pipe or a file needs `AsyncRead` without a socket
layer, so `io` is its own feature. `net`, `process`, and `fs` each require `io`
rather than the reverse. Selecting `rt` alone gives you `JoinSet`,
`join_all_bounded` (with `sync`) and `block_on`. It gives no reader or writer traits.
`process` additionally requires `sync`, because `Command` describes a child and
`Supervisor::spawn_process` is what runs it: a `process` build without `sync`
would ship the description with its only remaining runner being `Command::spawn`,
which this workspace bans.

## Limits by feature

**`rt` is not a scheduler with realtime guarantees.** `crates/lgwks-runtime/src/rt.rs:86`
states the bound: future completion order across worker threads is not
deterministic, and only the result order of `join_all_bounded` is.

**Worker-thread count is bounded.** `rt::runtime::MAX_WORKER_THREADS` is 1024,
and `Builder::worker_threads` rejects a count above it with an error rather than
clamping silently (`crates/lgwks-runtime/src/rt/runtime.rs:215`).

**WASM has one thread.** On `target_family = "wasm"` the runtime is built with
`new_current_thread`, and `Builder::worker_threads(Some(_))` returns
`io::ErrorKind::Unsupported` (`crates/lgwks-runtime/src/rt/runtime.rs:212`).

**Signals need an OS.** `rt::signal` compiles only where `unix` or
`windows` holds, so a `full` build on another target silently lacks it.

## Features on the storefront side

`lgwks_runtime`'s tokio edge is a storefront feature on `lgwks_deps`, not a
dependency it declares itself. If you need raw tokio without the bot facade, the
[deps guide](../lgwks-deps/index.md) covers the `tokio*` features and the
`default-features = false` step that keeps the gate tool's Rust parser out of
your runtime graph.
