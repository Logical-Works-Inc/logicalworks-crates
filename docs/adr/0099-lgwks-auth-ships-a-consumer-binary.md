# ADR 0099: lgwks_auth ships the `lgwks-auth` binary

Status: **accepted**, 2026-12-03. Refines ADR 0098.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_017eUk96S1xDgoyE8zoJQEEj
Director answer: "Accept ADR 0099 (Recommended)"

Stakeholders: the Director; an operator who signs a release or seals a secret from a shell; an agent that drives
the crate without writing Rust.
Concerns: every public item of `lgwks_auth` needs a caller outside the crate (SD-6); a claim needs a run of the
shipped binary (SD-10); a key on disk must not be overwritten or left readable by others.
Requirements: R13
Viewpoint: the consumer-entrypoint viewpoint, one binary per crate that a user runs.
Elements and relations: `crates/lgwks-auth/Cargo.toml` (`[[bin]] lgwks-auth`, feature `cli`, on by default);
`crates/lgwks-auth/src/bin/lgwks_auth.rs`, which calls every public item; `tests/it/sim_cli.rs`, which drives it.

## Context

ADR 0098 made `lgwks_auth` a library. Its first consumer, the authority service, is in another repository and takes
the published crate, so at first merge nothing outside the crate calls its keys, `seal`, `open` or the root types.
The commit guard refuses a `pub` item with no outside caller, and a library proved only by its own tests is not
proved by what a user runs.

## Decision

1. `lgwks_auth` ships one binary, `lgwks-auth`, behind the default feature `cli`. It is the consumer entrypoint: an
   operator or an agent runs it, and no eval, bench or probe has its own entrypoint.
2. It runs every operation on files of the crate's own bytes: `keygen sign|kem|root`, `sign`, `verify`,
   `root-sign`, `root-verify`, `seal`, `open`, `encap`, `decap` and `random`.
3. A secret file is created new, mode 0600 on Unix, and never overwritten. Every input is read through a bound.
   Exit 0 is success, 1 a check that did not verify, and 2 any other refusal.
4. `--insecure-seed HEX64` fixes the entropy stream for a replayable signature only. The binary refuses it for
   `keygen`, `seal`, `encap` and `random`, where a known seed gives away a key, a secret or an AES-GCM nonce
   (adversarial review, 2026-12-03).

## Alternatives rejected

- Make the 18 items `pub(crate)` until the authority service lands: the crate then publishes without its API, which
  breaks the 0.1.0 order of ADR 0098.
- A subcommand of the `lgwks` binary in `lgwks_deps`: `lgwks_auth` depends on `lgwks_deps`, so the edge is a cycle.

## Consequences

The crate's default build compiles one more target, measured by the cold-build lane. The binary is one more surface
to hold stable; its exit codes and file formats are the crate's own.

## Correspondence

Refines ADR 0098 (the crate). Follows ADR 0003 (default on) and the 2026-12-02 entrypoint rule.

## Verification

`crates/lgwks-auth/tests/it/sim_cli.rs` drives the built binary: sign, verify, tamper, seal, open, wrong AAD,
encapsulation, root keys, no overwrite, and seed replay.
