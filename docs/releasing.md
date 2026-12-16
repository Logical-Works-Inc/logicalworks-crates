# Releasing

A version of these crates reaches crates.io by the steps below, and only when their conditions hold. `skills/lgwks-release/SKILL.md` is the checklist form.

## 1. Publish order

The crates form a chain, and Cargo refuses to publish a crate whose path
dependency version is not already on the registry:

```text
lgwks_std ──► lgwks_ast ──► lgwks_deps ──► lgwks_macros ──► lgwks_runtime ──► drishti
```
`lgwks_ast` needs only `lgwks_std`. `lgwks_deps` needs both (#787), `lgwks_macros`
all three, `lgwks_runtime` those and `lgwks_macros`, and `drishti` `lgwks_runtime`. `lgwks_auth`,
`lgwks_rag` and `lgwks_search` each need `lgwks_std` and `lgwks_deps`; `lgwks_gpu` needs `lgwks_std`.
`the_publish_order_is_the_dependency_order` reads it against the manifests; skip a crate that did not move:
```sh
cargo publish -p lgwks_std    --locked
cargo publish -p lgwks_ast    --locked   # needs lgwks_std
cargo publish -p lgwks_deps   --locked   # needs lgwks_std, lgwks_ast
cargo publish -p lgwks_auth   --locked   # needs lgwks_std, lgwks_deps
cargo publish -p lgwks_macros --locked   # needs lgwks_deps, lgwks_ast, lgwks_std
cargo publish -p lgwks_runtime    --locked   # needs all of the above
cargo publish -p drishti      --locked   # needs lgwks_runtime
cargo publish -p lgwks_rag    --locked   # needs lgwks_std, lgwks_deps
cargo publish -p lgwks_search --locked   # needs lgwks_std, lgwks_deps
cargo publish -p lgwks_gpu    --locked   # needs lgwks_std
```
`cargo publish --workspace --dry-run --locked` verifies the whole chain in dependency order
before any of it is on the registry, which a per-crate `--dry-run` cannot do for a crate whose
dependency is not uploaded yet. A crate published before its dependency fails with
`candidate versions found which didn't match: <older versions>`.

`cargo publish --dry-run` reaches the upload stage without a token and stops there, so it
says nothing about authentication: confirm credentials first (`ls ~/.cargo/credentials.toml`,
or `test -n "$CARGO_REGISTRY_TOKEN"`), or the train stops mid-chain. Uploaded versions
cannot be withdrawn; a chain that stops halfway is finished later.

Check the keychain with a bound, and never wait on its dialog:
`gtimeout 20 security find-generic-password -s 'cargo-registry:https://github.com/rust-lang/crates.io-index' -w >/dev/null`.
With no token, or any nonzero exit, mint a new token in the signed-in agent
browser. Set Expiration to "Custom..." and the date to the day after tomorrow:
crates.io ends a token at 00:00 UTC of that date, so tomorrow set on a Toronto
evening is already past and the upload answers 403. Give it the publish-update scope (publish-new only for
a first upload) and the patterns `lgwks_*` and `drishti`. Publish the whole
chain with
`CARGO_REGISTRY_GLOBAL_CREDENTIAL_PROVIDERS=cargo:token CARGO_REGISTRY_TOKEN=<token>`.
Never print the token, and trash the file that held it when the chain is done.

## 2. Gates that must pass first

CI runs the gate, defined once in `scripts/gate-lanes.toml`. Run its local lanes
with one command rather than from a copied list, because a workspace-wide clippy
does not compile every feature combination and the lanes do:

```sh
./scripts/ci-local.sh
./scripts/doc-lanes.sh                   # rustdoc in all four feature lanes
cargo run --locked -p lgwks_deps -- check .
```
`.cargo/config.toml` sets `rustc-workspace-wrapper = "clippy-driver"`, so every
`cargo check` here is a clippy run. The doc gate is one call because *which*
intra-doc links break depends on which features are on. The `contract-drift`
lane cross-checks `crates/lgwks-std/Cargo.toml` against the list under
`crates/lgwks-std/README.md`'s `## Dependency philosophy`; a dependency added
without a bullet fails it.

## 3. Cut the release commit

All version bumps land in a single commit, and one command writes them:

```sh
cargo run --locked -p lgwks_deps --bin release-pins -- lgwks_std 8.1.0 lgwks_runtime 13.1.0
```
It moves each `[package] version`, the root `[workspace.dependencies]` and README
rows, the `context7.json` tag, `BOT_VERSION` and `STD_VERSION` in
`crates/lgwks-deps/src/bin/lgwks/new.rs`, and the path members of every `Cargo.lock`
(root, `bench/`, `crates/lgwks-deps/tests/fixtures/`). It refuses a non-member, a
version that is not plain `MAJOR.MINOR.PATCH` and a lower one. A second run writes
nothing. Never edit those lines by hand. A cut that stops part way (an `Io` error)
leaves a lock behind, so `cargo run --locked` refuses the tree: run the same plan
again with the built `target/debug/release-pins`. CI checks each nested lock
`--locked`, so prove it with `cargo metadata --locked --offline --manifest-path <dir>/Cargo.toml`.
A page under `docs/changelog/` and a row in `CHANGELOG.md` follow, per crate, and
record the behavioural changes a consumer will encounter, not only the signatures.

Version position: every crate but `drishti` is past 1.0.0, so semantic
versioning applies as written. A removed or renamed public item, or a new
variant on an enum that is not `#[non_exhaustive]`, takes a **major** bump. New
public items, and new variants on `#[non_exhaustive]` enums, take a **minor**
bump. Fixes that change no public item take a **patch**. A refusal made
stricter is a minor bump, not a patch: code that compiled may stop compiling,
and the changelog says so (`lgwks_macros 1.1.0`, #265).

## 4. Tag and release: after the upload, not before

Tags are `<package>-v<version>`, one per crate that moved:

```sh
git tag lgwks_std-v4.1.1
git push origin lgwks_std-v4.1.1
gh release create lgwks_std-v4.1.1 --title "lgwks_std 4.1.1" --notes-file <notes>
```
There is no publish-on-tag workflow: `.github/workflows/` has no `cargo
publish` step, so nothing is uploaded by pushing a tag. A tag or a GitHub
release created before the upload is a claim the registry does not support.

## 5. Prove it from a stranger's side

After the last tag, build every published crate from crates.io at its newest
tag, with the README's own quickstart as the program:

```sh
cargo run -p lgwks_deps --bin published-consumer
```
It prints one receipt line per consumer (ten: `lgwks_std` default, core and
full; `lgwks_ast`; `lgwks_deps` default and `tokio-full`; `lgwks_runtime` default
and full; `lgwks_macros`; `drishti`) and exits non-zero when one fails or a tag names a version crates.io
does not serve as its newest. The release is done at `published consumers: all
passed`.
