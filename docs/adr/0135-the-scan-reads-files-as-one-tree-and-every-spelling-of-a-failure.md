# ADR 0135: the scan reads files as one tree, and every spelling of a failure

Status: **proposed**, 2026-12-25.

Stakeholders: a consumer repo that gates on `lgwks-ast scan`; a contributor whose change the gate judges.
Concerns: a count of findings inflated by test code; a rule a failure escapes by how it is written; shipped code passed
as test code.
Requirements: R10
Viewpoint: the gate viewpoint, what one scan judges and which lines of a change it refuses.
Elements and relations: `lgwks_ast::scan::scan_tree` over `scan/tree.rs`, which reads what each file loads;
`Rule::UnloggedRaise` beside `Rule::UnloggedError` in `scan/unlogged.rs`; `lgwks-ast scan`, their caller; the `raises`
lane and its CI step; `test_only_spans` (ADR 0113), which decides whether a declaration is test-only.

## Context

Issue #946 found two misses. The scan read each file alone. So a file loaded by `#[cfg(test)] #[path = "sim.rs"] mod sim;`
was judged as shipped code, and every `return Err` of a test helper in it was a finding. And `unlogged-err-return` read
`return Err(..)` only, so `Err(e)?` or a last expression `Err(e)` passed with the same failure unlogged.

Reading every spelling finds 1,485 sites in this repository today: 1,291 under `crates/` (619 in `src`, 597 in `tests`,
75 in `examples`) and 194 under `bench/`. A first attempt (#1269) logged each one, touched 300 files and could not merge.

## Decision

- **Files are read together.** `scan_tree` takes the files of a scan and resolves each `mod` as rustc does: `x.rs` and
  `x/mod.rs`, `#[path]`, inline modules, function bodies. A file is test code when a test-only declaration reaches it
  and no shipped one does. The rules that pass over test code in a file then pass over that file.
- **What is not known ships.** A crate root, by name or by its manifest, ships whoever else loads it. So does a file
  shipped code includes or a macro names, one nothing loads, and files that only load each other. When shipped code
  holds a file the scan could not read, or a path only a macro knows, no file is passed as test code.
- **A second rule reads the other spellings.** `unlogged-err-raise` reads `Err(..)?`, an `Err(..)` a function ends in
  through `if` and `match`, and a `.map_err(..)` that builds a failure there. The evidence is the same as for
  `unlogged-err-return`. `--rule` with both names reads every spelling over a whole tree.
- **A callee's failure is the callee's.** `?` on a call is not a site, nor is a `.map_err(..)` that calls a function. No
  log can run in a `const fn`, so neither rule judges one.
- **The new rule is held to the lines a change adds.** It is opt-in (`Rule::OPT_IN`), so a bare scan refuses what it
  refused before. The `raises` lane runs it with `--base` over `crates` and `bench`, in the job that runs `scan`.

## Alternatives rejected

- **Widen `unlogged-err-return`.** Every consumer's whole-tree gate would turn red on upgrade, and this one with 1,485
  findings.
- **Log all 1,485 sites now.** Nearly half are in tests and examples, and many of the rest are
  thin conversions. It is the change that could not merge.
- **A flag on `scan`** for the spellings. `--rule` and `--base` already compose, and a finding's rule name says which
  bar it missed.
- **A per-file option that says "this is test code"**. The caller would need its own module reader.
- **Exempt what cannot be resolved.** One unread file could then hide shipped code.

## Consequences

- A consumer's count drops by its test-only files. An older failure is refused once its line is edited.
- A scan given only part of a crate knows only the declarations in that part. A file another crate ships by `#[path]`
  is passed when that crate is not scanned.
- The rule does not read a failure made by `.ok_or(..)`, one a closure or an `async` block ends in, one inside a
  macro's arguments, or one a `.map_err(..)` closure names in a `let` and then returns.
- A whole scan here takes about 1.1 s more, and the new lane about 5 s of one job with no new build.
- `Rule::OPT_IN` grows from two entries to three, so its array type changes.

## Correspondence

Uses the one test-code rule of ADR 0113 and the change-scoped gate of ADR 0012. Keeps ADR 0001: one reader of Rust.

## Verification

- `scan_module_files` drives the binary over a crate on disk for each way a file ships or does not.
- `sim_scan_tree` holds 512 generated crates to a model, and each path row to the file rustc asks for.
- `sim_scan_unlogged` holds 1,024 generated functions, in seven spellings, to one model of evidence.
- `scan_unlogged_evidence::a_raised_failure_is_read_where_it_is_made` fixes the edges of the raise rule.
- The `gate-parity` lane holds the `raises` lane and its CI step together.
