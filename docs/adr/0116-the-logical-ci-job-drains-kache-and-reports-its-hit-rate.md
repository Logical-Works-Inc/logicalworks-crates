# ADR 0116: the logical_ci job drains kache and reports its hit rate

Status: **accepted**, 2026-12-08
Approved-By: AskUserQuestion 047febb1-cfa4-5107-a1c8-3c4a3a15390e/toolu_01PXYuhKWYBmH3fRxdF8VZ7t
Director answer: "Accept (Recommended)"

Stakeholders: every author who waits on the `logical_ci` check; the lead who reviews and merges.
Concerns: wall time of the macOS job, 853 s on average and 1,528 s at the peak (30 days, Actions API), about 6,500
job minutes a month on every pull request and every push to `main`; a verdict that has never been GO.
Requirements: R13
Viewpoint: the person who opens a pull request and sees `logical_ci` run for 14 to 25 minutes.
Elements and relations: `.github/workflows/logical_ci.yml` (the job); `.github/actions/kache-report` (drains the
queue and prints the hit rate); `.github/actions/hosted-rust` (sets kache up as the compiler wrapper); the pinned
engine, logical_ci v0.4.11, which this ADR leaves alone.

## Context

Main push run 48125660067 (2026-12-08), step by step: `Prepare this repository's Rust` 32 s, `Build what the compile
lanes start from` 668 s, `Run ci and keep the sealed record` 399 s. The dependency cache hit exactly (key
`b9a246f97ca5`, 598 MB, "Cache up-to-date"). The build still took 668 s. rust-cache holds dependencies and cleans
workspace crates, so the six workspace crates compile on every run: 4 m 42 s for the first build, 5 m 37 s for the
third.

kache serves a unit by its inputs. A job that publishes to it is the only way a pull request reads one. This job sets
kache up as the compiler wrapper and never stops it. The log ends with "Terminate orphan process: pid (kache-engine)",
so the uploads still queued when the job ended were lost. The job prints no hit rate, so no one could see that.

Pull-request run 48165526287 printed it once the report step ran: 164 of 883 crates from cache, all from the job's
own local store, and "0 ok, 700 failed" remote downloads (`downloading v3 pack`). The workflow's token is
`permissions: contents: read`. ci.yml grants `packages: write` because kache's store is a GHCR package. Without it
no download of this job succeeds and no upload from a main run can. No main run of this job has filled the store.

The verdict is not GO. Of the last 40 completed runs over 300 s, 0 are GO, 35 are UNMEASURED (exit 2) and 5 are NO-GO.
A02 passes in 75 s. A10 (`ci/regression`) runs `cargo nextest run --workspace` with a test filter. A11
(`ci/fault-tolerance`) runs a scoped nextest. Both are killed at about 395 s of the 420 s budget. `plan --builds`
prints A02's targets, the loom build and A11's build. It prints no build for A10. So A10 compiles the workspace cold
inside its lane, beside A11, on 3 slots.

## Frontier

nextest builds once and runs partitions from the archive (https://nexte.st/docs/ci-features/archiving/); a remote
cache keyed by a unit's inputs lets a worker start warm (https://bazel.build/remote/caching). Both end in one place:
the output of a unit exists once, outside the job that compiled it.

Strategic fit: the Director's order of 2026-12-08, "ALL CI SHOULD BE FAST, EFFICINET AND META CHECKING WHERE POSSIBLE",
and "I WANT ENTIRE CI TO BE UNDER 5 MINUTES IDEALLY".

## Decision

1. `logical_ci.yml` declares `packages: write`, as ci.yml does and for the same reason: kache's store is a GHCR
   package. kache writes it from a `main` push or the merge queue only, and a fork's pull request gets a read-only
   token whatever the file says. The job already skips a fork's pull request.
2. `logical_ci.yml` ends its builds with `./.github/actions/kache-report` (`if: always()`, `continue-on-error`). On
   `main` it drains the upload queue for 30 s, so the next pull request reads the units; on every ref it prints the
   hit rate to the log and the job summary, the number any later change to this job is measured by.
3. The pinned release, its public key and the verifier hash stay as they are.

## Alternatives rejected

- A same-input skip: key the job by the hash of the files `plan --builds` reaches, the release and this workflow, and
  skip it on a green record from `main`. No run is GO, so a green record never exists, and the key lacks A10's
  selection, which is the tests the commit changed. A main push is a new tree each time. It is built only after a
  run is GO.
- A prebuild of A10's `--workspace` build in this job. `plan --builds` should print it (a gap in the engine, not in
  this repository), and the parity rule that refuses an unscoped `--no-run` stands until the engine prints the build.

## Consequences

Main's next run of this job holds the first drained uploads; a pull request that follows reads the units of every
crate it did not change. A pull request's own run cannot show the writes, since a pull request only reads the store
(ADR 0086), so the effect is measured on the first main run after merge.

## Measured

To be filled from the first pull-request run, which prints the hit rate, and the first main run after merge.

## Correspondence

Refines ADR 0029 (the verdict runs in this repository) and ADR 0086 (kache, one store, written by `main`).
`crates/lgwks-deps/INVARIANTS.md` INV-CI-LCI-KACHE-1.

## Verification

- `workflow_idle_sleeps::the_logical_ci_job_drains_kache_after_the_engine_whatever_it_did`: the step runs
  `kache-report` with `if: always()`, after the engine's step and before the verdict report.
- `workflow_idle_sleeps::the_logical_ci_verdict_never_fails_the_job`: the new step continues on error.
- `check-gate-parity` (lane `gate-parity`): the inline gate still names one release and its prebuild rules.
