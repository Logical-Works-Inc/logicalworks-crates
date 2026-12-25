# `lgwks_ast` invariants

The `lgwks_ast` part of the invariant register, one short line per rule: rule · why · enforced by. The rest is in
[`INVARIANTS.md`](../../INVARIANTS.md).

- **INV-AST-1** Checked inspection charges nodes before descending, keeps state proportional to depth and bounds it with `MAX_AST_DEPTH`. · why: #143, #277 · enforced by: `lgwks_ast::parser::check_tests::a_tree_past_the_depth_bound_refuses_as_ast_too_deep`
- **INV-AST-2** Content detection parses each candidate once; only invalid syntax is negative evidence. · why: #165, #194 · enforced by: `tests/it/content_detection.rs`, `tests/it/sim_diagnostics.rs`
- **INV-AST-3** The tree walk is a cursor walk, `O(nodes)` time and `O(depth)` state, in source order. · why: #277 · enforced by: `lgwks_ast::parser::tests::the_cursor_walk_visits_exactly_the_nodes_the_positional_walk_did`
- **INV-AST-4** Hostile input earns a typed refusal, and deep markdown is refused before the scanner can abort. · why: #277 · enforced by: `tests/it/hostile.rs`
- **INV-AST-5** A checked parse holds its thread at most its deadline plus one progress interval and answers `ParseError::TimedOut`. · why: #277 · enforced by: `tests/it/sim_parse_deadline.rs`
- **INV-SCAN-RAW-PROCESS-1** Every `std` or `tokio` process `Command::new` is a `raw-process` finding, test code included, naming the owned `lgwks_std::process::Command` and the `Supervisor`; one through `lgwks_std` is not raw; the consumer gate fails on one. · why: #1160, ADR 0092 · enforced by: `sim_raw_process_*`, `sim_a_raw_process_in_test_code_fails_the_gate`
- **INV-SCAN-TESTCODE-1** What is test code is decided once, by `scan::test_only_spans` over the caller's parse; no consumer keeps a second cfg evaluator. · why: #1100 · enforced by: `scan_cfg_spans_*`
- **INV-SCAN-TREE-1** A file is test code only when a test-only `mod` reaches it and nothing shipped does; beside a shipped file nobody read, no file is. · why: #946, ADR 0135 · enforced by: `a_file_is_test_code_only_when_nothing_ships_it`, `sim_scan_tree_reads_test_only_module_files_as_test_code`, `scan_module_unread`
- **INV-SCAN-UNLOGGED-1** Every spelling of a failure a function makes is judged by one evidence rule: `return Err` over the whole tree, the rest on the lines a change adds. · why: #946, ADR 0135 · enforced by: the `scan` lane, the `raises` lane, `an_unlogged_return_is_found_as_the_model_finds_it`
- **INV-SCAN-ZERO** No shipped file carries a scan finding, an unreadable file is a refusal, and every way a lint is silenced is read. · why: ADR 0001, #698, #699, #758 · enforced by: the `scan` lane, `tests/it/sim_scan_detectors.rs`, `tests/it/scan_evidence.rs`
