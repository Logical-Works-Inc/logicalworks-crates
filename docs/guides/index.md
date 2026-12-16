# Consumer guides

Seven Rust crates ship from this repository. Each is usable on its own, and each
has its own version. Pick the one whose problem you have, then read its guide
for the version you are installing.

## Choose a crate

| You need | Crate | Guide |
|---|---|---|
| Orchestration with bounded fan-out, deadlines, retries under a shared budget and tenant-keyed steps, written as `script!` | `lgwks_runtime` | [lgwks-runtime](lgwks-runtime/index.md) |
| The proc-macro behind `script!`, used through `lgwks_runtime` | `lgwks_macros` | [docs.rs](https://docs.rs/lgwks_macros) |
| Hex, base64, timestamps, UUIDs, hashing, globs, LEB128, retry budgets, a single-threaded executor, and default structured debugging | `lgwks_std` | [lgwks-std](lgwks-std/index.md) |
| One AST type across several languages, with bounded traversal, and the reader of the `script!` language | `lgwks_ast` | [lgwks-ast](lgwks-ast/index.md) |
| A place to opt into a third-party stack, plus commands that prove no unowned dependency or missing debugger wiring entered a build | `lgwks_deps` | [lgwks-deps](lgwks-deps/index.md) |
| Post-quantum signatures and sealing, credentials that name a key's holder, revocation lists that fail closed, and challenge sign-in | `lgwks_auth` | [README](../../crates/lgwks-auth/README.md) |
| The Drishti frontend's brand tokens, ink effects, GPU residency model and desktop preview window | `drishti` | [docs.rs](https://docs.rs/drishti) |

`lgwks_runtime` depends on `lgwks_macros`, `lgwks_std`, `lgwks_ast` and
`lgwks_deps`; `lgwks_macros` depends on `lgwks_ast`, `lgwks_deps` and
`lgwks_std`; `lgwks_deps` depends on `lgwks_ast` and `lgwks_std`; `lgwks_auth` depends on
`lgwks_deps` and `lgwks_std`; and `lgwks_ast`
depends on `lgwks_std` only for its `tool`. Adding one does not require adopting
the others. In particular, adding `lgwks_ast` to a project that already uses
tokio and serde_json does not ask you to replace them; the dependency policy in
[`../../AGENTS.md`](../../AGENTS.md) governs contributions to this repository,
not your application's manifest.

## Versions and the supported interface

The versions in each crate's manifest are the source of truth for this tree;
the registry is the source of truth for what you install. The release process in
[`../releasing.md`](../releasing.md) keeps the two apart: a tag is created only
after the upload it names. The [root README](../../README.md#crates) lists this
tree's versions, and a test holds that table to the manifests.

Five surfaces carry a compatibility promise. The
orchestration surface is `script!`, `try_join!` and the `script` module of
`lgwks_runtime`, plus `lgwks_ast::script`. The [kernel surface](lgwks-runtime/kernel.md)
is `lgwks_runtime::kernel`, for a host of flows (ADR 0021). The code-understanding surface is
`lgwks_ast`'s documented parser (`Language`, `try_parse`, `inspect_ast`,
`ParseError`, `Diagnostic`) and scanner (`lgwks_ast::scan`). The admission
surface is `lgwks_deps`'s gate (`check_dependencies`, `check_verdict`,
`Verdict`, `Refusal`, `GateError`, `contract::Contract`) and its
`storefront` module. The security surface is every item `lgwks_auth` re-exports
at its root, and its `lgwks-auth` command. Every other item is `#[doc(hidden)]` support code with no
compatibility promise (#526). The migration notes are under
[`../changelog/`](../changelog).

Many guide pages below describe that support code in depth. They remain
accurate about the tree they cite, and they are reference for contributors and
for readers who accept that those paths can change in any release. Pages that
cover only part of the history say so at the top:

- [Guidance sessions](lgwks-runtime/sessions.md)
- [Resolution and degraded verdicts](lgwks-runtime/resolution.md)
- [The registry](lgwks-runtime/domains.md)

## How these pages cite

Each factual claim names the file and line it came from, in the form
`path/to/file.rs:NNN`, and the `check-doc-citations` binary of `lgwks_deps`
verifies that every one resolves. Line numbers are from the head of this branch.
Where a claim could not be established from the inspected source,
the page says so rather than describing the intent.
