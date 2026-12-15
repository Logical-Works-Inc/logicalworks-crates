# ADR 0127: a pull request runs what has caught defects, and the merge queue runs the rest

Status: **accepted**, 2026-12-15.
Approved-By: AskUserQuestion 0d5e2702-6de6-5611-b6bc-30888fd12afb/toolu_01PXSYVyCgTcp4pLmxSqHmmo
Director answer: "Accept ADR 0127 (Recommended)"
Node: ci
Decision: a pull request runs the gate, the lints, the rows that failed a pull request and the `queue` rows of each crate it changes; the merge queue runs every job; slices that rebuilt one suite are merged.
Candidates: yield and owner presubmit with the full suite in the merge queue (about 72 runner-minutes a pull request); postsubmit with auto-revert (17 of 19 main runs red today); crate-graph selection alone (7% fewer rows); the layout tuned (about 95 runner-minutes, main still red).
Reverses when: a `queue` row evicts more than 1 in 10 queued pull requests in a week, or the required rows end past 300 s at p50.

Stakeholders: the Director; every agent that opens a pull request here; the release train.
Concerns: compute per pull request, time to merge, and a red change reaching `main` or a release.
Requirements: INV-CI-SPEED-1, INV-CI-ROUTE-1, INV-GOV-1.
Viewpoint: the CI viewpoint, one row per job of `ci.yml`.
Elements and relations: the `changes` job and its `own` output; the `tests_linux` rows and their `queue` field; the verdict's QUEUE_ONLY; the merge queue rule of the `main` ruleset.

## Context

Measured 2026-12-15 over the last 40 pull request runs and 19 `main` runs of `ci.yml` (runs 49458104282 to 49579520013):

| Measure | Value |
|---|---|
| Push to the last required row, p50 / p95 | 236 s / 323 s |
| Runner-minutes a pull request, p50 / p95 | 115 / 122 (149 / 157 billed) |
| Jobs a pull request runs | 61 |
| Linux test rows: build / runner and container / tests | 46% / 30% / 21% of 64 runner-minutes |
| Pull request runs with a red job | 37 of 71 |
| Rows that failed no pull request in 71 runs | 14 Linux rows, the doc tests, the no-default suite, the simulation evidence |
| `main` runs red | 17 of 19, the last 15 in a row |
| Runs on the `merge_group` event | 0 |

