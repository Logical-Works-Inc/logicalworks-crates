# lgwks_runtime

**Workflow orchestration and durable execution for Rust: indented `script!` flows with bounds the macro enforces, shared retry budgets, values a resume reads back, and admission gates for AI agent plans.**

Pages of this README: [overview](README.md) · [execution model](README-execution.md) · [failure](README-failure.md) · [authority, domains and specs](README-authority.md) · [script!](README-script.md) · [async runtime](README-runtime.md) · [supervision](README-supervision.md)

[![crates.io](https://img.shields.io/crates/v/lgwks_runtime.svg)](https://crates.io/crates/lgwks_runtime)
[![docs.rs](https://img.shields.io/docsrs/lgwks_runtime)](https://docs.rs/lgwks_runtime)

Install via Cargo:
```sh
cargo add lgwks_runtime
```

## Why lgwks_runtime

Raw Tokio leaves `select!`, semaphore permits and retry loops to you. Each can leak a future, strand a task or storm a backend. A distributed workflow engine such as Temporal adds durability, but you operate its servers and keep its event-history replay compatible across versions.

`lgwks_runtime` runs durable orchestration inside your Rust process, with no external server.

## What the blocks rule out

| Block | What it rules out |
|---|---|
| `each x in xs:` | Unbounded fan-out and leaks: concurrency is bounded, and a failed item aborts its siblings. |
| `within 2s:` | Silent hangs: a deadline on the scope's clock, with cancellation down the tree. |
| `retry up to 3 times, waiting 100ms:` | Retry storms: one attempt budget with jitter, and permanent errors never retry. |
| `together:` | Unstructured concurrency: structured branches in place of `tokio::spawn`. |
| `step name:` | Anonymous failures: a named scope with its own key and error location. |
| `remember name:` | Lost work on a crash: the block runs once per run, and a resume reads its value back. |
| `ready x from (readiness) within 30s:` | Sleep-based readiness guesses: a readiness signal in place of a sleep loop. |
| `admit from model through (gate):` | Untrusted model output: it cannot run until the gate admits it. |

The [comparison with Temporal and raw Tokio](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/comparison-vs-temporal-tokio.md) has the detail.

## Quickstart

A complete program, the one `published-consumer` builds from crates.io:
```rust
use lgwks_runtime::script::{FlowError, Scope, Tenant};

lgwks_runtime::script! {
    /// Square every number, as many at once as the machine sustains; each
    /// attempt gets a second and a failure worth retrying is retried under
    /// the same key.
    pub flow squares(numbers: Vec<u64>) -> u64:
        let squared = each number in numbers:
            retry up to 3 times, waiting 10ms:
                within 1s:
                    number.saturating_mul(number)
        give back squared.iter().sum()
}

fn main() -> Result<(), FlowError> {
    let scope = Scope::root(Tenant::new("acme")?);
    let total = lgwks_runtime::script::block_on(squares(&scope, vec![1, 2, 3]))?;
    assert_eq!(total, 14);
    assert!(ARCHITECTURE.to_string().contains("each number in numbers"));
    Ok(())
}
```
The supported interface is `script!`, `try_join!`, the `script` module and, for a host of flows, `lgwks_runtime::kernel`. [README-script.md](README-script.md) explains the flow above; [docs.rs/lgwks_runtime](https://docs.rs/lgwks_runtime) has runnable examples.

## Features

| Feature | Default | Enables |
|---|---|---|
| `rt`, `time`, `sync`, `macros` | on | the orchestration runtime surface, driven through `lgwks_deps` |
| `script` | on | `script!` and the `script` module |
| `ecs`, `trace`, `wire` | on | the ECS substrate, the trace macros and the encoding the journal persists through |
| `io`, `net`, `fs`, `process`, `signal`, `edge` | off | the matching runtime drivers, and the HTTP edge on axum |
| `inspect` | off | structural code inspection through `lgwks_ast` |
| `ephemeral`, `profile`, `testing` | off | run identities from `lgwks_std::random`; the per-stage profiler; the run-store conformance suite |
| `sealed`, `legacy` | off | records sealed at rest; the `lgwks_std` legacy codecs |
| `full` | off | every feature above |

The architecture, one ECS world over one driver, is on the [runtime page](README-runtime.md#architecture-one-ecs-world-one-driver).

## Stability

Everything outside `script!`, `try_join!`, the `script` module and `lgwks_runtime::kernel`
is `#[doc(hidden)]` support code with no compatibility promise. Which release
carries a symbol is in [`CHANGELOG.md`](../../CHANGELOG.md), with the 3.0.0
migration notes under [`docs/changelog/`](../../docs/changelog). The minimum
supported Rust version is the `rust-version` in the manifest.

## Boundaries and failure

Async-client limits are in [distributed-mesh boundaries](../../docs/distributed-boundaries.md); background bounds in [bounded background work](../../docs/guides/lgwks-runtime/background-work.md); tick failures in [what a failed tick means](../../docs/guides/lgwks-runtime/failures.md).

## Publisher

Logical Works Incorporated publishes `lgwks_runtime` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.

## License

MPL-2.0, Copyright 2026 Logical Works Incorporated.

This differs from the workspace's Apache-2.0 on purpose. The rest of the estate embeds the bot, so it carries file-level copyleft while its siblings stay permissive.
A proprietary consumer is still permitted (MPL-2.0 §3.3). Only a change to an MPL-covered file carries an obligation. See [`LICENSING.md`](../../LICENSING.md).
