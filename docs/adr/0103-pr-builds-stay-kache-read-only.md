# ADR 0103: pull-request builds stay read-only on the kache store

Status: **rejected**, 2026-12-04. The proposal was accepted, then withdrawn when its mechanism proved absent.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_01MvoNN9hXCJ8F22NinV5cWd
Director answer: "Accept ADR 0103 (Recommended)"
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_01R5M5HGMFmy2YMxV9ymtDBa
Director answer: "Withdraw ADR 0103 (Recommended)"

Stakeholders: the Director; every pull request that moves a lockfile.
Concerns: the 300 s run wall; trust in the shared compile cache.
Requirements: R13
Viewpoint: the CI build, from a pull request's push to the run-wall row.
Elements and relations: the kache step of `.github/actions/hosted-rust/action.yml`, the
`ghcr.io/logical-works-inc/kache-cache` store, and the `ci-wall` lane of `scripts/gate-lanes.toml`.

## Context

PR #1204 moved `pin-project-lite` from the yanked 0.2.18 to 0.2.19. Every job passed. The run took 303 s against the
300 s wall (run 47360433957). Workspace clippy spent 245 s compiling, because a pull request only reads kache, and a
crate under tokio changes the key of most of the graph.

## Decision

The proposal was to let same-repo pull requests write to kache. It is rejected. kache 2.3.0 forces every GitHub
`pull_request` build read-only in `crates/kache-config/src/policy.rs` (`github_forced_readonly`). Its docs say there
is no override for untrusted CI. Pull-request builds stay read-only.

## Alternatives rejected

- Set `GITHUB_EVENT_NAME=push` for kache in pull-request jobs. It turns off kache's guard against cache poisoning.
- Split jobs into more legs. Each leg compiles the same shared dependencies, so a cold build stays cold.

## Consequences

The Director's rule of 2026-12-04 carries lock bumps instead: the `ci-wall` row fails only past 330 s, the 300 s
budget plus 10% run-to-run variation (PR #1206). The decision reverses if kache adds a trusted same-repo pull-request
mode, or a lock bump goes past 330 s.

## Correspondence

None. It changes no earlier decision.

## Verification

No code changes. The `gate-parity` lane holds the `ci-wall` row of `ci.yml` to `scripts/gate-lanes.toml`.
