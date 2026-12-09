# ADR 0117: a pull request runs the docs rows when a rustdoc input changes

Status: **proposed**, 2026-12-08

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

Strategic fit: the Director's order of 2026-12-08, "ALL CI SHOULD BE FAST, EFFICINET AND META CHECKING WHERE
POSSIBLE", and the mission line that `main` stays shippable.

## Decision

1. The `Classify the change` step writes `docs`. It is true when the listing failed or is empty, or a changed path
   is a rustdoc input: a crate's `src/`, `Cargo.toml` or root page (`README.md`, `VISION.md`), `skills/`, the
   workspace `Cargo.toml` and `Cargo.lock`, `rust-toolchain*`, `.cargo/`, `scripts/doc-lanes.sh` and `ci.yml`.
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

To be filled from this pull request's own run: the three rows ran and passed, with their seconds.

## Correspondence

Refines ADR 0086 (two speeds). `crates/lgwks-deps/INVARIANTS.md` INV-CI-DOCS-PR-1.

## Verification

- `ci_changes::a_rustdoc_input_runs_the_docs_rows_on_a_pull_request`: each class of path, a failed listing and an
  empty one.
- `ci_changes::every_file_a_crate_doc_includes_runs_the_docs_rows`: every file a crate's docs include routes `docs`.
- `ci_two_speed::the_docs_rows_run_on_a_pull_request_that_changes_rustdoc_input`: the job condition, the output
  and the verdict on each event.
- `./scripts/doc-lanes.sh` at all three feature sets exits 0 with the fix.
