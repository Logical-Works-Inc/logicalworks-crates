# logicalworks-crates

**logicalworks-crates is the Rust crate estate behind Logical Works: ten independently versioned crates for durable automation, one AST across many languages, audited dependencies, post-quantum auth, search and the Drishti frontend.**

[![CI](https://github.com/Logical-Works-Inc/logicalworks-crates/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Logical-Works-Inc/logicalworks-crates/actions/workflows/ci.yml) ![license: Apache-2.0 and MPL-2.0](https://img.shields.io/badge/license-Apache--2.0%20%7C%20MPL--2.0-blue)

> **Unstable.** Any interface can change without notice; a breaking change still bumps the major version.

[Should I use logicalworks-crates?](docs/should-i-use.md) says where each crate fits and what to use instead.
`lgwks_std`'s default features have dependencies: [Choosing a crate](docs/choosing-a-crate.md) has the graph.

## Crates

| Crate | Version | Docs | What it gives you |
|---|---|---|---|
| `lgwks_std` | 8.2.0 | [docs.rs](https://docs.rs/lgwks_std) | Primitives with no async runtime: JSON/RON/wire codecs, a blocking HTTP client, retry, structured logging, time, hashing, ids, globs and process control |
| `lgwks_runtime` | 0.2.0 | [docs.rs](https://docs.rs/lgwks_runtime) | Orchestration: `script!` flows with bounded fan-out, deadlines, retries, sagas, live feeds, durable steps and admission of untrusted plans |
| `lgwks_ast` | 7.0.0 | [docs.rs](https://docs.rs/lgwks_ast) | Many languages parsed into one typed AST |
| `lgwks_macros` | 3.0.0 | [docs.rs](https://docs.rs/lgwks_macros) | The `script!` compiler behind `lgwks_runtime` |
| `lgwks_deps` | 9.4.0 | [docs.rs](https://docs.rs/lgwks_deps) | One audited place to opt into third-party stacks, with `lgwks-deps check` and `lgwks-deps debug` to prove the wiring |
| `lgwks_auth` | 0.3.6 | [docs.rs](https://docs.rs/lgwks_auth) | Level 5 post-quantum signatures, key establishment and sealing on the IETF LAMPS composite drafts, with COSE/CWT credentials and challenge sign-in |
| `lgwks_search` | 0.1.1 | [docs.rs](https://docs.rs/lgwks_search) | Web search with a shared cache and cited answers |
| `lgwks_rag` | 0.1.0 | [docs.rs](https://docs.rs/lgwks_rag) | On-device hybrid retrieval, one shard per tenant |
| `lgwks_gpu` | 0.1.0 | [docs.rs](https://docs.rs/lgwks_gpu) | A GPU window on GPUI 0.3.0 (macOS, Windows) |
| `drishti` | 0.5.0 | [docs.rs](https://docs.rs/drishti) | The Drishti frontend's reference core: brand tokens, ink effects, the Logic OS Canvas protocol and a desktop preview. Its proof gates G01 to G15 stay blocked |

Versions move independently. The table lists this tree's manifests, not uploads ([releasing](docs/releasing.md)).
`lgwks_std` lives in `crates/lgwks-std`; `cargo install lgwks_deps` builds `lgwks-deps`.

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
The gate compiles the snippet from [`examples/quickstart.rs`](crates/lgwks-runtime/examples/quickstart.rs);
the other guarantees run in [`examples/guarantees.rs`](crates/lgwks-runtime/examples/guarantees.rs).

The dependency gate runs as a command against a project's lockfile and its committed register:

```sh
cargo generate-lockfile   # the gate reads Cargo.lock
cargo install lgwks_deps
lgwks-deps init .         # write a fail-closed register
lgwks-deps check .        # audit, and refuse any unowned external edge
```
## Where to go next

- [Use cases and boundaries](docs/use-cases.md): what each crate is for, and is not.
- [Documentation](docs/README.md): every guide, spec and decision, with [`llms.txt`](llms.txt) for agents.
- [Boundaries and failure](docs/distributed-boundaries.md): what async clients do not get.

## Contributing

An agent starts at [`SKILLS.md`](SKILLS.md). [`CONTRIBUTING.md`](CONTRIBUTING.md) and
[`AGENTS.md`](AGENTS.md#checks-that-must-pass) hold the checks a change must pass.
Report vulnerabilities through the process in [`SECURITY.md`](SECURITY.md), not as a public issue.

## License

Copyright 2026 Logical Works Incorporated. Apache-2.0, except `lgwks_runtime`, which is MPL-2.0.
Each crate ships its own `LICENSE`; [`LICENSING.md`](LICENSING.md) states the rule and the commercial licence.
