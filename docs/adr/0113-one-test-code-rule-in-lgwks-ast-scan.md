# ADR 0113: one test-code rule, `lgwks_ast::scan::test_only_spans`

Status: **accepted**, 2026-12-08.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_01SN8cN9FCnJZt5FxnbPuKAq
Director answer: "Accept (Recommended)"

Stakeholders: every gate that reads shipped code only (the `scan` lane, the `lgwks_bot` layer scan, the unwrap lane,
`check-std-first`); consumer repos that gate on `lgwks_ast` (logical_ci#251).
Concerns: a second cfg evaluator drifts from the first, so two gates disagree on what ships.
Requirements: R10
Viewpoint: a gate author who needs "which lines of this file are test code".
Elements and relations: `lgwks_ast::scan` (owner); `crates/lgwks-bot/tests/it/core_boundary/test_cfg.rs` (caller);
`contract/PUBLIC_SURFACE.toml`; #1100.

## Context

`scan::cfg` decided test code (`#[test]`, or a `cfg` no build without `test` satisfies, by SAT over 12 atoms) but was
private. The `lgwks_bot` layer scan carried its own tokenizer, reader and SAT for the same question. The two disagreed
on `cfg(test,)`, which the Reference allows.

## Frontier

rust-analyzer keeps one `cfg` crate (`CfgExpr`, `CfgOptions`) that every IDE feature asks, instead of each feature
reading attributes itself. rustc's own `cfg` evaluation is one function in `rustc_attr_parsing`. Strategic fit: the
crates are the framework organ of Logic OS (mission: replace Microsoft's stack by 2027-03-21); every gate an estate
repo runs reads code through `lgwks_ast`, so one rule there serves all of them.

## Decision

`lgwks_ast::scan` exposes `test_only_spans(&Parsed) -> Vec<TestSpan>`. `TestSpan` gives `bytes()` and `lines()`. The
function reads the caller's own checked parse, so it is infallible, and the caller keeps its deadline and its
`ParseError`. `core_boundary` reads it, and its evaluator is deleted. `#[cfg(test,)]` is test code.

## Alternatives rejected

- `test_only_lines(source, path) -> Result<Vec<RangeInclusive<usize>>, ScanError>`. It parses twice, drops the
  caller's deadline, and lines alone cannot blank a test item that shares a line with shipped code.
- Wiring `ci_local::test_gated` in the same change. The default `lgwks` feature of `lgwks_deps` would grow its normal
  tree from 43 to 68 crates (`cargo tree`, 2026-12-08), because it would add tree-sitter.

## Consequences

`lgwks_ast` takes a minor bump at the next release. The decision reverses if a consumer needs a cfg answer that
`test_only_spans` cannot give over its own parse.

## Correspondence

Keeps ADR 0001 (one Rust reader) and INV-SCAN-GATED-1. Adds INV-SCAN-TESTCODE-1 to the `lgwks_ast` register.

## Verification

- `scan_cfg_spans_*` (7 tests): the trailing comma, spans as bytes and lines, every item kind, inner attributes,
  shipped near misses, leading blank lines, another language.
- `sim_requires_test_is_sound_for_every_assignment` and `sim_saboteur_timeouts_on_every_thread_leave_the_next_parse_clean`
  hold the layer scan to its models on the owner's answer.
