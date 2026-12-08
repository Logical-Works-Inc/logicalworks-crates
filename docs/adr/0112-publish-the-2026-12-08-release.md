# ADR 0112: publish every crate at the 2026-12-08 milestone

Status: **accepted**, 2026-12-08.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_01DXUQ17Fn4uyqzRcR55nY1q
Director answer: "Bump ALL crates and publish when u hit a milestone u are comfortable with."

Stakeholders: the Director; larry (#435, the Error derive), logical-DB (`logical-db-http`, the declared length); every
repository whose register `lgwks-deps check` judges.
Concerns: an uploaded version cannot be withdrawn; a consumer must compile one copy of each estate crate.
Requirements: R10
Viewpoint: a consumer repository that runs `cargo update` the day the release lands.
Elements and relations: every workspace package (seven, the count unchanged); `docs/releasing.md`;
`contract/PUBLIC_SURFACE.toml`; PR #1237.

## Context

Four consumer gaps merged to main on 2026-12-08. In `lgwks_deps`, #1181 lets an accepted `OR` licence choice admit a
package, and #1153 lets a hyphenated member or an estate crate own a retire replacement. In `lgwks_std`, #1152 refuses
a declared `Content-Length` above the ceiling before the body. In `lgwks_ast`, #1151 lets the Error derive take an
`Option` source, a `Box` alias and `.0` / `.field`.

## Frontier

thiserror and cargo-deny ship each accepted form or verdict change as a semver minor soon after it merges. cargo-deny
reads licences by the SPDX grammar (the `spdx` crate), which #1181 now matches. Strategic fit: the crates are the
framework organ of Logic OS (mission: replace Microsoft's stack by 2027-03-21), and Larry and logical-DB wait on these
four gaps.

## Decision

Bump all seven crates and publish them from main, leaves first, once PR #1237 is green: `lgwks_std` 6.1.0,
`lgwks_ast` 6.2.0, `lgwks_deps` 9.3.0, `lgwks_auth` 0.3.2, `lgwks_macros` 2.2.0, `lgwks_bot` 11.0.1, `drishti`
0.3.2. The four crates whose code moved take a minor bump: new accepted forms and stricter refusals, with no public
item removed. The other three take a patch bump that raises their requirements to the new minors. No package name is
new, and the package count stays at seven.

## Alternatives rejected

- Holding the upload until a fifth issue (#1100) lands. That keeps larry#435 and logical-DB on workarounds for
  another cycle.
- Bumping only the four crates whose code moved. A consumer of `lgwks_bot` would then resolve the new minors only
  through `cargo update`, and the Director asked for every crate to move.

## Consequences

The decision reverses if a check on #1237 is red, or `published-consumer` fails after the upload. A chain that stops
halfway is finished, never rolled back.

## Correspondence

Follows `docs/releasing.md` and the 2026-12-08 cut of `lgwks_std` 6.0.0 (PR #1230).

## Verification

- `render_pins_the_workspace_releases_exactly` and `the_readme_versions_are_the_manifests` hold the scaffold pins
  and the README table to the manifests.
- Every lock is proved with `cargo metadata --locked --offline`.
- After the upload, `cargo run --locked -p lgwks_deps --bin published-consumer` prints `published consumers: all
  passed`.
