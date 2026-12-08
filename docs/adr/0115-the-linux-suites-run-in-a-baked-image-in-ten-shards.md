# ADR 0115: the Linux suites run in a baked image, in at most ten shards

Status: **proposed**, 2026-12-08. The Director answered the question in session 047febb1-5107-a1c8-3c4a3a15390e with
"10 full shards, baked image (Recommended)". The lead records `Status: accepted`, the `Approved-By` line with the tool
id, and `Director answer` before merge: the builder's brief carried the answer, not the tool id.

Stakeholders: the Director (CI minutes, "under 50k minutes a month" across the estate); every author who waits on a
pull-request run; the lead who reviews and merges.
Concerns: wall time of a pull request; job minutes billed; a pin that drifts between the image and the files it repeats.
Requirements: R13
Viewpoint: the person who opens a pull request and waits for the required checks.
Elements and relations: `.github/ci-image/Dockerfile` (the image); `.github/workflows/ci-image.yml` (builds a new tag
once); `.github/actions/hosted-rust` (installs only what the row lacks); `changes` job output `image`; the `tests_linux`
matrix of `ci.yml`.

## Context

ADR 0086 made each Linux shard build what it runs: 36 shards, each with its own `hosted-rust` setup. Run 48083894659
(a pull request, 2026-12-08) spent 97.9 of its 122 job minutes in those 36 jobs. Each job took 163 s on average, and
about 110 s of that was setup: the pinned nightly, its components, nextest and sqlite3, installed 36 times. The 36
jobs hold a 36-way fixed cost that the work does not need.

## Frontier

nextest builds once and runs partitions from the archive, so the build is paid once, not per partition
(https://nexte.st/docs/ci-features/archiving/). Bazel keeps toolchains and outputs in a remote cache so a worker starts
warm (https://bazel.build/remote/caching). A container job that starts from an image holding its toolchains is the same
move at the runner: the pull is one layer fetch on a runner-local network, not an install.

Strategic fit: the mission line "Logic OS replaces Microsoft's stack by 2027-03-21" is a build-and-test load on these
crates; the Director's order of 2026-12-08 caps all estate CI at 50k job minutes a month, and this repo's `ci` workflow
is about 85k of 174k.

## Decision

1. `.github/ci-image/Dockerfile` builds `ghcr.io/logical-works-inc/lgwks-ci:<tag>` on `rust:1.100.0-trixie` (its
   util-linux 2.41 `setpriv` applies Landlock, #337) with the pinned nightly, its components, cargo-nextest and sqlite3.
   The tag is the first 16 hex digits of the Dockerfile's SHA-256, so a tag never changes meaning.
2. `ci-image.yml` builds a tag that does not exist, smoke-runs it, and pushes it, on a push to `main` that changes the
   Dockerfile and on a same-repository pull request. A tag that exists is never rebuilt.
3. `ci.yml` asks the registry anonymously, as a job container pulls. A tag it can pull is the row's image. A tag it
   cannot pull falls back to `rust:1.100.0-trixie`, and `hosted-rust` installs into that image as before.
4. `hosted-rust` installs the toolchain and nextest only when the image lacks them at the pinned version.
5. The `tests_linux` matrix has at most ten rows. A row may build several groups into one `it` binary
   (`it_group: "g3,g4"`). Rows stay under about 230 s so the pull-request job timeout of 5 minutes holds.

## Alternatives rejected

- Keep 36 shards. 70% of each shard is setup, paid 36 times. A baked image alone saves about 100 s a job, but the 36
  runner starts and checkouts remain.
- Build once, archive, run partitions on 36 runners. It pays an artifact upload and download per shard and keeps the
  runner-start cost; the Director's answer chose full shards.
- Pin the image by a moving tag such as `latest`. A pull request would run in an image its own change did not
  select; the hash tag cannot.

## Consequences

The first pull request that moves a pin runs in the plain image until `ci-image.yml` has built the new tag. The image
is a new registry artifact the estate owns (packages: write, this repository only).

The decision reverses if any shard's p95 passes 270 s over a week of runs: the packing is then too dense, and the
row count rises until it does not.

## Correspondence

Refines ADR 0086 (the "build where you test" layout is replaced; the routing by crate graph stays), ADR 0042 and ADR
0066 (the two-speed pull-request and main layout and the 5-minute wall are unchanged). `crates/lgwks-deps/INVARIANTS.md` INV-CI-IMAGE-1.

## Verification

- `ci_image::the_image_pins_what_hosted_rust_installs`: the Dockerfile's release, nightly and nextest equal
  `gate-lanes.toml`, `rust-toolchain.toml` and the action.
- `ci_image::a_row_in_the_image_installs_nothing_and_a_bare_runner_installs_everything`: the install steps skip on a
  matching image and run on a bare runner.
- `ci_image::a_row_runs_in_the_baked_tag_it_can_pull_and_in_the_plain_image_when_it_cannot`: the fallback.
- `ci_image::the_image_workflow_builds_a_new_tag_once_and_only_from_this_repository`.
- `check-gate-parity` (lane `gate-parity`): `ci-image.yml` is held to the hosted-runner rules.
