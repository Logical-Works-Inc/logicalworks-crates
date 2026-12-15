# ADR 0124: lgwks_deps splits into the gate, lgwks_storefront and lgwks_gates

Status: **accepted**, 2026-12-15. Answers #1263 and #1272 item 1.
Approved-By: AskUserQuestion 0d5e2702-6de6-5611-b6bc-30888fd12afb/toolu_01EhroESgL7gsGzh7rr7a4ux
Director answer: "Accept the split (Recommended)"
Node: storefront
Decision: `lgwks_storefront` owns every optional third-party re-export, `lgwks_deps` keeps the gate and the `lgwks` CLI, and an unpublished `lgwks_gates` holds the repository-internal binaries.
Candidates: one crate (every storefront change re-releases the gate); a crate per capability (60 packages to version); gate, storefront and gates (3 packages, 1 published owner per edge).
Reverses when: a consumer's cold build > 10% slower, or releases per month rise, after the split.

Stakeholders: the Director; every consumer that selects a storefront feature (moo, Larry, logical_ci, drishti); every
user who installs the `lgwks` CLI.
Concerns: `lgwks_deps` is the admission gate, the `lgwks` CLI, the re-export storefront and 18 repository-internal
binaries in one published crate, so a `cargo install` builds CI tools and a storefront change re-releases the gate.
Requirements: R13, INV-DEP-EDGE-OWNED.
Viewpoint: the crate-boundary viewpoint, one row per package and the edges it owns.
Elements and relations: `lgwks_deps` (gate and CLI), `lgwks_storefront` (every feature-gated third-party re-export),
`lgwks_gates` (`publish = false`, the CI, governance, receipt, site and bench binaries).

## Context

The Director chose this split on 2026-12-13.

## Decision

1. `lgwks_storefront` owns every optional third-party edge and its re-export. `contract/APPROVED.toml` names it as
   the owner, and the one-storefront rule holds for it.
2. `lgwks_deps` keeps the admission gate, the register reader and the `lgwks` CLI.
3. `lgwks_gates` is a workspace member with `publish = false`. It holds `ci-local`, `check-gate-parity`,
   `check-std-first`, `ci-receipt`, `acceptance-receipts`, `churn-slot`, `render-site`, `llms-txt`, `check-docs` and
   the other repository-internal binaries.
4. Each move lands with its lanes, its contract rows and its consumers in one change. No re-export shim stays.

## Alternatives rejected

- **Keep one crate.** Every storefront feature change re-releases the gate, and every install builds CI tools.
- **A crate per capability.** It makes 60 packages to version, which is the drift #1265 records.

## Consequences

- Consumers move `lgwks_deps::<capability>` to `lgwks_storefront::<capability>`. That is one major for
  `lgwks_deps`, cut once, with every move in it.
- `lgwks_storefront` is a new package name. It publishes only after this record is accepted and its lanes are green.

## Correspondence

Would refine ADR 0003 and the dependency policy in AGENTS.md. ADR 0123 keeps gpui out of the storefront.

## Verification

`every_direct_git_edge_names_its_registry_release` and the one-storefront test hold the owner. The `package` lane of
ADR 0125 packages each published crate.
