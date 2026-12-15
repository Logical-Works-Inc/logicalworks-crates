# ADR 0125: every crate builds on the newest Rust, and a pull request packages what it publishes

Status: **accepted**, 2026-12-15.
Approved-By: AskUserQuestion 0d5e2702-6de6-5611-b6bc-30888fd12afb/toolu_01EhroESgL7gsGzh7rr7a4ux
Director answer: "Accept, edit ci.yml + gate-lanes.toml (Recommended)"
Node: toolchain
Decision: every member declares the newest stable Rust, a `package` lane packages every published crate on each pull request, and a `toolchain-latest` lane refuses an older `rust-version`.
Candidates: bump once with no lane (the pins drifted by hand before); keep a low MSRV (0 estate consumers build below 1.100); the newest stable held by two lanes.
Reverses when: 1 newest stable fails the workspace gate, recorded with its run.

Stakeholders: the Director; every consumer of the published crates; the release lane.
Concerns: six crates declared `rust-version` 1.98 while stable 1.100.1 was out; a published crate named a crate
crates.io did not hold, and only `cargo publish` found it, after merge (ADR 0097).
Requirements: R13, INV-SEC-AUDIT-2.
Viewpoint: the build and release viewpoint, one row per toolchain pin and per published crate.
Elements and relations: each member's `rust-version`; `rust-toolchain.toml`; the release toolchain in `ci.yml`;
the `package` and `toolchain-latest` lanes of `scripts/gate-lanes.toml`; rust-guard RUST-LATEST in the harness.

## Context

Measured 2026-12-13: six crates declared 1.98 and `lgwks_auth` 1.100.1. Releases built on 1.100.0. gpui 0.3.0
needs 1.100 (ADR 0123). No rule tied a pin to the newest release, and no pull request ran `cargo package`.

## Decision

1. Every member declares the newest stable, 1.100.1. The release toolchain is 1.100.1. CI builds on the newest dated
   nightly that builds the workspace.
2. The `package` lane runs `cargo package --locked --no-verify` for every published member on every pull request, so
   a dependency crates.io does not hold refuses the merge, not the release.
3. The `toolchain-latest` lane refuses a member whose `rust-version` is below the release toolchain.
4. rust-guard RUST-LATEST refuses a touched manifest or toolchain file that pins a Rust below the newest stable, in
   every repository.

## Alternatives rejected

- **Bump once, add no lane.** The pins drifted by hand before; they drift again.
- **Keep the MSRV low for old consumers.** No estate consumer builds on a compiler older than 1.100.

## Consequences

- Point 1 landed with the 8.0.0 cut (ADR 0122): all nine members declare 1.100.1. A consumer on an older Rust
  keeps the previous release through Cargo's MSRV-aware resolver.
- Points 2 and 3 change CI files, which land only on a Director answer that names each file.

## Correspondence

Would refine ADR 0066 and ADR 0097. Point 1 shipped with ADR 0122.

## Verification

The `toolchain-latest` lane reads each member's `rust-version`. The `package` lane packages each published crate.
