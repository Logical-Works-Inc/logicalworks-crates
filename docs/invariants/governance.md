# Governance as code

How the gate, the requirements and the source scan are held. [Index](../invariants-long-form.md).

- **INV-GOV-1** The gate is defined once in `scripts/gate-lanes.toml`; CI runs the same lane commands and the `check-gate-parity` binary refuses drift. · enforced by: `gate-parity` lane
- **INV-GOV-2** A product requirement is superseded, never edited: a changed normative sentence with no Supersession log entry fails the gate. · enforced by: the `check-requirements` binary (`requirements` lane)
- **INV-SCAN-ZERO** No file this workspace ships carries a source finding. No error is silently discarded, and no fallible return reaches a caller with no recorded signal. No statement chains more than three fallible steps without an intermediate binding, and no public item's documentation is a paraphrase of its own name. A file the scanner cannot parse is a refusal, not a pass. · why: the name appeared in `scan.rs`'s module doc while 433 findings sat in shipped source and no lane ran it: the invariant was advertised and unenforced. Enforced by: the `scan` lane, which exits 2 on any finding, the detectors themselves are held to an independent model by `crates/lgwks-ast/tests/it/sim_scan_detectors.rs` (generated files, every finding's line, rule and evidence text).
