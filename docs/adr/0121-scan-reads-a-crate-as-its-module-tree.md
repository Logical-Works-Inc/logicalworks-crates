# ADR 0121: the scan reads a crate as its module tree, and every spelling of a failure

Status: **accepted**, 2026-12-08. The Director accepted it as ADR 0115; `main` gave 0115 to 0120 to other records
first, so it lands as 0121.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_01YZBE6sDTxPDTfkCcr3JWHa
Director answer: "Accept (Recommended)"

Stakeholders: every gate that reads shipped code through `lgwks_ast` (the `scan` lane, logical_ci's zero-gate,
logical_ci#251); authors whose failures the `unlogged-err-return` rule judges.
Concerns: test code read as shipped; a rule whose verdict depends on how a failure is spelled.
Requirements: R10
Viewpoint: a gate author who scans a whole crate and must report only what ships.
Elements and relations: `lgwks_ast::scan` (`scan_tree`, `test_only_files`); `scan/tree.rs`; `scan/unlogged.rs`;
`contract/PUBLIC_SURFACE.toml`; #946; ADR 0113.

## Context

`scan_source` sees one file. Take a file loaded by `#[cfg(test)] #[path = "sim.rs"] mod sim;`. It never sees its
module's `cfg(test)`, so every error rule fired on test helpers. `unlogged-err-return` read only `return Err(..)`: the same
unlogged failure passed as `Err(..)?` or as the value a function ends in, and the bench references used that spelling
to pass.

## Frontier

rustc resolves modules once, from the crate root (`rustc_expand::module`, the Reference's "Modules" path rules), and
rust-analyzer builds one crate graph that every feature asks. Clippy has no rule that a failure is logged where it is
made, and Semgrep rules match one file's patterns. Here the tree is read once, and the rule does not depend on spelling.
Strategic fit: the crates are the framework organ of Logic OS (mission: replace Microsoft's stack by 2027-03-21), and
every estate gate reads code through `lgwks_ast`.

## Decision

- `scan_tree(&BTreeMap<PathBuf, String>, &[Rule])` scans a set of files as their module tree. `test_only_files`
  returns the files only a test build compiles. Both are infallible over the caller's sources.
- `unlogged-err-return` reads `return Err(..)`, `Err(..)?` and an `Err(..)` in tail position (through `if`/`else`
  branches and `match` arms) by one evidence rule. `?` and `.map_err(..)?` on a call stay exempt: they hand on the
  callee's failure, which the callee's scan judges. A `const fn` is exempt, because no logger runs in const context.
- The widened rule found 590 sites in this workspace. Each now logs the failure where it is made.
- The `lgwks-ast` walk skips `reference` beside a `bench.toml`. That is where the AI-authoring bench keeps its solution
  and mutant inputs. No workspace builds them, and the mutants are wrong on purpose. The Director chose this
  (AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0, "Skip it"). The rejected option rewrote the inputs, which
  changes what the bench measures. Test: `bench_reference_inputs_are_skipped_only_beside_a_bench_toml`.

## Alternatives rejected

- Renaming the rule a style detector that reads only `return Err`: its verdict would still depend on spelling.
- A `cfg_test: bool` on `scan_source`: the caller cannot know which files the tree loads.

## Consequences

`lgwks_ast` takes a minor bump at the next release. A consumer's own failures spelled `Err(..)?` or as a tail value
are now findings. The decision reverses for a module tree a macro writes (`cfg_if!`), which is read as shipped, or for
a measured log cost on a hot failure path.

## Correspondence

Keeps ADR 0001 and ADR 0113. Adds INV-SCAN-TREE-1 and INV-SCAN-UNLOGGED-1 to the `lgwks_ast` register.

## Verification

- `sim_scan_tree_reads_test_only_module_files_as_test_code`: 512 generated module trees (`cfg(test)`,
  `cfg(all(test, ..))`, nested, `#[path]`); a test-only file yields no error-rule hit and its production twin yields
  the in-file hits. `scan_tree_resolves_every_reference_path_row` holds each row of the Reference's path table.
- `sim_scan_unlogged` (`unlogged_band_00`..`03`): 1,024 seeds over return, `?`, tail, propagation and `const fn`.
- The `scan` lane reports zero findings over the workspace.
