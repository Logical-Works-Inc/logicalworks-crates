# ADR 0117: a pull request runs the docs rows when a rustdoc input changes

Status: **accepted**, 2026-12-09
Approved-By: AskUserQuestion 047febb1-cfa4-5107-a1c8-3c4a3a15390e/toolu_01UaRHiyR86raCg8UbCEm6dh
Director answer: "Accept ADR 0117 (Recommended)"

Stakeholders: every author who merges to `main`; the lead who reviews and merges.
Concerns: a red `main` that no pull request showed; row cost (42 s, 101 s and 137 s on `main`).
Requirements: R13
Viewpoint: the author whose pull request is green and whose merge turns `main` red.
Elements and relations: `.github/workflows/ci.yml` (the `changes` job's `Classify the change` step and the `docs`
job); `scripts/doc-lanes.sh` (the three lanes); `crates/lgwks-std/src/hash.rs` (the defect).

## Context

`ci` on `main` failed on 11 pushes from 4d2e8b434 (run 48202729372 is the latest). Only the three
`Docs and release gates` rows and the aggregate failed. `lgwks_std::hash` had a `///` doc on `pub mod hash;` and
`//!` docs in `hash.rs`. Rustdoc resolves the links of a module with both in the parent's scope, so `keyed`, `Key`
and `Digest` dangled under `-D rustdoc::broken-intra-doc-links`.

`docs` was QUEUE_ONLY (ADR 0086): no pull request ran it, and the merge queue is not required on every path. The
defect reached `main` because the only rows that could see it never ran before the merge.

## Frontier

Bazel and nextest-style CI select checks by the inputs a change reaches, never by a blanket skip
(https://bazel.build/remote/caching). A check whose inputs did not change is skipped, and a check whose inputs did
change runs before the merge.

The projects the rejected alternative follows run a docs job on every pull request: tokio's
`.github/workflows/ci.yml` and cargo's `.github/workflows/main.yml`. This repository's three rows cost 49 s to 152 s
beside suites that run longer, so selecting by input keeps their safety at the cost of a changed-path list.

Strategic fit: the Director's order of 2026-12-08, "ALL CI SHOULD BE FAST, EFFICINET AND META CHECKING WHERE
POSSIBLE", and the mission line that `main` stays shippable.

## Decision

1. The `Classify the change` step writes `docs`. It is true when the listing failed or is empty.
   It is also true when a changed path is a rustdoc input: a crate's `src/`, `Cargo.toml` or root page (`README.md`, `VISION.md`), `skills/`, the
   workspace `Cargo.toml` and `Cargo.lock`, `rust-toolchain*`, `.cargo/`, `scripts/doc-lanes.sh` and `ci.yml`.
   Every composite action under `.github/actions/` is an input too, because the `docs` job installs its toolchain
   through `hosted-rust`.
2. The `docs` job runs on a pull request when `docs` is true, and on every other event whenever code changed.
3. `docs` stays in QUEUE_ONLY. A pull request that changed no rustdoc input skips the rows and passes the verdict,
   and a row that ran and failed fails it.
4. The `hash` module's outer doc is removed; its doc lives in `hash.rs`.

## Alternatives rejected

- Run the rows on every pull request: 42 s to 137 s of three rows on every change that cannot alter rustdoc output.
- A source lint that refuses any module with an outer and an inner doc: many modules in drishti, lgwks-auth and
  elsewhere do so today and resolve every link. The defect is a dangling link, which the rows already find.

## Consequences

A pull request that changes a crate's source runs three more rows, in parallel with the suites. A change to tests,
examples, benches or reader pages costs nothing more.

## Measured

Run 48223902368 on head 4778982 (pull request 1245): the three rows ran and passed, `all-features` 152 s, `default`
121 s and `no-default-features` 49 s, against 137 s, 101 s and 42 s on `main`. The run's wall was 207 s, and all 73
checks passed or skipped.

## Correspondence

Refines ADR 0086 (two speeds). `crates/lgwks-deps/INVARIANTS.md` INV-CI-DOCS-PR-1.

## Verification

- `ci_changes::a_rustdoc_input_runs_the_docs_rows_on_a_pull_request`: each class of path, a failed listing and an
  empty one.
- `ci_changes::every_file_a_crate_doc_includes_runs_the_docs_rows`: every file a crate's docs include routes `docs`.
- `ci_two_speed::the_docs_rows_run_on_a_pull_request_that_changes_rustdoc_input`: the job condition, the output
  and the verdict on each event.
- `./scripts/doc-lanes.sh` at all three feature sets exits 0 with the fix.
