# logicalworks-crates

**logicalworks-crates is the Rust crate estate behind Logical Works. It holds ten independently versioned crates. They cover primitives with no async runtime required, automation that runs unattended, one AST across many languages, the `script!` proc macro, an audited dependency storefront, post-quantum signatures and sealing, web search behind a pay-once cache, on-device private retrieval, a GPU window, and the Drishti frontend.**

[![CI](https://github.com/Logical-Works-Inc/logicalworks-crates/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Logical-Works-Inc/logicalworks-crates/actions/workflows/ci.yml) ![status: unstable](https://img.shields.io/badge/status-unstable-orange) ![license: Apache-2.0 and MPL-2.0](https://img.shields.io/badge/license-Apache--2.0%20%7C%20MPL--2.0-blue)
[![lgwks_std](https://img.shields.io/crates/v/lgwks_std?label=lgwks_std)](https://crates.io/crates/lgwks_std) [![lgwks_runtime](https://img.shields.io/crates/v/lgwks_runtime?label=lgwks_runtime)](https://crates.io/crates/lgwks_runtime) [![lgwks_ast](https://img.shields.io/crates/v/lgwks_ast?label=lgwks_ast)](https://crates.io/crates/lgwks_ast) [![lgwks_macros](https://img.shields.io/crates/v/lgwks_macros?label=lgwks_macros)](https://crates.io/crates/lgwks_macros) [![lgwks_deps](https://img.shields.io/crates/v/lgwks_deps?label=lgwks_deps)](https://crates.io/crates/lgwks_deps) [![lgwks_auth](https://img.shields.io/crates/v/lgwks_auth?label=lgwks_auth)](https://crates.io/crates/lgwks_auth) [![lgwks_search](https://img.shields.io/crates/v/lgwks_search?label=lgwks_search)](https://crates.io/crates/lgwks_search) [![lgwks_rag](https://img.shields.io/crates/v/lgwks_rag?label=lgwks_rag)](https://crates.io/crates/lgwks_rag) [![lgwks_gpu](https://img.shields.io/crates/v/lgwks_gpu?label=lgwks_gpu)](https://crates.io/crates/lgwks_gpu) [![drishti](https://img.shields.io/crates/v/drishti?label=drishti)](https://crates.io/crates/drishti)

> **Unstable.** Every interface here can change without notice. A breaking change still bumps the major version, but no stable surface is promised outside Logical Works yet. This note comes off when that is true.

[Should I use logicalworks-crates?](docs/should-i-use.md) It says where each crate fits, where it does not, and what to use instead. The estate is not part of Braid: Braid pins three of these crates and depends on them, never the reverse.

`lgwks_std`'s default features are not dependency-free; that caveat and the exact dependency graph are in [Choosing a crate](docs/choosing-a-crate.md).

## Crates

| Crate | Version | Docs | What it gives you |
|---|---|---|---|
| `lgwks_std` | 8.1.0 | [docs.rs](https://docs.rs/lgwks_std) | Primitives with no async runtime required: JSON/RON/wire codecs, a blocking HTTP client, retry policies, structured logging with default debugger install, time and calendars, hashing, ids, globs, process control |
| `lgwks_runtime` | 13.1.0 | [docs.rs](https://docs.rs/lgwks_runtime) | Orchestration: `script!` flows with bounded fan-out, deadlines, retries under a shared budget, dependency graphs, sagas, bounded live feeds, justification rules, durable steps, admission of untrusted plans, readiness waits, tenant-keyed steps and a map of what a run declared |
| `lgwks_ast` | 6.3.2 | [docs.rs](https://docs.rs/lgwks_ast) | Parse many languages into one AST type. tree-sitter grammars behind cargo features, bounded traversal, and typed diagnostics for tools that report on code |
| `lgwks_macros` | 2.2.2 | [docs.rs](https://docs.rs/lgwks_macros) | The syntax of `lgwks_runtime::script!`, orchestration written as indented flows. Not a surface of its own: Rust requires a proc macro to live in its own crate, so use it through `lgwks_runtime` |
| `lgwks_deps` | 9.4.0 | [docs.rs](https://docs.rs/lgwks_deps) | One audited place to opt into third-party stacks, plus `lgwks-deps check` and `lgwks-deps debug` to prove dependency and debugger wiring |
| `lgwks_auth` | 0.3.6 | [docs.rs](https://docs.rs/lgwks_auth) | Level 5 post-quantum signatures, key establishment and sealing, byte-exact to the IETF LAMPS composite drafts: ML-DSA-87 + ECDSA-P384, ML-KEM-1024 + ECDH-P384, SLH-DSA-SHAKE-256s root keys, AES-256-GCM sealing, fresh OS entropy per operation; COSE/CWT credentials, revocation lists that fail closed, and challenge sign-in |
| `lgwks_search` | 0.1.1 | [docs.rs](https://docs.rs/lgwks_search) | Web search through any pluggable provider behind a shared, identity-free SQLite cache, with cited AI answers over any OpenAI-compatible model. |
| `lgwks_rag` | 0.1.0 | [docs.rs](https://docs.rs/lgwks_rag) | Hybrid retrieval on Qdrant: dense and BM25 lists fused by reciprocal rank in a shard per tenant, with a private profile that reranks locally and syncs only sealed. |
| `lgwks_gpu` | 0.1.0 | [docs.rs](https://docs.rs/lgwks_gpu) | A GPU-rendered window on GPUI 0.3.0: draw a bounded scene, read frame timings, and ask a host headless whether it has a GPU backend. macOS and Windows build the window; Linux builds the plain parts. |
| `drishti` | 0.5.0 | [docs.rs](https://docs.rs/drishti) | The Drishti frontend's design publication and reference core: Logical Works brand tokens, the eleven seeded ink effects, the GPU residency model, the Logic OS Canvas protocol, scene, motion and native host broker, a desktop preview window (feature `desktop`), and the `drishti` command over all of them. Its proof gates G01 to G15 stay blocked |

Versions move independently from one repository and one tag; the table lists this tree's manifests, not what is published ([`docs/releasing.md`](docs/releasing.md) keeps the two apart).

> **Names.** `lgwks_std` (underscore) lives in `crates/lgwks-std` (hyphen) and is imported `use lgwks_std::...`; `cargo install lgwks_deps` builds `lgwks-deps`.

## What each crate does

1. **Declarative flows (`lgwks_runtime`)**: `script!` indented flows with compiler-bounded fan-out, shared deadlines, retry budgets, sagas and agent plan admission.
2. **No async runtime (`lgwks_std`)**: HTTP, JSON, codecs, retry and structured logging need none.
3. **In-process durability**: state journals on the ECS with no external cluster. See the [comparison](docs/comparison-vs-temporal-tokio.md).

## Quickstart

```sh
cargo new demo && cd demo
cargo add lgwks_std --features json,http
cargo add lgwks_runtime
```
```rust
use lgwks_runtime::script::{FlowError, Scope, Tenant};
use std::error::Error;
use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

/// A stand-in for a backend having a bad minute: the first two calls answer
/// "busy", the third succeeds. The count is shared state the flow reaches
/// through a reference, the way a real client handle rides in.
struct Flaky(AtomicU8);

impl Flaky {
    /// Square `number`, or refuse transiently twice before succeeding.
    fn call(&self, number: u64) -> std::future::Ready<Result<u64, FlowError>> {
        if self.0.fetch_add(1, Ordering::Relaxed) < 2 {
            lgwks_std::trace::debug!("the backend was busy; the flow will retry");
            return std::future::ready(Err(FlowError::transient("the backend was busy")));
        }
        std::future::ready(Ok(number.saturating_mul(number)))
    }
}

lgwks_runtime::script! {
    /// Square every number; a failure worth retrying is retried under the
    /// same key, every attempt holding a one-second budget.
    flow squares(flaky: &Flaky, numbers: Vec<u64>) -> u64:
        let squared = each number in numbers:
            retry up to 3 times, waiting 10ms:
                within 1s:
                    flaky.call(number).await?
        give back squared.iter().sum()
}

fn main() -> Result<(), Box<dyn Error>> {
    // Output goes through an explicit locked handle, which turns a broken pipe
    // (`demo | head`) into an ordinary `Err` instead of a panic.
    let mut out = std::io::stdout().lock();

    let flaky = Flaky(AtomicU8::new(0));
    let scope = Scope::root(Tenant::new("demo")?);
    let total = lgwks_runtime::script::block_on(squares(&scope, &flaky, vec![3]))?;
    writeln!(out, "sum of squares: {total}")?;
    assert_eq!(total, 9, "3 squared after two transient refusals");
    assert_eq!(flaky.0.load(Ordering::Relaxed), 3, "three attempts");

    Ok(())
}
```
The snippet is compiled by the workspace gate, from [`crates/lgwks-runtime/examples/quickstart.rs`](crates/lgwks-runtime/examples/quickstart.rs);
the other guarantees fire in [`examples/guarantees.rs`](crates/lgwks-runtime/examples/guarantees.rs) with `--features ephemeral`.

The dependency gate reads a project's lockfile and its committed register, so it runs as a command against a project rather than from a library call:

```sh
cargo generate-lockfile   # the gate reads Cargo.lock
cargo install lgwks_deps
lgwks-deps init .         # write a fail-closed register
lgwks-deps check .        # audit, and refuse any unowned external edge
```
## Where to go next

- [Use cases and boundaries](docs/use-cases.md): what each crate is for, and is not.
- [Choosing a crate](docs/choosing-a-crate.md): which crate and feature for a need.
- [Documentation](docs/README.md): every guide, spec and decision record. Agent-readable index: [`llms.txt`](llms.txt).
- [Boundaries and failure](docs/distributed-boundaries.md): what async clients do not get, plus [bounded background work](docs/guides/lgwks-runtime/background-work.md) and [what a failed tick means](docs/guides/lgwks-runtime/failures.md).

## Contributing

An agent starts at [`SKILLS.md`](SKILLS.md). See [`CONTRIBUTING.md`](CONTRIBUTING.md); the checks a change must pass are in [`AGENTS.md`](AGENTS.md#checks-that-must-pass).
Report vulnerabilities through the process in [`SECURITY.md`](SECURITY.md), not as a public issue.

## License

Copyright 2026 Logical Works Incorporated. Every crate is Apache-2.0 except `lgwks_runtime`, which is [MPL-2.0](crates/lgwks-runtime/LICENSE), file-level copyleft.
Each crate ships its own `LICENSE`; [`LICENSING.md`](LICENSING.md) states the rule, why the bot differs, and the commercial licence.
