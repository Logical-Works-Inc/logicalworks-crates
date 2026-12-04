# ADR 0101: lgwks_deps builds P-384 with its base-point table

Status: **accepted**, 2026-12-04. Refines ADR 0098.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_01TGBxrczeP1wA6hcCKefwoY
Director answer: "Accept ADR 0101 (Recommended)"

Stakeholders: the Director; every service that signs or seals with `lgwks_auth`.
Concerns: sign and seal latency; one owner per dependency; no crate added for speed.
Requirements: R13
Viewpoint: the dependency viewpoint, from the `pqc` storefront feature to the P-384 engine.
Elements and relations: the `p384` edge of `crates/lgwks-deps/Cargo.toml`, its approval in
`contract/APPROVED.toml`, and the `ecc.rs` calls of `lgwks_auth` that compute k*G.

## Context

The Director asked why `lgwks_auth` is not faster. `lgwks_deps` built `p384` with default features off and never
turned `precomputed-tables` back on. Each k*G (a public key, an ECDSA nonce point, an ECDH ephemeral) then ran a full
variable-base multiply. A profile put P-384 at 37% to 65% of each command's CPU on the Toronto box.

## Decision

1. The `p384` edge enables `precomputed-tables`. It only enables primeorder's `basepoint-table`, an empty feature.
2. The register approval lists the feature, so the approval moves with the edge.

## Alternatives rejected

- Move P-384 and ML-DSA to `aws-lc-rs`. Measured 2 to 4 times faster again per call, but its random source is sealed,
  so seeded simulations and the golden digests break, and it adds a C build.
- Leave the edge as it is: every long-lived caller pays a full multiply per k*G.

## Consequences

Warm medians of 9 processes on the Toronto box: sign 3.70 to 2.11 ms (43% less), seal 2.56 to 1.79 ms (30% less).
Each process builds the table once, about 1.4 ms, so a one-shot `lgwks-auth` call roughly breaks even. No crate is
added. The decision reverses if a matched run shows the table slower on the CLI journey.

## Correspondence

Refines ADR 0098 (the engines of the `pqc` feature).

## Verification

`p384_is_built_with_its_base_point_table` reads the live workspace metadata and fails if the edge loses the feature.
INV-AUTH-9 records the rule.
