# Status and evidence boundary

Version: 0.3.0. Last audited: 2026-11-14. Product stage: **design publication plus deterministic reference cores**.

## Present

- Original authored vision, architecture, structure, decisions, research synthesis, and assurance requirements.
- 37 traceable requirements and 33 specified human/agent acceptance journeys.
- The first realized presentation seats (Director instruction, 2026-09-30): Logical Works brand tokens (`src/design.rs`), the eleven-effect ink lab (`src/ink_lab.rs`), and the GPU residency model (`src/runtime.rs`). These are deterministic reference cores with unit tests; they emit frame geometry and receipts and do not claim a device.
- The `drishti` command (`src/bin/drishti`, default feature `cli`), and a read-only desktop preview window (`src/preview/desktop.rs`, feature `desktop`). The GPUI ink lab window left with ADR 0097.
- Finalized product contract with 40 initial answers, 14 follow-up answers, subsequent corrections, derived constraints and explicit remaining proof obligations.
- A Cargo package with Rustdoc modules and document-bundle integrity tests. The library reaches `lgwks_std`, `lgwks_ast`, `lgwks_macros` and `lgwks_deps` (SQLite, P-256, libm), `cli` adds `lgwks_runtime` and `desktop` adds the preview window, each through `lgwks_deps`.
- Absorbed Logic OS Canvas mechanisms as tested Rust (kernel#850 row 15, D17): protocol wire vocabulary with schema lock, workspace layout validation with byte-identical web projection, deterministic motion core with frame budget, bounded native scene with a 34-case presentation contract, headless trace host with an analytic checker, and the native-host contract (broker, stores, telemetry, command bar, attestation) with ported Abuse, Fuzz, Conformance, Drift, Persistence and Integration behaviors plus seeded simulations. These are mechanism tests, not product journeys.
- Broker (D18): inspectors read through one session-plus-tenant filter; cross-tenant reads need an injected `CrossTenantInspect` grant; the command bar needs an injected `intent.emit` grant; every decision reaches a required audit sink as a typed event; registries are bounded with a typed refusal. Tested by the seeded `sim_broker_*` suites in `tests/sim/broker_scope.rs`, `broker_bounds.rs` and `broker_abuse.rs` (neighbour, saboteur, double-clicker, giant-and-empty, weird-bytes, clock-fool and monkey fools). The tap is scoped to its owner's session, so a telemetry tap hears only that session. The audit fails closed (ADR 0114): a decision whose record the sink refuses answers `Unaudited` and grants nothing, which `sim_broker_refuses_every_decision_its_sink_cannot_record` holds over 300 seeds. `AuditLog` keeps records in one SQLite file by group commit behind a bounded queue. `tests/native_host_audit_log.rs` shows that a `kill -9` loses no acknowledged record and that a locked store refuses the decision. Measured on the Toronto box: 16 callers wrote 8,000 records in 170 ms, with registration p50 189 µs, p95 1.1 ms and p99 3.6 ms.
- Source-grounded blockers for browser hosting, native toolkit integration, script selection/confinement, estate consumer support, resource calibration, and strict Keel admission.

## Absent / unverified

No qualified GPU backend, browser host, interpreter integration, sandbox, host authority adapter, shared compute/render residency, or performance result is implemented. The desktop preview window has not been qualified on a device. The ink lab and residency model are deterministic reference cores, not a qualified renderer; `BYTES_PER_SHAPE` transfers are modelled, not captured. All product journeys, including J31–J33, remain `unmeasured`. Keel is not wired. No executable gate claims runtime acceptance.

The planned runtime tree is only partly realized: the on-disk seats are `src/design.rs`, `src/ink_lab.rs`, `src/runtime.rs` and `src/bin/drishti`, plus the Canvas modules `canvas_protocol`, `motion`, `canvas_scene`, `preview` and `native_host`. Documentation modules remain a publishing mechanism, not placeholder runtime implementations. This package cannot be used to build a frontend today.

## Original publication verification record

Local verification on macOS aarch64 with rustc/cargo 1.98.0, 2026-09-12:

| Command | Observed result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed after correcting reported formatting differences |
| `cargo build --locked` | Finished dev build of documentation crate |
| `cargo clippy --all-targets --locked -- -D warnings` | Finished without warnings |
| `cargo test --locked` | Five bundle tests passed; zero runtime unit tests and zero doctests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked` | Generated Rustdoc successfully |
| `cargo package --locked` | Packaged and verified the documentation crate; 18 files before Git provenance metadata |
| `cargo package --list --locked` | Inspected explicit archive allowlist: original docs, registries, package metadata, license, toolchain and bundle tests |

Initial verification caught a missing integration-test crate doc and a case-sensitive metadata assertion; these were corrected, then the failed/dependent checks rerun. Independent read-only document review caught a stale sibling re-export observation and missing explicit typed-automation/denied-operation acceptance; the documents and registry now include those corrections. Structural checks cannot prove vision completeness; this review was distinct from the author but did not execute a product journey.

All checks must be rerun after final document changes and from the packaged source before release. Successful package checks do not change any product journey to passed. Hosted CI and publication have their own receipts; this pre-publication document does not claim either has succeeded.

Publication is separately verified through Cargo and the registry. An available name or successful dry run does not establish published ownership. GitHub may remain private while this original design documentation is publicly distributed through Cargo/Rustdoc, as explicitly authorized by the Director.

The dated amendments (requirements, ink lab and GPU residency, the native host) are in [status-history.md](status-history.md).
