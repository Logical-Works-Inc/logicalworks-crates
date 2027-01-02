# ADR 0137: every job saves its build, and main starts from its nearest one

Status: **accepted**, 2027-01-01.
Approved-By: AskUserQuestion ef2167b1-9b64-52c1-969b-aea53037acdf/toolu_01Qn3R9xRDyKj5drwQW3U9yP
Director answer: "Accept ADR 0137 (Recommended)"
Node: cicache
Decision: every job of `ci.yml` saves its dependency build and its workspace layer from `main`, `main` itself starts
from its nearest build after a lockfile move, and it drops what it did not read before it saves.
Candidates: every job saves (the workspace lint after an edit to one test file: 148 s to 1 s); only jobs past 150 s
save (ADR 0041: about 600 unchanged crates compiled on a pull request that edits one test file); only `main` starts
warm (`main` after a lockfile move: 566 s against the queue's 255 s, and each pull request stays as it is).
Reverses when: the saved set passes the 29 GiB budget.

Stakeholders: the Director; every agent that opens a pull request here; the merge queue.
Concerns: time to merge, the 330 s wall, the repository cache cap.
Requirements: INV-CI-SPEED-1, INV-CI-CACHE-1.
Viewpoint: the CI viewpoint, one row per job of `ci.yml`.
Elements and relations: `hosted-rust` (restore, lay, stamp), `kache-report` (trim, pack, save), `cache-budget.yml` (prune).

## Context

ADR 0041 was written for a 10 GB cap. A job under 150 s cold saved nothing, so that the long jobs stayed warm. The cap
is 30 GB since 2026-12-18, and the saved set held 9.2 GB in 27 entries on 2027-01-01.

| Measure | Value |
|---|---|
| Third-party units clippy compiled on run 53191216807, which edited one test file | 387 |
| The docs job, same run | 211 |
| `main` after a lockfile move (run 53191320632) against the queue run of the same tree | 566 s, 255 s |
| The macOS GPU row in those two runs | 837 units in 532 s, 17 units in 174 s |
| An `it` group row compiling the workspace crates again: Linux, macOS | 46 to 85 s, about 150 s |
| Queue runs of the last 40 that failed on time alone | 11 |

Measured on a 4-core ARM host, 2027-01-01, through the two actions' own steps, after an edit to one test file:

| Build | Nothing kept | Third-party build kept | The layer laid too | Layer, packed |
|---|---|---|---|---|
| The workspace lint | 148 s, 310 units | 58 s, 10 units | 1 s, 1 unit | 18 MB |
| `it` groups g3 to g5, a file they build | 210 s, 222 units | 134 s, 5 units | 71 s, 1 unit | 60 MB |
| The same row, a file of group g8 | 209 s, 222 units | 133 s, 5 units | 1 s, 0 units | 60 MB |

## What would Apple do

Xcode Cloud keeps each workflow's derived data and hands it to the next build of that workflow. No workflow is judged
too short to keep.

## Frontier

| Mechanism | Who | What it buys | Fit here |
|---|---|---|---|
| Every action cached by its inputs | Bazel remote cache | no unchanged action runs, in any job | the rule taken: every job saves |
| One target folder per job, trimmed by package name | Swatinem/rust-cache | the third-party build | kept, with a trim by what cargo read |

Sources: https://bazel.build/remote/caching, https://github.com/Swatinem/rust-cache.

## Decision

1. No job of `ci.yml` passes `save-cache`. Each saves its dependency build from `main`.
2. Every job takes the workspace layer of ADR 0128 but two. The docs job runs a stable cargo, which does not mark the
   units it reads. The one build `miri_unsafe` caches is the benchmark workspace's.
3. A row that selects `it` groups names them in `workspace-group`. Its layer is kept under the groups and the wrapper's
   own source, because cargo fingerprints neither.
4. After a lockfile move `main` restores its nearest build, as a pull request does. Cargo then dates each unit it reads,
   and a job that passed drops the rest before it saves. rust-cache trims by package name alone, so without this every
   version a lockfile ever held would stay in the entry.
5. `main` still starts empty in three cases. A stable toolchain's build cannot be trimmed, and no old unit fits the warm
   run of a new nightly. The steps of `logical_ci.yml` continue on error, so its job status hides a build cut short.

## Alternatives rejected

- **Only `main` starts warm.** It ends the red `main` after an update. Each pull request still compiles the same crates.
- **Keep the 150 s rule.** It saved room that is no longer short.
- **Trim by age.** A dependency's files keep their first date, so a unit in use looks old.

## Consequences

- A change to the cache shows its effect one `main` run later, because only `main` saves.
- The saved set grows. `cache-budget.yml` sheds workspace layers first and fails past 29 GiB.
- The docs job compiles its third-party crates again on `main` after a lockfile move.

## Correspondence

Supersedes ADR 0041, whose pruner it keeps, and point 3 of ADR 0128. Refines ADR 0036: `main` restores its nearest build
too. Described in `docs/workflow/ci-layout.md`.

## Verification

`every_ci_job_saves_its_build_and_the_cache_holds_its_budget`, `every_ci_job_takes_the_layer_and_a_grouped_row_keeps_its_own`,
`a_grouped_row_reads_only_the_layer_of_its_own_groups_and_wrapper`,
`main_drops_the_units_an_older_lockfile_left_and_no_build_read`, `a_moved_lockfile_restores_mains_nearest_build`.
