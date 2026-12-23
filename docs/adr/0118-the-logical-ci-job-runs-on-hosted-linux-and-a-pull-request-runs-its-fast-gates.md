# ADR 0118: the logical_ci job runs on hosted Linux, and a pull request runs its fast gates

Status: **proposed**, 2026-12-09

Stakeholders: every author who waits on the `logical_ci` check; the lead who reviews and merges.
Concerns: wall time (620 s to 863 s a run, against the 300 s every gate owes); a verdict that has never been GO.
Requirements: R13
Viewpoint: the person who opens a pull request and sees `logical_ci` run for 10 to 14 minutes.
Elements and relations: `.github/workflows/logical_ci.yml` (the job); the pinned engine, logical_ci v0.4.12 here
(v0.4.11 before); `crates/lgwks-deps/tests/it/gate_runner.rs` (the tests that hold both).

## Context

The job ran on the hosted Apple-silicon runner. Runs 48213887178 (push, 620 s), 48209488797 (pull request, 780 s) and
48202729314 (push, 863 s). Run 48213887178 by step: `Prepare this repository's Rust` 37 s, `Build what the compile
lanes start from` 138 s, `Run ci and keep the sealed record` 399 s. A02 took 143 s and passed. A10 and A11 were killed
at 397 s of the 420 s budget: UNMEASURED, exit 2. No run of this job has been GO.

Two facts decide the design. First, v0.4.11's engine refuses `ci` on Linux: run 48229792085 on `ubuntu-24.04-arm` ended
in one second with "open containment: ... the run is refused until per-run key isolation lands". v0.4.12 (published
2026-12-06) contains the lanes there (logical_ci#566, #85): "lanes: contained; the state directory is hidden from
them under an empty tmpfs in a mount namespace of their own". Second, A11 is
`cargo nextest run -p lgwks_deps --run-ignored=all`, the whole `lgwks_deps` suite including the ignored tests. It ran
397 s on Linux (run 48231158312) and was killed at the budget, as it was on the Mac.

## Frontier

Bazel and Buck2 run a change's affected targets before the merge and the rest afterwards
(https://bazel.build/remote/caching); a presubmit holds what finishes in minutes, and the exhaustive run follows the
merge. The upstream engine decided the same: logical_ci#575 runs A11, "a report that never gates a merge", on a push to
`main` alone.

Strategic fit: the Director's orders of 2026-12-08, "ALL CI SHOULD BE FAST, EFFICINET AND META CHECKING WHERE POSSIBLE",
"I WANT ENTIRE CI TO BE UNDER 5 MINUTES IDEALLY" and "WHY R U RUNNING EXPENSIVE MAC OS JOBS AT ALL".

## Decision

1. `logical_ci.yml` runs on `ubuntu-24.04-arm`, free on this public repository, with the release's
   `logical_ci-linux-arm64` and `lci-verify-linux-arm64`. `LCI_PLATFORM` names the asset.
2. The pin moves to v0.4.12. The verifier's sha256 is `fbeae17ce868a65c6fe60ce14a9ac898a3a67db537aed37f407c891a1ac2a396`
   (`lci-verify-linux-arm64`). The release key is unchanged, and the seal step fails closed if the seal does not verify.
3. A step lifts Ubuntu's AppArmor limit on unprivileged user namespaces for the job, which the engine's mount
   namespace needs.
4. A pull request adopts the gate A02 (`LCI_GATES`). A push to `main` runs two jobs: A02 with A10, and A11 alone. A10
   ran on a pull request until 2026-12-23. Its 1.9 s below came from a change with no production file; with one, it
   rebuilds the workspace with the change reverted. In one job with A11, A10 was still building at the 398 s cap in 6
   of the 13 `main` runs where it took over 3 s (run 51225464897), and no other run gives that change's answer.

## Alternatives rejected

- Stay on the Mac with a faster cache: run 48213887178 was warm (a 138 s build) and still took 620 s, because A11 ran
  to its 397 s budget there.
- A pull request runs A11 too: 397 s of lanes alone, past the 300 s wall, on a lane that never gates a merge.
- Wait for v0.4.13: it is committed upstream and unpublished, and this change needs a published, signed release.

## Consequences

A pull request loses the A10 and A11 lines of its `logical_ci` report. The verdict never stopped a merge. A11 was
UNMEASURED on every run. A10 answered on some pull requests, and its answer now comes after the merge, from `main`.

## Measured

Run 48245439805 on head f578d7e (pull request 1246): `logical_ci GO (scoped: A02,A10)`, the first GO of this job.
`Prepare this repository's Rust` 10 s, `Build what the compile lanes start from` 470 s, `Run ci` 28 s (A02 27.9 s,
A10 2.0 s); the job took 8 m 38 s. The build is cold: only `main` saves a dependency build, and none exists yet for
Linux, so the pull request restored nothing ("Cache not found"). Run 48231158312 (all three gates, cold): A02 54 s,
A10 1.9 s, A11 killed at 397 s, UNMEASURED, 886 s.

The first `main` run after the merge, run 48374104902 on 8f23066, was still cold, and it saved the Linux cache.
`Build what the compile lanes start from` took 473 s and `Run ci` 398 s. A02 and A10 were GO, and A11 was UNMEASURED
at 398 s of its 420 s budget. The job took 911 s, and `main`'s `ci` run on that commit took 295 s.

Warm, the next pull request (run 48383233778, pull request 1250) restored that cache. `logical_ci GO (scoped:
A02,A10)`, 14.8 s of lanes: `Prepare this repository's Rust` 18 s, the build 66 s (470 s cold), `Run ci` 15 s. The
job took 115 s, under the 300 s every gate owes.

Those pull requests changed no production file. Of 51 pull request runs up to run 51222961350, the median was 442 s,
the longest 781 s, and 37 passed 300 s. In the 39 that changed production files, the reverted tree of A10 did not
compile 34 times, failed a new test twice, passed every new test twice, and was not built once. In run 51222961350 A10
cost 266 s of lane and a workspace build of 141 s; without them the job is about 137 s, an estimate from its step times.

## Correspondence

Refines ADR 0029 (the verdict runs in this repository) and ADR 0116 (the job reports kache's hit rate).
`gate_runner.rs` replaces its macOS pin, whose reason (logical_ci#85) is closed.

## Verification

- `gate_runner::the_logical_ci_gate_runs_on_hosted_linux_with_the_linux_engine`: the runner, the platform and the
  macOS controls.
- `gate_runner::a_pull_request_runs_the_fast_gates_and_main_runs_every_gate`: the `LCI_GATES` expression.
- `gate_runner::adr_0118_cites_only_tests_that_exist`: each test this record cites in `gate_runner.rs` exists.
- `workflow_idle_sleeps::the_logical_ci_verdict_never_fails_the_job`: every step continues on error and the engine
  runs only after its seal verifies.
