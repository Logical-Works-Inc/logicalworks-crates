# ADR 0128: main saves the workspace crates' build, and every row lays it over its dependencies

Status: **accepted**, 2026-12-18; point 3 superseded by ADR 0137, 2027-01-01.
Approved-By: AskUserQuestion f167ddaf-a9cb-55a9-a4bd-71eb1a966693/toolu_01KD4KKLwa2Tm9ez6fqgxeGQ
Director answer: "Accept ADR 0128 (Recommended)"
Node: cicache
Decision: a `main` push packs what cargo wrote for the workspace crates, keyed by row family, dependency hash and
commit; a pull request or queue row restores the nearest one and resets the time of each unchanged source.
Candidates: the workspace layer with a source-time reset (all targets: 155 s to 2 s); content freshness
(`-Zchecksum-freshness`: each switch rebuilds all 52 units); kache for workspace units (229 s against 63 s a slice);
build once with a nextest archive (one serial build of about 200 s ahead of every test row).
Reverses when: a laid row compiles more than 3 workspace units on a change that touches none, or the layers push
`main`'s dependency caches out of the repository cap once a week.

Stakeholders: the Director; every agent that opens a pull request here; the merge queue.
Concerns: time to merge, cache hits, the repository cache cap.
Requirements: INV-CI-SPEED-1.
Viewpoint: the CI viewpoint, one row per job of `ci.yml`.
Elements and relations: `hosted-rust` (restore and lay), `kache-report` (pack and save), `cache-budget.yml` (prune).

## Context

Swatinem/rust-cache keeps the dependency build and drops the workspace crates' units by design. Its key does not
move with the workspace sources, so an exact hit never saves again. Every row compiled the workspace crates cold:

| Measure (queue run 50282535625, warm dependency cache) | Value |
|---|---|
| `workspace_all_targets` compiling workspace units | 222 s |
| A Linux test slice compiling workspace units | 73 to 101 s |
| #1365's queue run, toolchain bump, against the 330 s wall | 355 s, 13 runs failed |
| The repository's caches against its 10 GB cap | 18 entries, 9.7 GB |

Measured on toronto, 2026-12-18, `cargo test --workspace --all-targets --no-run --profile ci-bot`:

| Run | Units compiled | Wall |
|---|---|---|
| `main`, cold | 311 | 205 s |
| A pull request, dependency build only (today) | 10 | 155 s |
| A pull request, layer laid | 1 | 2 s |
| A pull request that edits one test file, layer laid | 1 | 16 s |
| Layer for all targets: raw / zstd -3 | 1,323 files | 1,007 MB / 241 MB |

## What would Apple do

Xcode Cloud and Bazel keep every action's output keyed by its inputs, so a merge builds only what it changed.
The repository already caches dependencies that way; the workspace crates get the same treatment.

## Frontier

| Mechanism | Who | What it buys | Cost | Fit here |
|---|---|---|---|---|
| Action cache keyed by input digests | Bazel remote cache | unchanged actions never run | a store and hermetic rules | the layer, keyed by commit and source blobs |
| Compiler-call cache | sccache, kache | dependency units across machines | a download per unit | kept for dependencies on `main` (ADR 0086) |
| Whole target dir, workspace units cleaned | Swatinem/rust-cache | dependency units | workspace units rebuilt every run | kept under the layer |

Sources: https://bazel.build/remote/caching, https://github.com/mozilla/sccache, https://github.com/Swatinem/rust-cache.
Ours turns the workspace compile of a pull request from 155 s into 2 s on a matched build.

## Decision

1. `hosted-rust` takes `workspace-cache`. It restores `v0-ws-<family>-<os>-<deps hash>-<commit>` by prefix, unpacks it
   over the dependency build, and dates every laid file one instant two seconds ago, whatever clock saved it. Each
   tracked source whose blob matches the layer's record takes 2000-01-01, so cargo reads it as older than its unit;
   every other tracked file takes the second after the layer and rebuilds. Links are never dated. A layer that cannot
   be read whole is deleted, and the row builds as today.
2. On a `main` push `kache-report` packs the units of every workspace package and target name, plus the record
   (`git ls-files -s`), and saves it. A dirty tree packs nothing. After a lay, cargo runs with mtime-on-use and the
   pack keeps only the units whose fingerprint it read, so a unit no build checked never enters a newer record.
3. An `it_group` row neither reads nor saves a layer: its cfg is outside cargo's fingerprint, so one group's units
   would pass for another's.
4. `cache-budget.yml` reads the repository cap from the API (30 GB from 2026-12-18), keeps the newest layer of each
   family, and, once every saving workflow ran on one commit, sheds layers oldest first before it fails on dependency
   caches.

## Alternatives rejected

- **Content freshness.** Exact, but each switch of the mode rebuilt all 52 workspace units on toronto, and it is a
  nightly flag every developer's tree would have to carry.
- **kache for workspace units.** Each hit costs a 1.1 to 1.4 s download; a slice built in 229 s against 63 s.
- **Build once, test from an archive.** It removes the duplicate builds but puts one full build ahead of every test row,
  about 200 s on a cold toolchain, so a bump still misses the wall. The layer shortens that build too, so it stays open.

## Consequences

- The layers add about 1 GB at zstd -3 across 7 families, beside 9.7 GB of dependency caches. Under pressure they go first, so a
  row falls back to today's build. The repository cap is 30 GB from 2026-12-18 (enterprise ceiling 50 GB).
- A pull request's first row after a toolchain bump still builds cold; the next `main` push saves its layer.
- One unit (`lgwks_std`) rebuilt in 2 s for a reason the fingerprint log did not name.

## Correspondence

Refines ADR 0086 (one compile cache) and ADR 0127 (the CI routes). Keeps both.

## Verification

`the_layer_packs_every_workspace_unit_and_no_dependency`, `the_layer_lays_over_the_dependency_build_and_only_a_saving_run_names_it`,
`a_job_without_a_layer_to_save_packs_nothing`, `an_it_group_row_never_reads_another_groups_layer`, the `gate-parity` lane.
No test holds the order in which the pruner sheds layers.
