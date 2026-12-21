# Governance §5: completion and decision ledger release cuts, 2026-09-28 to 2026-10-06

Part of [`GOVERNANCE.md`](../../GOVERNANCE.md) §5, which lists every part,
newest first. Each entry names what changed, the receipts, and what it does
**not** claim.

No entry here claims an upload. The upload, tags and GitHub releases follow the
merge, in `docs/releasing.md` §1 and §4 order. Each crate's reasons are in
CHANGELOG.md.

## 2026-10-06 Release cut: lgwks_std 2.1.0, lgwks_bot 2.1.0

- **Director-ordered** (same order as the 2.0.0 cut below). The cut is
  `origin/main` at c5aababd (PR #350 merged; its last PR run 37494277818 green,
  slowest job 4 m 22 s) plus this commit.
- Both crates add public items only and take the minor position
  (`docs/releasing.md` §3): #318's orphaned-group reap, #344's `seeded` stream,
  and #347's `ResidualRisk::LeaderExited` on a non-exhaustive enum. The
  behaviour change a caller will see is that an exited leader's `Containment` is no
  longer complete. That is a stricter report, which §3 places at minor, and the
  CHANGELOG's upgrade list names it. `lgwks_ast`, `lgwks_deps` and
  `lgwks_macros` have no source change since 2.0.0 and are not cut.

**Does not claim:** that #351 (the neighbour-throughput test at 11% on GitHub
runners) is resolved.

## 2026-10-06 Release cut: lgwks_std 2.0.0, lgwks_ast 1.1.0, lgwks_deps 3.0.0, lgwks_bot 2.0.0, lgwks_macros 1.1.1

- **Director-ordered** ("U WILL ENSURE LOGICALWORKS-CRATES is GOOGLE AND APPLE
  LEVEL COMPLETE AND RELEASED ONTO CARGO", 2026-10-06). The cut is `origin/main`
  at 44c94326 (PR #339 merged, all 32 CI checks green, run 37475980214, 4 m 42 s
  wall) plus this commit.
- Versions follow `docs/releasing.md` §3: `lgwks_std`, `lgwks_deps` and
  `lgwks_bot` each remove or retype a public item and take the major position;
  `lgwks_ast` adds public items only and takes a minor; `lgwks_macros` changes
  no public item and takes a patch. CHANGELOG.md's release section opens with
  an upgrade list naming each break and its replacement.
- The `[Unreleased]` block had collected five headings and a 369-line verbatim
  duplicate of ten sections (#264, #269, #271, #272, #276, #277); the release
  section keeps one copy of each.

## 2026-09-30 Release cut: lgwks_std 0.10.0, lgwks_ast 0.4.0, lgwks_deps 0.4.0, lgwks_bot 0.8.0, lgwks_macros 0.1.2

- **Director-ordered** ("SO FINISH THE WORK DUDE, LIKE WHY ARE U LEAVING
  STUFF", 2026-09-30, under the standing "Once done, if required, update cargo
  release"). #199 landed the #191-#194 review fixes.
- `lgwks_std`, `lgwks_deps`, `lgwks_ast` and `lgwks_bot` each break against the
  version on crates.io, so each takes the minor position. `lgwks_macros` takes a
  patch for its requirement.
- The credentials were confirmed before the chain started
  (`~/.cargo/credentials.toml`). The cut was verified with
  `cargo publish --workspace --dry-run --locked` before upload.

## 2026-09-30 Release cut: lgwks_std 0.9.0, lgwks_deps 0.3.0, lgwks_bot 0.7.0, lgwks_macros 0.1.1

- **Director-ordered**, by the order of the 0.10.0 cut above.
- #197 landed the unmerged work for #157, #158, #159, #161, #162, #167 and #168,
  and the #195 tooling fixes.
- `lgwks_std` and `lgwks_deps` each break against the version on
  crates.io, so each takes the minor position. `lgwks_bot` moves with them, and
  `lgwks_macros` takes a patch for its requirement. `lgwks_ast` does not move.
- Credentials and the dry run were checked as for the 0.10.0 cut.

## 2026-09-30 Release cut: lgwks_std 0.8.0, lgwks_ast 0.3.0, lgwks_deps 0.2.0, lgwks_bot 0.6.0, lgwks_macros 0.1.0

- **Director-ordered release cut** ("Once done, if required, update cargo
  release", 2026-09-30). #190 integrated eleven open PRs (#173, #175–#183,
  #188) plus its review fixes. Each moved crate carries a break against what
  crates.io holds, so each takes the minor position. `lgwks_macros` is new and
  is published between `lgwks_deps` and `lgwks_bot`; `docs/releasing.md` now
  names it in the order.
- Publish is still manual and needs a human-held crates.io token; this cut is
  the manifests, lockfiles (workspace and the storefront fixtures), README and
  guide pins, and changelog, verified by `cargo publish --workspace --dry-run`,
  not an upload.

## 2026-09-28 Release cut: lgwks_std 0.7.0, lgwks_bot 0.5.0, lgwks_deps 0.1.13

- **Director-authorized release cut** ("Yes, do it", 2026-09-28). The PR #91
  cut (0.6.7 / 0.5.0 / 0.1.13) was never uploaded, and `main` gained 86
  commits afterwards, including `lgwks_std` breaking renames and removals. Uploading
  that tree as 0.6.7 would publish a break under a version Cargo resolves as
  compatible with 0.6.6, so `lgwks_std` moves to **0.7.0**. `lgwks_bot` 0.5.0 and
  `lgwks_deps` 0.1.13 keep their cut numbers. `lgwks_ast` does not move.
- This cut, like the 0.8.0 one, is the manifest, lockfile, README pins and
  changelog, not an upload.

## Release notes, 2026-10-04 to 2026-10-06

- lgwks_std 2.0.0 / lgwks_ast 1.1.0 / lgwks_deps 3.0.0 / lgwks_macros 1.1.1 / lgwks_bot 2.0.0 - 2026-10-06: [1](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p1.md) · [2](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p2.md) · [3](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p3.md) · [4](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p4.md) · [5](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p5.md) · [6](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p6.md) · [7](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p7.md) · [8](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p8.md) · [9](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p9.md) · [10](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p10.md) · [11](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p11.md) · [12](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p12.md) · [13](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p13.md) · [14](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p14.md) · [15](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p15.md) · [16](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p16.md) · [17](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p17.md) · [18](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p18.md) · [19](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p19.md) · [20](../changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p20.md)
- lgwks_deps 2.0.0 - 2026-10-05: [notes](../changelog/05-lgwks-deps-2-0-0-2026-10-05.md)
- lgwks_std 1.1.0 / lgwks_deps 1.1.0 / lgwks_macros 1.1.0 / lgwks_bot 1.1.0 - 2026-10-05: [1](../changelog/06-lgwks-std-1-1-0-lgwks-deps-1-1-p1.md) · [2](../changelog/06-lgwks-std-1-1-0-lgwks-deps-1-1-p2.md)
- lgwks_std 1.0.0 / lgwks_ast 1.0.0 / lgwks_deps 1.0.0 / lgwks_bot 1.0.0 / lgwks_macros 1.0.0 - 2026-10-04: [1](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p1.md) · [2](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p2.md) · [3](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p3.md) · [4](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p4.md) · [5](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p5.md) · [6](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p6.md) · [7](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p7.md) · [8](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p8.md) · [9](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p9.md) · [10](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p10.md) · [11](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p11.md) · [12](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p12.md) · [13](../changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p13.md)
