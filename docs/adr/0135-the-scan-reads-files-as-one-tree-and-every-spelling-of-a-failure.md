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

Reading every spelling found 1,558 sites when the rule was written: 1,364 under `crates/` (668 in `src`, 617 in `tests`,
79 in `examples` and `benches`) and 194 under `bench/`. A first attempt (#1269) logged each one, touched 300 files and could not merge.

## Decision

- **Files are read together.** `scan_tree` takes the files of a scan and resolves each `mod` as rustc does: `x.rs` and
  `x/mod.rs`, `#[path]`, inline modules, function bodies. A file is test code when a test-only declaration reaches it
  and no shipped one does. The rules that pass over test code in a file then pass over that file.
- **What is not known ships.** A crate root, by name or by its manifest, ships whoever else loads it. So does a file
  shipped code includes or a macro names, one nothing loads, and files that only load each other. When shipped code
  loads a file nobody read, or a path only a macro knows, no file is passed as test code. The scan then names on stderr
  the file that loads it, when a file would have been passed.
- **A file nobody read** is one that was refused, or one not in the scan that may hold Rust. That is one on the disk,
  one an `include!` or a macro names, one that is no `.rs` file (a manifest's crate root among them), or one whose path
  is spelled for Windows. A partial scan meets this often, and then judges all it was given. A `mod` whose file is not
  on the disk, as in a template, hides nothing.
- **A macro's text is read whole**, repetitions at any depth included. A `mod` or an `include!` whose name the text does
  not hold is a path only a macro knows. An `include!` there is known by file name, because its directory is that of the
  file that calls the macro. So a file a macro names is looked for on the disk beside every shipped file.
  What a repetition holds may not stand there, so it ends no attribute above it and covers nothing after it. A `mod`
  with a body loads nothing itself, nor does one directly under a `#[cfg(test)]` the macro writes.
- **What a scan asks for is bounded.** Declarations share their directory, and the paths of one scan may add up to
  64 MiB. A file that asks for more is one nobody read. Without a bound, a 2 MB file could ask for 9 GB.
- **Files compare by absolute path**, so the verdict does not depend on the working directory, and the nearest manifest
  above it is read. With no working directory nothing is passed as test code.
- **A second rule reads the other spellings.** `unlogged-err-raise` reads `Err(..)?`, an `Err(..)` a function ends in
  through `if`, `match` and `break`, and a `.map_err(..)` that builds a failure there, each also when adapters that keep
  the failure follow it. A `break` is of one loop or block, the nearest it can name, so the cost is that of the text.
  The evidence is the same as for `unlogged-err-return`, and so is a log that starts the closure of an
  `.inspect_err(..)` before the `.map_err(..)`, with nothing between them that can fail. `--rule` with both names
  reads every spelling over a whole tree.
- **A callee's failure is the callee's.** `?` on a call is not a site, nor is a `.map_err(..)` that calls a function or
  a `from`. A type's `new`, `other` or `msg` (`io::Error::other`) only builds a value and logs nothing, so a call of one
  is a failure made here, and so are `anyhow!` and `eyre!`. No log can run in a `const fn`, so neither rule judges one.
- **The new rule is held to the lines a change adds.** It is opt-in (`Rule::OPT_IN`), so a bare scan refuses what it
  refused before. The `raises` lane runs it with `--base` over `crates` and `bench`, in the job that runs `scan`.

## Alternatives rejected

- **Widen `unlogged-err-return`.** Every consumer's whole-tree gate would turn red on upgrade, and this one with 1,558
  findings.
- **Log all 1,558 sites now.** Nearly half are in tests and examples, and many of the rest are
  thin conversions. It is the change that could not merge.
- **A flag on `scan`** for the spellings. `--rule` and `--base` already compose, and a finding's rule name says which
  bar it missed.
- **A per-file option that says "this is test code"**. The caller would need its own module reader.
- **Exempt what cannot be resolved.** One unread file could then hide shipped code.

## Consequences

- A consumer's count drops by its test-only files. An older failure is refused once its line is edited, or once
  it is moved to another file: git pairs a renamed file with its old path, and not the part of one that was split.
- A scan knows only the declarations it is given. It passes a file as test code that only an unseen load ships. Such a
  load is in a crate that is not scanned, or is written by a macro from elsewhere or by a build script. A crate root
  that is a link is another, and so is a path whose `..` follows a linked directory. So is a file left out of the scan
  that a macro names below an inline module or through a `#[path]` with a directory, when a scanned one has its name.
- The rule does not read a failure made by `.ok_or(..)` or `bail!`, or one a closure or an `async` block ends in. Nor
  one inside a macro's arguments or another value (`Some(Err(..))`), or held by name before it is returned. Nor one
  followed by an adapter that may drop, replace or log it: `.ok()`, `.or_else(..)`, `.inspect_err(..)`.
- `--base` refuses a file outside the working directory, where git's names do not reach. Links are followed first.
- A whole scan here takes about 1.1 s more, and the new lane about 5 s of one job with no new build.
- `Rule::OPT_IN` grows from two entries to three, so its array type changes.

## Correspondence

Uses the one test-code rule of ADR 0113 and the change-scoped gate of ADR 0012. Keeps ADR 0001: one reader of Rust.

## Verification

- `scan_module_files` drives the binary over a crate on disk for each way a file ships or does not.
- `sim_scan_tree` holds 512 generated crates to a model, and each path row to the file rustc asks for.
- `scan_module_unread` holds what a macro, a manifest, a link and a small file with long paths may hide.
- `endings_grow_with_the_text_and_not_with_the_labels` counts what 60 nested labels cost.
- `sim_scan_unlogged` holds 1,024 generated functions, in seven spellings, to one model of evidence.
- `scan_unlogged_evidence::a_raised_failure_is_read_where_it_is_made` fixes the edges of the raise rule.
- The `gate-parity` lane holds the `raises` lane and its CI step together.
