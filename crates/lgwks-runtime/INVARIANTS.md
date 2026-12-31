# `lgwks_runtime` invariants

The `lgwks_runtime` part of the invariant register, one short line per rule: rule · why · enforced by. This page
holds the crate's shape and layering; the rest is by subject: [durable state](src/journal/INVARIANTS.md), [supervised
processes](src/rt/supervise/INVARIANTS.md), [serving and tenancy](src/rt/serve/INVARIANTS.md), [flows, time and
observation](src/script/INVARIANTS.md). Rules for the whole workspace are in the root
[`INVARIANTS.md`](../../INVARIANTS.md).

- **INV-BOT-11** Builders that can be dropped unused are `#[must_use]` and state their authority. · why: bb2ee99f (#94)
- **INV-BOT-16** A clamped scale measurement records the level requested, the level reached and the ceiling. · enforced by: `tests/it/sim_scale::tier_swept`
- **INV-BOT-17** A `BotSpec` builds only through `assemble`/`build` with authority from the caller's `GrantSet`, all or nothing. · why: #87, #388 · enforced by: `tests/it/sim_spec_materialize.rs`
- **INV-BOT-21** Structural inspection parses through `lgwks_ast` and never executes the subject. · why: #150 · enforced by: `tests/it/inspect_non_execution.rs`, `tests/it/sim_inspect.rs`
- **INV-BOT-46** A registry identifier declared twice in one role is refused with both positions. · why: #122 · enforced by: `tests/it/registry.rs`
- **INV-BOT-116** Every test store directory comes from `shared::Scratch`, so no run inherits another's files. · why: a stale store · enforced by: `tests/it/sim_repair.rs`
- **INV-BOT-172** An `Estate` drops without parking its thread, and case-variant tenants never share a store file. · why: #735 · enforced by: `tests/it/estate.rs`
- **INV-BOT-173** Every placed task yields exactly one terminal outcome. · why: #703 · enforced by: `tests/it/sim_supervise_reports.rs`
- **INV-BOT-175** The ECS world names no driver: only `ecs/` names bevy, and no core module names tokio or axum. · why: ADR 0006 · enforced by: `tests/it/core_boundary.rs`
- **INV-KERNEL-1** `lgwks_runtime::kernel` is the supported path to the runtime modules, and a removal there is a major release. · why: #845 · enforced by: `tests/it/kernel_surface.rs`
- **INV-LAYER-IMPORT-1** The kernel layer imports no upper layer, and every other upward import is a named, shrinking exception. · why: #991 · enforced by: `tests/it/core_boundary.rs` `every_upward_import_is_a_named_exception_and_the_kernel_has_none`, `a_planted_upward_import_is_refused_in_every_layer`
- **INV-LAYER-TEST-1** The layer scan blanks only the bytes of an item under `#[test]` or a `cfg` no build without `test` satisfies, and of comments, as lgwks_ast's Rust grammar spans them; it names and reads whole a file the parser refuses or times out on. · why: #1096 · enforced by: `core_boundary::test_cfg`
- **INV-ERROR-LAYER-1** A lower layer's error never names an upper one, and a failure keeps its retry class through every layer that wraps it. · why: #990, ADR 0061 · enforced by: `tests/it/core_boundary.rs` `a_kernel_error_naming_an_upper_layer_is_refused`, `tests/it/core_boundary/layer_errors.rs`
- **INV-FILE-LOCK-1** Every file lock is a `durable::locked::LockedFile`, which unlocks the file by name when it drops, so a copy of the descriptor in a forked child holds nothing. · why: #1467 · enforced by: `a_dropped_lock_ends_beside_a_copy_of_its_descriptor`, `a_closed_journal_opens_beside_a_copy_of_its_descriptor`; that no new lock goes around it: review only, owner `lgwks_runtime`, 2026-12-31
- **INV-RT-BOUNDED** No channel is unbounded: `clippy.toml` disallows tokio's `unbounded_channel` and `std::sync::mpsc`, and `rt::sync::mpsc::channel` replaces them. · why: RUST-AP-022, #911 · enforced by: the `clippy-feature-bot` lane