ADR 0086 made the platform matrices QUEUE_ONLY, but the `main` ruleset holds no merge queue rule. So they ran only after merge.
Commit 5c8d22b5a (#1286, the lgwks_std 8.0.0 cut) broke `wasm32-wasip1` in `lgwks_std::legacy::cfb` (#1333).
Every `main` run since is red, and the release was cut from it. The bot route (INV-CI-ROUTE-1) fired on 0 of 69 runs.
Crate-graph selection would cut 7% of rows over the last 40 merged pull requests: the crates form one chain, `lgwks_std` to `drishti`.
Ten workspace slices each built the same suite for 75 s to run 22 s of tests.

## What would Apple do

Swift gates every non-trivial merge on a full run on every platform (`@swift-ci Please test`), and its post-merge bots only watch.
WebKit runs its EWS queues on each pull request before landing.
So the full suite gates the merge, and a pull request gets fast, high-yield checks first.

## Frontier

| Mechanism | Who | What it buys | Cost | Fit here |
|---|---|---|---|---|
| Affected targets presubmit, milestones postsubmit | Google TAP | 150 M test runs a day; of 5.5 M affected tests 63 K ever failed (1.23% found a break) | culprit finding after a milestone, up to 9 h late | the yield rule |
| Predictive test selection | Meta | a third of affected tests, over 99.9% of faulty changes caught, 2x efficiency | a trained model | the yield rule without a model |
| Always-green queue with speculation | Uber SubmitQueue | `main` green; iOS master was green 52% of a week before it | speculative builds | the GitHub merge queue |
| PR subset, full suite in a queue | Rust bors | about 40 min PR checks; full run about 2 h on the merge commit; about 10 merges a day | one build at a time | the GitHub merge queue, batched |
| Affected tests, CI-only tests after submit | Chromium CQ | median trybot under 40 min, p90 about 1 h | gardeners for CI-only breaks | the `queue` rows |
| Batched queue, flake tolerance | Shopify | batches of 8, 3 in CI at once | a flaky queue run | batch size and concurrency |
| Remote cache | Bazel | outputs reused across machines | a store | kache, ADR 0086 |

Sources: https://research.google/pubs/taming-google-scale-continuous-testing/, https://arxiv.org/abs/1810.05286,
https://blog.acolyer.org/2019/04/18/keeping-master-green-at-scale/, https://rustc-dev-guide.rust-lang.org/tests/ci.html,
https://chromium.googlesource.com/chromium/src/+/HEAD/docs/infra/cq.md, https://shopify.engineering/successfully-merging-work-1000-developers,
https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue,
https://github.com/swiftlang/swift/blob/main/docs/ContinuousIntegration.md, https://bazel.build/remote/caching.
Ours beats Rust's PR loop by 10x on wall (236 s against about 40 min) and keeps its full-suite merge gate.

## Decision

1. The `changes` job writes `own`: each crate a changed path lies in, `lgwks-bot` for every path the bot suite
   reads, or ` all ` for a workspace build input, a workflow, `scripts/` or a failed listing.
2. A `tests_linux` row that failed no pull request in the 71 runs carries `queue: <crate>`. A pull request runs it only
   when `own` names that crate or ` all `. The no-default suite runs on a pull request only when `own` names `lgwks-bot`.
3. The doc tests and the simulation evidence join QUEUE_ONLY. The Linux receipt is recorded where every bot row runs.
4. The workspace suite runs in 6 slices, not 10; bot-it scale and surface in 2, not 4; refusals in 2, not 3.
   Four workspace slices held 275 to 588 s of tests each (Oracle, 2026-12-15), and a slow runner put one at
   296 s (run 49617248356); six hold 164 to 404 s. A slice still holds one whole test: `sim_release_cut`, 123 s.
5. The `main` ruleset requires the merge queue, so every QUEUE_ONLY job and `queue` row passes before a commit lands.
6. The Linux rows compile through kache only on a `main` push. Through it a slice built in 229 s against 63 s
   without (run 49572501339), and 50 `main` rows ran past 280 s, so a queue run would pass its 5-minute limit.
7. `own` names `lgwks-gpu` for `crates/lgwks-gpu`, as for any crate, so the job that builds that crate on macOS and
   Windows (ADR 0123) can select on it.

## Alternatives rejected

- **Postsubmit with auto-revert.** It is today's layout without the revert, and `main` was red for 15 runs.
  A revert also drops the innocent changes of a batch.
- **Crate-graph selection alone.** 7% fewer rows, because every crate depends on `lgwks_std`.
- **The layout tuned.** Point 4 alone saves about 16 runner-minutes and leaves `main` red.

## Consequences

- A pull request that changes no `queue` crate spends about 57 runner-minutes, one that changes `lgwks_bot` about 92.
  These are estimates from the measured row costs. With 4 workspace slices, the run that touched every crate measured 84.
- A defect only a `queue` row catches evicts its pull request from the queue, one queue run later.
- Point 5 is a ruleset change the Director approved after #1333. This change merges only through the queue: merged
  before it, a pull request would skip the `queue` rows and QUEUE_ONLY jobs with nothing to run them before `main`.
- `main` must be green first: the queue fails every batch while the `wasm32-wasip1` break stands.
- A queue run compiles the slow tier cold, so it has `main`'s 15-minute job limit and a pull request keeps 5. Held to 5
  minutes, the queue-only Android target job was cancelled at 5 min 13 s (run 49643957205). `sim_job_limits` holds it.

## Correspondence

Refines ADR 0086. Keeps ADR 0011 (docs-only) and ADR 0042 (platform rows).

## Verification

`a_queue_row_runs_on_a_pull_request_that_touches_its_crate`, `a_row_that_caught_a_defect_runs_on_every_pull_request`,
`the_queue_runs_what_a_pull_request_skips`, `the_no_default_suite_runs_when_the_bot_suite_or_the_workspace_changes`,
`every_linux_row_step_after_the_checkout_reads_routed`, `sim_a_pull_request_runs_its_crates_rows_and_every_slice_once`,
`sim_no_workspace_slice_outlasts_the_longest_test`,
the `gate-parity` lane.
