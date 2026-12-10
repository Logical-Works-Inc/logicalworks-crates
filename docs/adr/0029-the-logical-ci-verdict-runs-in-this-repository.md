# ADR 0029: the logical_ci verdict runs in this repository

Status: **accepted**, 2026-11-12. The Director's order was "I DO NOT FUCKING UNDERSTAND WHY YOU
MENTION BLOCKERS YOU CAN JUST FUCKING FIX."

Stakeholders: the Director; a contributor whose pull request waits on the `logical_ci` check; logical_ci's owners.
Concerns: a required verdict that never ran; a private product that must stay private.
Requirements: R13
Viewpoint: the gate viewpoint, one row per CI job and the release bytes it executes.
Elements and relations: `.github/workflows/logical_ci.yml`, the signed logical_ci v0.4.12 release, the `LOGICAL_CI_TOKEN` repository secret.

## Context

`logical_ci.yml` called `Logical-Works-Inc/logical_ci/.github/workflows/gate.yml@v0.1.0`. This
repository is public and logical_ci is private. GitHub never lets a public repository call a
private reusable workflow, so every run since #865 failed in 0 s with no job started. The call
also passed no `LOGICAL_CI_TOKEN`, which gate.yml requires to download the release.

## Decision

1. **The gate's steps run here.** `logical_ci.yml` carries logical_ci's gate.yml at
   `d0daddd2` on its linux-arm64 asset, pinned to the signed logical_ci v0.4.12 release, and
   installs cargo-nextest 0.9.149 unless the runner holds it (first `75a0a1f5` and v0.2.0, then
   `05cc9689` and v0.3.0, then v0.4.1, v0.4.2 and v0.4.3). It keeps that file's release key pin,
   its verifier sha256 pin and its order: refuse an unpinned gate, download, check the verifier,
   verify the seal, then `plan --new`, `init` and `ci` for tenant `crates` at hardness C.
2. **A missing token is named.** The download step refuses with `LOGICAL_CI_TOKEN is not set on
   this repository` before it calls `gh`.
3. **A fork's pull request skips the job.** GitHub hands a fork no secret, so the job could only
   fail at the download.
4. **No workflow calls another repository's.** `check-gate-parity` gains rule 8 and now holds
   every workflow, not only `ci.yml` and `pages.yml`, to rules 5 and 8.

## Alternatives rejected

- **Making logical_ci public.** It is a private product, and every other product depends on its
  code staying private.
- **A self-hosted runner.** Its runner would run a public repository's code on the Director's Mac.
- **Removing the job.** The verdict is the one the Director ordered in #802.

## Consequences

- The inline copy drifts when logical_ci re-pins. The header names the commit it copies, and a
  re-pin changes `LCI_RELEASE` and both pins here in one commit.
- The job runs on `ubuntu-24.04-arm`: v0.4.12 ships a linux-arm64 pair and contains lanes there
  (logical_ci#566). v0.4.11 and v0.4.3 refused `ci` on Linux before any lane ran (runs 48229792085
  and 44148839889). ADR 0118 moves the job, and
  `the_logical_ci_gate_runs_on_hosted_linux_with_the_linux_engine` holds it there.
- v0.3.0's loom run built every member in release, though lgwks_std alone models loom. A02
  sealed UNMEASURED when its lane ended at 397.9 s (run 43244596498). v0.4.1 builds only the
  modelling packages, and on this tree its property-and-loom gate holds in 82.42 s, 2.46 GB peak.
- With v0.4.1 the lane still ended at 397.1 s (run 43273499037): the engine compiled into its
  own cache directory, which no rust-cache entry holds. `LOGICAL_CI_TARGET_DIR` puts its builds
  in the workspace target that hosted-rust restores, and `show` prints each lane's output.
- `show` named the cost: cold, `cargo nextest run` was killed at 397.8 s (run 43278464658),
  while the 26 property tests take 1.6 s and a built target runs the lane in 43.4 s. The job
  builds the lane's test targets with the same command first, so the lane runs on them.
  On the hosted Mac that build took 234 s cold and A02 sealed GO in 50.2 s of 420 s (run
  43280694006); the job took 308 s in all until main's post-job save warms the build.
