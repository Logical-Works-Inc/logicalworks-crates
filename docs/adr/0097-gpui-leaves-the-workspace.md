# ADR 0097: gpui leaves the workspace, and lgwks_deps 9.0.0 uploads without it

Status: **accepted**, 2026-12-03. Supersedes ADR 0073. Closes #1122.
Approved-By: AskUserQuestion 384daa35-6318-4862-bd30-aeae04c512c9/toolu_01Er553wKz2gxfrk175mH1Yz
Director answer: "Accept ADR 0097 (Recommended)"

Stakeholders: the Director; every consumer of `lgwks_deps`, Larry first (Logical-Works-Inc/larry#909); drishti, whose
GPUI ink lab window goes.
Concerns: no `lgwks_deps` can upload while it names `gpui_platform`, which crates.io does not hold; the gpui closure
is the largest in the register; a feature removed from a published crate breaks its consumers.
Requirements: R13
Viewpoint: the dependency-admission viewpoint, one row per external edge and the features it is built with.
Elements and relations: the `gpui` feature and the `gpui`/`gpui_platform` edges of `lgwks_deps`; their rows in
`contract/APPROVED.toml`, `contract/LIFECYCLE.toml`, `contract/PATCHES.toml` and `contract/CATALOG.toml`; drishti's
`ui` feature, `drishti::native` and the `ink_lab` example; the gpui gate lanes and CI legs.

## Context

ADR 0073 built gpui and `gpui_platform` from Zed main, because gpui 0.2.2 on crates.io pulls two crates rustc reports
as future-incompatible. On 2026-12-02 `cargo publish -p lgwks_deps --locked` from main refused: "no matching package
named `gpui_platform` found". The Zed release that would hold it (zed-industries/zed#67338) has no date. The gpui
closure is 407 crates and 141.73 s cold (`contract/APPROVED.toml`). drishti is its only consumer, and drishti has a
second native window: the `desktop` feature (winit, softbuffer, cosmic-text).

## Decision

1. Remove the `gpui` feature and the `gpui` and `gpui_platform` edges from `lgwks_deps`, with their register, lifecycle,
   patch and catalog rows, gate lanes and CI legs.
2. Remove drishti's `ui` feature, `drishti::native` and the `ink_lab` example. drishti's native window is `desktop`.
3. Publish `lgwks_deps` 9.0.0, a major, because a feature and two re-exports go. It carries the 8.1.0 statement cache
   (ADR 0096), which never uploaded.

## Alternatives rejected

- **Move the gpui edge into drishti.** lgwks_deps uploads, but drishti then names `gpui_platform` and cannot upload,
  and a second owner of third-party code breaks the one-storefront rule.
- **Go back to gpui 0.2.2 from crates.io.** It brings back `block 0.1.6` and `proc-macro-error2`, two lints rustc will
  make hard errors, against the 0-findings order.
- **Wait for zed#67338.** No date, and every lgwks_deps release waits with it.

## Consequences

- A consumer that selects `lgwks_deps/gpui` fails to resolve on 9.0.0. In the estate that is drishti alone.
- The GPUI ink lab window goes. The ink effects, the scene and the desktop preview window stay.
- The measurement that reverses this: crates.io holds `gpui_platform` and drishti needs a capability only GPUI gives.
  Then a new ADR brings gpui back as a storefront feature. The backout is a revert of this change's merge commit.

## Correspondence

Supersedes ADR 0073. Refines ADR 0003 (every capability on by default) by removing one default-off group.

## Verification

`lgwks-deps check .` refuses a register row with no authored edge, so no gpui row can stay. A `cargo publish -p
lgwks_deps --locked --dry-run` from the merge commit packages and verifies the crate.
