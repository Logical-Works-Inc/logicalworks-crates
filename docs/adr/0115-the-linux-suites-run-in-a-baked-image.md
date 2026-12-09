# ADR 0115: the Linux suites run in a baked image, and the longest chain of a run is cut first

Status: **accepted**, 2026-12-08
Approved-By: AskUserQuestion 047febb1-cfa4-5107-a1c8-3c4a3a15390e/toolu_01PXYuhKWYBmH3fRxdF8VZ7t
Director answer: "Accept as measured (Recommended)"

The Director's first answer, "10 full shards, baked image (Recommended)", rested on a premise that did not hold: that
fewer rows save the minutes of a 50,000 a month budget. This repository is public, so its hosted minutes are free, and
the target is wall time. Measured against that target, ten shards lengthen the run. The accepted decision keeps
today's shard rows, the baked image, no kache on pull-request rows and `apps run` split in two. It takes the wall
from 271 s to 232 s, and it is reversed if a 10-row run walls under 232 s.

Stakeholders: every author who waits on a pull-request run; the lead who reviews and merges.
Concerns: wall time of a pull request; a pin that drifts between the image and the files it repeats.
Requirements: R13
Viewpoint: the person who opens a pull request and waits for the required checks.
Elements and relations: `.github/ci-image/Dockerfile` (the image); `.github/workflows/ci-image.yml` (builds a new tag
once); `.github/actions/hosted-rust` (installs only what the row lacks, and the `kache` input); the `changes` job
output `image`; the `tests_linux` and `clippy` jobs of `ci.yml`.

## Context

Run 48083894659 (a pull request, 2026-12-08) walled 271 s. No job queued: the peak was 49 concurrent jobs, the mean
wait 3.6 s and the longest 11 s. The wall is one chain, `changes` 19 s, then the slowest job, then the two verdict
rows 21 s. The slowest jobs, in seconds:

| Job | Seconds | Where it goes |
|---|---|---|
| `apps run` | 231 | start 21, toolchain 18, build 24, two tests of 150 each sharing four cores |
| `Clippy and scan (workspace)` | 229 | `cargo clippy --workspace` 215: 205 crates compiled, 525 hits at 1.1 s each |
| `apps clippy` | 211 | one test of 132 |
| `bot-rest` slices | 210, 199 | build 112, tests 30, start and toolchain 50 |
| workspace slices | 150 to 198 | build 107, tests 33, start and toolchain 50 |

A row's fixed part is 50 s: container start 21 to 24, checkout 3, `Pin Rust nightly` 18 to 23, prepare 3, stop 3 to 8.
Its build is 24 to 112 s whatever the slice count, because each row compiles the suite it runs. The nextest archive
was tried and left: its upload, second runner and download put 60 to 90 s between compile and tests (run 41671270220).

## Frontier

nextest builds once and runs partitions from the archive (https://nexte.st/docs/ci-features/archiving/); Bazel keeps
toolchains and outputs in a remote cache so a worker starts warm (https://bazel.build/remote/caching). The layout here
keeps the build in each row and removes what a row repeats that a warm worker would not.

Strategic fit: the Director's order of 2026-12-08, "ALL CI SHOULD BE FAST", and the correction that this public repo's
compute minutes are free, so its one target is the wall of a pull-request run, as fast as it goes.

## Decision

1. `.github/ci-image/Dockerfile` builds `ghcr.io/logical-works-inc/lgwks-ci:<tag>` on the base named by digest, with
   the pinned nightly, its components, cargo-nextest and sqlite3. The tag is the first 16 hex digits of the
   Dockerfile's SHA-256. The image removes the 18 to 23 s `Pin Rust nightly` step of every container row.
2. `ci-image.yml` builds a tag that does not exist, smoke-runs it, and pushes it, on a push to `main` that changes the
   Dockerfile and on a same-repository pull request. A tag that exists is never rebuilt.
3. `changes` logs in to the registry with the job token (`packages: read`) and asks for the tag; the rows pull it with
   the same token. A tag it can pull is the row's image. A tag it cannot pull falls back to the same base by the same
   digest, and `hosted-rust` installs into it as before. A baked row exports `CARGO_TERM_COLOR=always`, the one
   variable the toolchain action leaves, because the dependency key hashes every `CARGO*` variable: without it the
   baked rows keyed 577fa8e7c0ac against main's 5a1e37430be3 and rebuilt their dependencies.
4. The 36 rows stay. `apps run` is two rows, one per test, so each has four cores.
5. `hosted-rust` takes `kache`, on by default. A pull request only reads the store, and each hit is a 1.1 to 1.4 s
   download, so its rows run without it; `main` and the queue keep writing it. The workspace clippy leg runs without
   it everywhere: 112 s against 229 s with it, side by side in one run.

## Alternatives rejected

- Ten rows, the first answer. Each row would build the suite (107 s) and run a tenth of 2,000 s of tests, 200 s, after a
  50 s start: 350 s, past the 300 s wall. A slice carries the same build whatever the slice count, so fewer rows
  lengthen the wall. Seventeen rows, tried and reversed, is worse for the same reason.
- A skip of rows whose inputs already passed (a class of rows, keyed by the hash of their inputs). The change paths of
  the last 100 `ci` runs (42 pull requests) reach every class in 40 of them, so it shortens the wall of 2 runs in 42.
- The nextest archive built once and run on 36 runners: see Context.
- A moving base tag. A pull request could run in a base its own change did not select; the digest cannot move.

## Consequences

The first pull request that moves a pin runs in the plain image until `ci-image.yml` has built the new tag. The image
is a new registry artifact the estate owns (packages: write, this repository only). The package is private; the job
token pulls it, so no visibility change is needed. A public package would let a fork's run pull it too.

## Measured

Run 48083894659 is the baseline, run 48150371735 the plain image with the cuts, run 48157226227 the baked image.

| Run | Wall | Slowest row | Clippy workspace | `apps run` |
|---|---|---|---|---|
| 48083894659 (before) | 271 s | 231 s `apps run` | 229 s | 231 s |
| 48150371735 (cuts, plain image) | 238 s | 200 s `bot-saturation` | 105 s | 127 / 109 s |
| 48157226227 (cuts, baked image) | 232 s | 195 s `bot-saturation` | 102 s | 112 / 86 s |

With the image the workspace slices ran 104 to 169 s, against 150 to 198 s in the baseline run. The slowest row is
`bot-saturation`: a 100 s test on 43 s of build; `bot-it-g3` and `bot-it-g7` follow at 191 and 175 s.

## Correspondence

Refines ADR 0086 (each row builds what it runs; the routing by crate graph stays), ADR 0042 and ADR 0066 (the two
speeds and the 5-minute wall are unchanged). `crates/lgwks-deps/INVARIANTS.md` INV-CI-IMAGE-1.

## Verification

- `ci_image::the_image_pins_what_hosted_rust_installs`: the Dockerfile's base, nightly and nextest equal
  `gate-lanes.toml`, `rust-toolchain.toml`, the action and the fallback image of `ci.yml`.
- `ci_image::a_row_in_the_image_installs_nothing_and_a_bare_runner_installs_everything`: the install steps.
- `ci_image::a_row_runs_in_the_baked_tag_it_can_pull_and_in_the_plain_image_when_it_cannot`: the fallback.
- `ci_image::the_image_workflow_builds_a_new_tag_once_and_only_from_this_repository`.
- `check-gate-parity` (lane `gate-parity`): `ci-image.yml` is held to the hosted-runner rules, and each `apps` row
  selector the lane names is run by a row.