- That prebuild was `nextest --no-run`, which compiles all 51 test binaries whatever the
  filter. On the next run it outlasted the job's 10 minutes (run 43282569391). v0.4.2's
  lane builds only the targets that hold a property test, 5 of the 51, so the job dropped
  the prebuild. Cold on a 3-core hosted Mac it was still killed at 394 s (run 43300556873).
- The job compiles the lane at `ci-it`'s levels: `CARGO_PROFILE_TEST_OPT_LEVEL=0` and a
  `$CARGO_HOME/config.toml` with dependencies and lgwks_bot at 1. The test profile builds
  dependencies at 3. Cold with sccache off and 3 jobs, the gate fell from 264.8 s wall and
  664 s CPU to 167.5 s and 425 s. The job sets `RUSTC_WORKSPACE_WRAPPER` empty too, as every
  ci.yml test job does, so clippy-driver lints nothing in the lane. A02 sealed GO on a hosted
  Mac (run 43311128463) and UNMEASURED at 397 s on a 3-slot one (run 43313551426).
- v0.4.3 widens the build only for a file that names a property test by its path, `fn` or
  `mod`, which drops lgwks_macros and seven targets here: cold, 264.8 s to 242.8 s. On a
  3-slot hosted Mac its compile still ran past the 392.8 s cap (run 43315235672), so the job
  builds the lane's own 5 targets first with `--no-run`, the selection the engine printed,
  and the lane runs on them inside the job's 10 minutes.
- The pinned release builds the loom probe in the run's scratch, so the build is cold on every
  run. On main, A02 sealed UNMEASURED that way (run 45381300749).
- The v0.4.9 release keeps that build warm. Its A11 lane runs the whole workspace with ignored
  tests, and its A02 lane selects 12 targets. Both lanes were killed at 396 s (run 45392276274).
- v0.4.10 scopes A11 to the members a change reaches and their dependents, and a docs or
  workflow change runs nothing (logical_ci#549). Its `plan --builds` prints each build the
  lanes start from, with the target each lane builds in. The job runs that list before `ci`,
  so no hand-written list goes stale. `check-gate-parity` refuses a job without that step.
- On its first run A02 passed in 60.7 s and A10 in 6.5 s. Cold, the printed builds took
  12.3 min, and the 15-minute cap cancelled A11 91 s in (run 45442648134). A cancelled job saves
  no cache, so the cap is now 25 minutes: setup, the cold builds, the 420 s budget, the upload.
- v0.4.10's A11 reach here was still the whole workspace, as `.cargo/audit.toml` is in no member.
  It sealed UNMEASURED at 398 s of 420 s (run 45455712893). v0.4.11 (logical_ci#560) follows a
  path in no member to the members that name it, and the reach is `lgwks_deps`.
- v0.4.1's seal names all four binaries, and `lci-verify` exits 2 with the macOS pair alone, so
  the download takes every `logical_ci-*` and `lci-verify-*` asset (13.7 MB).
- The engine compiles this repository, so the job first runs `.github/actions/hosted-rust`:
  on a bare runner `.cargo/config.toml`'s ld64.lld link failed every compile in 30 s and A02
  sealed NO-GO (run 43242590489).
- The policy gates A02, and `ci/property-and-loom` probes cargo-nextest first. Without it the hosted
  run sealed UNMEASURED in 142 ms (run 43232168262). With nextest 0.9.149, `ci` on 0531bb6
  returns GO with A02 passed, in 153.5 s wall and 2.35 GB peak RSS on the logical_ci Mac.
- The verdict never stops a merge (Director 2026-11-24). Every step continues on error, and the
  last step reports GO, NO-GO or UNMEASURED with exit 0. The engine runs only after its seal
  verifies. `the_logical_ci_verdict_never_fails_the_job` holds it.

## Correspondence

Refines #802 and #865, which first called the gate. Relates to ADR 0028, the budget the job's
25-minute cap sits under.

## Verification

- The `gate-parity` lane's rule 8 refuses a `uses:` of another repository's reusable workflow
  in any workflow, by its line: `a_call_to_another_repositorys_reusable_workflow_is_refused`
  and `every_workflow_the_checker_reads_is_held_to_rule_8`.
- The `logical_ci` job on every push to main and every same-repository pull request. Its last
  step prints `logical_ci GO`, NO-GO or UNMEASURED, and the job passes on each of them.
- A swapped verifier fails `Pin the verifier`, and a swapped release fails `Verify release plan
  and seal`. Then the engine does not run, and the report says UNMEASURED.
