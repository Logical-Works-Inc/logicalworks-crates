# `lgwks_runtime` invariants, part 3

The third `lgwks_runtime` part of the invariant register, one short line per rule: rule · why · enforced by. Part 1
is [`INVARIANTS.md`](INVARIANTS.md), part 2 is [`INVARIANTS-2.md`](INVARIANTS-2.md), and the rest is in the root
[`INVARIANTS.md`](../../INVARIANTS.md).

- **INV-BOT-159** A child's environment is the in-order fold of its spec's deltas, and `env_clear` makes it an allowlist. · why: #337 · enforced by: `tests/it/sim_process_env.rs`
- **INV-BOT-160** A lease minted on one clock is judged on another only within a declared skew bound. · why: #278 · enforced by: `tests/it/sim_skew.rs`
- **INV-BOT-161** Two editors of one record give one winner and a typed `Conflict`, never a lost update. · why: #278 · enforced by: `tests/it/sim_cas.rs`
- **INV-BOT-162** A retrying proxy reuses each key and payload byte for byte, so the upstream applies each key once. · why: #278 · enforced by: `tests/it/sim_retry_proxy.rs`
- **INV-BOT-170** `keyed::open_once` keeps one effect per caller key on a receiver with no idempotency key. · why: #676 · enforced by: `tests/it/sim_keyed.rs`, `tests/it/gh_issue.rs`
- **INV-BOT-171** A host's runs share one retry budget whose credit expires and never pools past twice the reserve. · why: #647 · enforced by: `src/script/sim_policy.rs`
- **INV-BOT-172** An `Estate` drops without parking its thread, and case-variant tenants never share a store file. · why: #735 · enforced by: `tests/it/estate.rs`
- **INV-BOT-173** Every placed task yields exactly one terminal outcome. · why: #703 · enforced by: `tests/it/sim_supervise_reports.rs`
- **INV-BOT-174** `EcsBot::replace_grants` swaps grants between ticks without touching another bot. · why: #716 · enforced by: `tests/it/grant_replace.rs`
- **INV-BOT-175** The ECS world names no driver: only `ecs/` names bevy, and no core module names tokio or axum. · why: ADR 0006 · enforced by: `tests/it/core_boundary.rs`
- **INV-BOT-176** A gated identified spawn is recorded before it runs and execs only on `release`. · why: #691 · enforced by: `tests/it/rt_process.rs`
- **INV-BOT-177** A run enters the world through the journal, and each settled run fires once across a restart. · why: ADR 0006 · enforced by: `tests/it/sim_run_events.rs`
- **INV-BOT-178** A `RequestFeed` hands a request only its tenant's cell and sheds a full mailbox as `503`. · why: ADR 0006 · enforced by: `src/ecs/requests/sim_requests.rs`
- **INV-BOT-179** A world ticks only when a tick is due, and one wake polls exactly one source. · why: ADR 0006 · enforced by: `src/ecs/wake/sim_wake.rs`
- **INV-BOT-180** A panicking message rebuilds only its tenant, without the message, and is answered `500`. · why: #790 · enforced by: `src/cell/sim_cell.rs`
- **INV-BOT-181** An `App` decodes a body before its handler, and an effect needs a granted cap. · why: #791 · enforced by: `src/app/sim_app.rs`
- **INV-BOT-182** Every durable step reaches the store through one `RunRecords` door that `conformance::check` holds. · why: #781 · enforced by: `tests/it/run_records.rs`
- **INV-BOT-183** An `await approval` parks holding no task, and a gated `act` runs only on an approval of its bytes. · why: #784 · enforced by: `tests/it/sim_approval.rs`
- **INV-BOT-184** `fetch`, `ask` and `send` each reach outside through one typed word under declared budgets. · why: #783 · enforced by: `tests/it/sim_outside_bounds.rs`
- **INV-BOT-185** `serve` takes the tenant from the authenticated path and runs each request key once. · why: #782 · enforced by: `tests/it/sim_serve.rs`
- **INV-BOT-186** A `RunStore` gives one recorded answer per step key, even inside one group-commit batch. · why: #784 · enforced by: `tests/it/sim_approval_extra.rs`
- **INV-BOT-187** A sealed record is ciphertext under its own key, and shredding the key keeps the chain verifiable. · why: #785 · enforced by: `tests/it/sim_sealed.rs`
- **INV-BOT-188** A model-written plan is admitted against the tenant's `Surface` and runs as compiled `script!` does. · why: #786 · enforced by: `tests/it/sim_apps.rs`
- **INV-BOT-189** A dead durable sink refuses the start before anything is served. · why: #820 · enforced by: `tests/it/start_gate.rs`
- **INV-BOT-190** The OpenAPI 3.1 document is emitted from the serve route registry. · why: #830 · enforced by: `tests/it/serve_openapi.rs`
- **INV-BOT-191** Capability tokens verify offline, attenuate only narrower, refuse a traversal resource segment, and end a denial at its rule. · why: #779, ADR 0067 · enforced by: `tests/it/cap_tokens.rs`, `tests/it/sim_cap_token_policy.rs`
- **INV-BOT-192** `IdempotentPost` is applied only on a 2xx, never follows a redirect, and leaves a 5xx or a failure after sending unsettled. · why: #910 · enforced by: `idempotent::sim_answer`, `tests/it/retry_proxy.rs`
- **INV-BOT-193** A whole-document store replace syncs the file before its rename and the directory after it. · why: #910 · enforced by: `durable::sim_durable`, `tests/it/sim_cas_disk.rs`
- **INV-BOT-194** `Scope::require` fails closed: a scope no host admitted covers nothing, and a spawned step keeps its run's authority. · why: #909 · enforced by: `tests/it/sim_require_closed.rs`
- **INV-BOT-195** A step on a spawned task keeps its run's store, definition and effect policy, so it records, replays and gates as the body does. · why: #909 · enforced by: `tests/it/sim_scope_run_state.rs`
- **INV-BOT-196** Concurrent resumes of one run on one host run each step body at most once; the losers are Refused with RunInFlight. · why: #1055 · enforced by: `tests/it/sim_resume_race.rs`
- **INV-BOT-197** A sealed store answers a never-recorded step `Ok(None)`, and a key refusal fails the pending listing typed, never shortens it. · why: #1085, ADR 0065 · enforced by: `tests/it/sealed_pending_fault.rs`, `tests/it/sim_sealed_pending.rs`
- **INV-BOT-198** Under a run store an `ask` records its whole answer with a digest of prompt and budget; a resume replays it without calling the model, and another prompt is `Drift::Input`. · why: ADR 0070 · enforced by: `tests/it/sim_ask_replay.rs`
- **INV-BOT-199** Under a `justify` token rule an `ask` reserves its budget before the model and settles to the bill; racing asks never bill past the allowance, and a replay spends nothing. · why: ADR 0071 · enforced by: `tests/it/sim_ask_replay.rs`, `script::justify::tests`
- **INV-BOT-JOURNAL-LOCK** A second `FileJournal::open` of a held file is `JournalError::Locked` before a byte is read. · why: #641 · enforced by: `journal::file::tests::refusals`
- **INV-KERNEL-1** `lgwks_runtime::kernel` is the supported path to the runtime modules, and a removal there is a major release. · why: #845 · enforced by: `tests/it/kernel_surface.rs`
- **INV-EPOCH-1** A `RecordedInstant` archives as eight little-endian bytes, and a seeded `EpochClock` reads no real clock. · why: #845 · enforced by: `tests/it/sim_recorded_instant.rs`
- **INV-RECORD-1** A `RecordJournal` acknowledges a frame only after it is synced, and corrupt bytes are refused. · why: #875 · enforced by: `journal::records::sim_records`
- **INV-FENCE-1** A broker refuses a reach in one fixed order: closed, revoked, stale, spent. · why: #876 · enforced by: `tests/it/sim_broker_fence.rs`
- **INV-PROJECTION-1** A `RecordProjection` folds in sequence within its row limit until a refusal poisons it. · why: #877 · enforced by: `tests/it/sim_record_projection.rs`
- **INV-STOP-1** A journaled stop moves forward only and survives a kill. · why: #878 · enforced by: `tests/it/sim_journaled_cancel.rs`
- **INV-EDGE-1** Both edges answer `/healthz` themselves, and authentication runs before the verb. · why: #879 · enforced by: `tests/it/sim_app_edge.rs`
- **INV-COMMAND-1** A request held across a command is answered on every path, and a rebuild never reruns it. · why: #898 · enforced by: `app::sim_command`
- **INV-BUDGET-1** An effect past its tenant's budget is refused `app.budget` and never served; no tenant spends another's. · why: #1042 · enforced by: `app::sim_budget`
- **INV-SERVE-1** A served run belongs to the serve, so a client that hangs up never abandons it, and a drain joins or aborts every one. · why: #1008 · enforced by: `tests/it/sim_serve_hop.rs`, `rt::serve::runs`
- **INV-SERVE-2** One tenant's host build never holds another tenant, each tenant's host is built once, and a serve holds at most 1,024 tenants, refusing the next as `TooManyTenants`. · why: #1008 · enforced by: `rt::serve::hosts`
- **INV-SERVE-3** Each route's task is built once at start, serves every tenant its own input, and only the body is a request's identity. · why: #1008 · enforced by: `rt::serve::table`, `rt::serve::ingress`
- **INV-SERVE-4** A request's run id and input digest are pinned bytes, so a hash change cannot orphan a stored receipt. · why: #1008 · enforced by: `task::request::tests`
- **INV-ERROR-LAYER-1** A lower layer's error never names an upper one, and a failure keeps its retry class through every layer that wraps it. · why: #990, ADR 0061 · enforced by: `tests/it/core_boundary.rs` `a_kernel_error_naming_an_upper_layer_is_refused`, `tests/it/core_boundary/layer_errors.rs`
- **INV-LAYER-IMPORT-1** The kernel layer imports no upper layer, and every other upward import is a named, shrinking exception. · why: #991 · enforced by: `tests/it/core_boundary.rs` `every_upward_import_is_a_named_exception_and_the_kernel_has_none`, `a_planted_upward_import_is_refused_in_every_layer`
- **INV-LAYER-TEST-1** The layer scan blanks only the bytes of an item under `#[test]` or a `cfg` no build without `test` satisfies, and of comments, as lgwks_ast's Rust grammar spans them; it names and reads whole a file the parser refuses or times out on. · why: #1096 · enforced by: `core_boundary::test_cfg`, `core_boundary::sim_test_cfg`
- **INV-WORLD-1** A dropped transaction leaves the world hash unchanged, and a log replayed on a fresh world gives the live hash. · why: #1002 · enforced by: `sim_world::dropped`, `sim_world::replay`
- **INV-APPS-STORE-1** The plan store keeps 4 plans per tenant no neighbour can take, shares 4,096 past the floors, and caps tenants at 1,024 and plans at 8,192. · why: #889 · enforced by: `sim_apps_store_neighbour_full_tenants_never_refuse_a_new_tenants_floor`
