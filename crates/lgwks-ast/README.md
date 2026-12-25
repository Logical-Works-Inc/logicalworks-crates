# lgwks_ast

A multi-language AST front end for tools that read source code.

A code tool needs three things. It identifies a source file's language by
extension, by its `#!` line, or by trial-parsing a small candidate set. It
selects that language's tree-sitter grammar. It walks the syntax tree safely.
This crate provides those paths under explicit bounds. It does not parse full
Vue or Svelte containers: those extensions select the JavaScript grammar as a
filename heuristic.

It also provides `define_error!` and the expansion behind `lgwks_macros`'s
`#[derive(Error)]`, so a parser and its consumers report failures through one
stack rather than each declaring `thiserror`.

## Usage

`Language::of_path("src/lib.rs")` resolves `.rs` to `Language::Rust` without parsing:
the cheap, always-on path. `try_parse(source, language)` is the checked parse: oversized
bytes, recovery nodes and over-budget trees are refused before any consumer sees the tree.
It returns `Result<Parsed, ParseError>`, so the `?` is required, not decorative, and
`inspect_ast(&parsed.root(), None)` reports the node count, the depth and whether the walk
completed.

Content sniffing is opt-in, because it costs one full parse per distinct candidate:
`try_detect_content(source, &[Language::Rust, Language::Python])?` distinguishes `NoMatch`,
`Unique(language)` and `Ambiguous`. Repeated candidates do not repeat parsing, and an
unavailable or over-budget candidate returns an error instead of being treated as a failed
syntax match.

The test `the_readme_usage_flow_identifies_parses_and_inspects` runs the identify, parse and
inspect flow against this crate's own feature set.

Consumers do not depend on `ast-grep` directly; the grammar types
(`AstGrep`, `Node`, `StrDoc`, `SupportLang`) are re-exported here as
`Parsed`, `AstNode`, and friends.

## Typed diagnostics

An analyser defines its diagnostics with `define_error!`, which needs nothing
but this crate:

```rust
lgwks_ast::define_error! {
    /// What an analysis refuses.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Diagnostic {
        /// The source would not parse.
        Refused(String) => "parse refused: {}",
    }
}

let refusal = Diagnostic::Refused("bad syntax".to_owned());
assert_eq!(refusal.to_string(), "parse refused: bad syntax");
```
An error with a `source` or a `From` conversion uses `#[derive(lgwks_macros::Error)]`,
which reads `#[error("..")]`, `#[error(transparent)]`, `#[from]` and `#[source]`.
Before 6.0.0 this crate re-exported `thiserror`, and a consumer named it
`extern crate lgwks_ast as thiserror;`. That line no longer resolves.

A crate that wants only the macro turns the parser off, and compiles no
grammar and no tree-sitter at all:

```toml
lgwks_ast = { version = "7", default-features = false }
```
Without default features the crate is `define_error!` and the `diagnostic` types
(`Diagnostic`, `Span`, `Pos`, `Severity`). The parser is the `parser` feature,
which every `lang-*` feature enables; `default-features = false, features =
["parser"]` is the parser with no grammar compiled, for a caller that
registers its own through `CustomLang`.

## The zero-gate scan

`lgwks-ast scan [--json] [--rule NAME...] [--base REV] [PATH...]` runs five detectors over every `.rs` file
under the paths named: a swallowed error, a `return Err(..)` nothing logs, a
silenced lint, an overlong `?` chain, and a docstring that only paraphrases its
function. It reads Rust through the same checked parse as the rest of the crate,
so a file past a bound is refused by name and counted, never passed.

The files are read as one tree. One that only test-only modules load
(`#[cfg(test)] #[path = "sim.rs"] mod sim;`) is test code, and the error rules
pass it over; one that also ships is judged. So scan a whole crate, not one file.

`--rule` runs only the detectors it names, and `--base` keeps only the findings
on lines added since a git revision. Three detectors run only when named:
`missing-example`, `raw-process` and `unlogged-err-raise`, which reads the
failures not spelled `return Err(..)`: `Err(..)?`, an `Err(..)` a function ends
in, and a `.map_err(..)` that builds one. To hold a whole tree to every spelling:

```sh
lgwks-ast scan --rule unlogged-err-return --rule unlogged-err-raise
```

The exit status is the verdict: `0` when the tree is clean, `1` when findings
stand against a tree whose every file was read, `2` when a file could not be
read (with or without findings), and `64` when the command line is wrong. A
caller that gates on the status never reads "defects found" as "nothing was
measured".

## More

The grammar features and the extension table are in
[grammars](../../docs/guides/lgwks-ast/grammars.md); the `script!` reader and custom
languages are in [script and custom languages](../../docs/guides/lgwks-ast/script-and-custom.md);
every bound the checked parse applies is in [bounds](../../docs/guides/lgwks-ast/bounds.md).

## The other crates

`lgwks_macros` is a proc-macro crate carrying the syntax of `lgwks_runtime::script!`,
which exists only because Rust requires a proc macro to live in its own crate.
It is not a surface of its own; use it through `lgwks_runtime`. `lgwks_deps` depends
on this crate and `lgwks_std`, `lgwks_runtime` on those and `lgwks_macros`, and this
crate reaches `lgwks_std` only through its `tool` feature.

| Crate | What it gives you |
|---|---|
| [`lgwks_std`](https://docs.rs/lgwks_std) | Primitives with no async runtime required: codecs, a blocking HTTP client, retry, default structured debugging, time, hashing, ids |
| [`lgwks_runtime`](https://docs.rs/lgwks_runtime) | `script!`: orchestration with bounded fan-out, deadlines, retries under a shared budget and tenant-keyed steps |
| [`lgwks_deps`](https://docs.rs/lgwks_deps) | The audited storefront for third-party stacks, plus `lgwks-deps check` and `lgwks-deps debug` to prove dependency and debugger wiring |

Logical Works Incorporated publishes `lgwks_ast` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.

## License

Apache-2.0, Copyright 2026 Logical Works Incorporated.
