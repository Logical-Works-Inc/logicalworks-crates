# ADR 0116: a suite row whose inputs already passed does not run

Status: **proposed**, 2026-12-08. The Director answered the question in session 047febb1-5107-a1c8-3c4a3a15390e with
"Skip rows whose inputs passed (Recommended)". The lead records `Status: accepted`, the `Approved-By` line with the
tool id, and `Director answer` before merge: the builder's brief carried the answer, not the tool id.

Stakeholders: the Director (job minutes across the estate); every author whose change touches one crate; the lead.
Concerns: a skipped row hides a failure (fail open); a path list drifts from the crate graph; a record written by a
red or unmerged run.
Requirements: R13
Viewpoint: the person whose pull request changes a file that only some suites build from.
Elements and relations: `changes` job (`classify`, per-class key, lookup-only restore, `route`); `records` job (saves
a key after the verdict passes on `main`); `build-verdict`; `tests/it/ci_changes.rs`; ADR 0086's `bot_key`.

## Context

ADR 0086 routes by the crate graph for one family: a change nothing in `lgwks_bot`'s closure reads skips the
`lgwks_bot` suites when main already left their listings for the same inputs (`bot_key`, `actions/cache`). The other
suite rows run on every pull request and every push to `main`: a push to `main` ran 201 job minutes in 93 jobs
(2026-12-08), most of them rows whose inputs the previous green run had already tested.

## Frontier

Bazel and Buck2 skip an action whose input digest has a recorded result (https://bazel.build/remote/caching,
https://buck2.build/docs/rule_authors/action_cache/). Nx and Turborepo hash a task's inputs and replay a cached
result on a match. This ADR applies the same rule to a CI row: a row is an action, its inputs are the files it builds
from, its record is a green run on `main`.

Strategic fit: the Director's cap of 50k estate job minutes a month (order of 2026-12-08); this repo's `ci` workflow
is about 85k of 174k. A row not run costs nothing.

## Decision

1. Each suite row has a class. A class key is the SHA-256 of `git ls-files --stage` for the entries its closure
   builds from, with `ci.yml`, the Dockerfile and the toolchain pins. The path rules per class are held to
   `cargo metadata`.
2. The `changes` job asks `actions/cache/restore` with `lookup-only` for each class key. A hit means a green run
   of these inputs on `main`. A row whose class hit does not run, on a pull request and on `main`.
3. Only a `records` job writes a key. It runs on a push to `main`, after the verdict job passed, so one red row
   leaves no record. A pull request never writes.
4. The decision fails closed. No record, a lookup that errored, a path no class names, a failed file listing: the row
   runs. An unknown path runs every row.
5. The verdict job counts a row skipped by a record as green and a row with no record as must-run.

## Alternatives rejected

- Run everything every time. The Director chose to stop paying for rows whose inputs did not move.
- Skip by changed paths alone (no record). A path list can be wrong, and a first run after a red `main` would skip
  rows that never passed. The record is the proof; the paths only name the key.
- Let a pull request write the record. A branch that is later rebased, reverted or never merged would vouch for
  inputs `main` never ran.

## Consequences

The decision reverses if one skipped row is later shown red on the same input hash: the skip is then wrong and a
class widens or the record is not trusted. A change to `ci.yml` is in every key, so a pull request that edits the
workflow runs every row; skipped rows show only on a pull request whose inputs `main` has already passed.

## Correspondence

Generalises ADR 0086's `bot_key`, which becomes one class of several. Keeps ADR 0066 (the 5-minute wall).
`INVARIANTS.md` INV-CI-SKIP-CLOSED-1.

## Verification

- `ci_changes::an_unknown_path_runs_every_row`.
- `ci_changes::each_class_path_list_equals_its_cargo_metadata_closure`.
- `ci_changes::a_row_without_a_record_is_must_run_and_a_skipped_row_is_green_in_the_verdict`.
- `ci_changes::only_the_records_job_writes_a_key_and_only_on_main`.
- A run of this branch after its merge shows rows skipped by a record (the PR body prints it).
