# `lgwks_runtime` invariants: durable state

The `lgwks_runtime` rules for journals, the run store, records and their recovery, one short line per rule: rule ·
why · enforced by. The crate's other subjects are listed in [`INVARIANTS.md`](../../INVARIANTS.md), and the rest is
in the root [`INVARIANTS.md`](../../../../INVARIANTS.md).

- **INV-BOT-1** A live settlement is journaled before it is acknowledged. · why: cef8059b (#112)
- **INV-BOT-2** A settlement binds to its generation, a transition to its payload, and a dispatch digest to its input. · why: ac2fbc11, 3534e9e4 (#114)
- **INV-BOT-3** An abandoned entry and a recovered unknown are barriers, never skipped past. · why: fe1a7fde, 98872468 (#113)
- **INV-BOT-4** A known effect outcome is kept even when its record fails to land. · why: bb3e152e (#111)
- **INV-BOT-5** Observation fingerprints commit only with their values. · why: 78fa72d8 (#110)
- **INV-BOT-6** Stale effect controllers are fenced by generation and lease. · why: d0610245 (#137)
- **INV-BOT-7** A journal read failure is an error, never `NoSuchWork`, and an unreadable successor is never an absent one. · why: 7f3dd387 (#139), #910 · enforced by: `journal::sim_successor_fault`
- **INV-BOT-14** Shipped journals refuse appends and opens past their ceilings without deleting evidence. · why: #143 · enforced by: `file::tests::open_refuses_an_over_limit_file_without_truncating_it`
- **INV-BOT-15** One owner serializes journal writes, and a dropped waiter poisons the handle. · enforced by: `tests/it/sim_journal.rs`
- **INV-BOT-40** `FileJournal::replay` streams the acknowledged history holding at most one event. · why: #122 · enforced by: `tests/it/sim_journal_liveness.rs`
- **INV-BOT-41** A durable journal reserves room for every rung before the first one. · why: #156 · enforced by: `ecs::tests::an_external_handoff_reserves_settlement_capacity_before_any_rung`
- **INV-BOT-42** Applied-key membership is answered by index, never by a quadratic scan. · why: #156 · enforced by: `ecs::tests::applied_membership_answers_at_scale_where_a_scan_would_be_quadratic`
- **INV-BOT-43** The durable write runs on the storage owner thread, so a parked device leaves the runtime free. · why: #122 · enforced by: `tests/it/journal_liveness.rs`
- **INV-BOT-44** A real `SIGKILL` during an unanswered append leaves a clean journal, and the retry lands once. · why: #122 · enforced by: `tests/it/durable_crash_observation.rs`
- **INV-BOT-45** Tenant appends over separate files stay isolated at 10,000 journals with bounded tails. · why: #122 · enforced by: `tests/it/journal_scale.rs`
- **INV-BOT-47** A committed append with a lost reply is settled by readback, never resent. · why: #118 · enforced by: `tests/it/ambiguous_commit.rs`
- **INV-BOT-50** A durable record is synced on the store's owner thread, so no executor thread waits in a flush. · why: #122 · enforced by: `tests/it/resume_liveness.rs`
- **INV-BOT-51** The journal and the run store share one frame grammar in `journal::frame`. · why: #87 · enforced by: `journal::frame::tests`
- **INV-BOT-52** A durable step's cost is measured against a plain step and a journal append at one payload. · why: #87 · enforced by: `crates/lgwks-runtime/examples/resume_cost.rs`
- **INV-BOT-53** The run store holds every record at 10,000 concurrent runs of two tenants, read back after a reopen. · why: #87 · enforced by: `tests/it/sim_store_scale.rs`
- **INV-BOT-54** A host with a run store fsyncs each `remember` step before returning it. · why: #87 · enforced by: `tests/it/task_resume.rs`, `tests/it/sim_task_resume.rs`
- **INV-BOT-55** A recorded step replays only under the definition identity that produced it; drift is typed by axis. · why: T15 · enforced by: `tests/it/sim_replay_drift.rs`
- **INV-BOT-56** `Broker::adopt` claims the generation after the journal's committed history, never a fresh 1. · why: T16 · enforced by: `tests/it/sim_epoch_identity.rs`
- **INV-BOT-57** Each durable-ladder boundary recovers its own answer, and a kill during recovery changes no byte. · why: T14 · enforced by: `tests/it/durable_crash_observation.rs`
- **INV-BOT-58** Each identity field is refused by its own check as a typed variant, and counters never wrap. · why: T12 · enforced by: `tests/it/wrong_identity_evidence.rs`
- **INV-BOT-59** A run-store read failure reaches the caller as `FlowError::Store`, never as a drift. · why: T15 · enforced by: `tests/it/store_read_failure.rs`
- **INV-BOT-92** A durable `Checkpoint` round-trips through the run store, bounded. · why: #87 T27 · enforced by: `a_checkpoint_round_trips_through_the_run_store`
- **INV-BOT-93** Artifacts are keyed by `(tenant, digest)`, and writes to one key are serialized and idempotent. · why: #87 T28 · enforced by: `tests/it/sim_proposal.rs`
- **INV-BOT-100** `Host::submit` reattaches a repeated request and refuses a changed payload as `Conflict`. · why: #87 T30 · enforced by: `tests/it/request_key.rs`
- **INV-BOT-101** A dropped waiter or a host stop leaves the request on disk as `Submission::InFlight`. · why: #87 T17 · enforced by: `tests/it/request_key.rs`
- **INV-BOT-102** A host stop is never a request's recorded outcome. · why: #87 T30 · enforced by: `tests/it/sim_request_key.rs`
- **INV-BOT-130** Concurrent appends share one `sync_all` per batch, and a failed batch acknowledges none. · why: #152 · enforced by: `a_failed_batch_flush_acknowledges_nobody_and_folds_nothing`
- **INV-BOT-131** Group-commit evidence is read from a reopened store, never the acknowledging handle. · why: #152 · enforced by: `tests/it/durable_crash_group_commit.rs`
- **INV-BOT-132** One storage owner serves every durable store with `Settled`, `Unsynced` and `Committed` answers. · why: #152 · enforced by: `tests/it/sim_group_commit.rs`
- **INV-BOT-150** A lying length prefix is `JournalError::Corrupt` with the file intact; only a cut append is trimmed. · why: #262 · enforced by: `tests/it/sim_journal_tail.rs`
- **INV-STORE-REOPEN-1** What a run store, run ledger or tenant store acknowledges, its next open reads: while one handle writes the file, a write starts at the committed length and holds the open's ceilings, and a duplicate waits for its batch's flush. · why: 2026-12-24, a record after a torn-tail repair landed past the cut · enforced by: `records_acknowledged_after_a_repair_survive_the_next_open`, `charges_acknowledged_after_a_repair_survive_the_next_open`, `runs_begun_after_a_trim_survive_the_next_open`, `a_run_begun_on_a_whole_snapshot_overwrites_nothing`, `a_batch_cannot_carry_a_run_past_its_ceiling`, `a_ledger_past_one_runs_ceiling_in_total_still_opens`, `a_duplicate_in_a_batch_whose_flush_failed_is_not_answered_recorded`, `a_duplicate_of_a_record_whose_write_failed_is_not_answered_recorded`, `a_record_batched_before_a_shred_can_be_shredded_and_reopened`, `a_fully_shredded_run_refuses_its_burned_steps`
- **INV-BOT-152** A continued journal loses and duplicates nothing, with one authority after a crash at any seal step. · why: #267 · enforced by: `tests/it/sim_continuation_seal.rs`
- **INV-BOT-161** Two editors of one record give one winner and a typed `Conflict`, never a lost update; a loss costs one log line at any store size. · why: #278, #899 · enforced by: `tests/it/sim_cas.rs`, `tests/it/sim_cas_conflict_log.rs`
- **INV-BOT-170** `keyed::open_once` keeps one effect per caller key on a receiver with no idempotency key. · why: #676 · enforced by: `tests/it/sim_keyed.rs`, `tests/it/gh_issue.rs`
- **INV-BOT-182** Every durable step reaches the store through one `RunRecords` door that `conformance::check` holds. · why: #781 · enforced by: `tests/it/run_records.rs`
- **INV-BOT-186** A `RunStore` gives one recorded answer per step key, even inside one group-commit batch. · why: #784 · enforced by: `tests/it/sim_approval_extra.rs`
- **INV-BOT-187** A sealed record is ciphertext under its own key, and shredding the key keeps the chain verifiable. · why: #785 · enforced by: `tests/it/sim_sealed.rs`
- **INV-BOT-189** A dead durable sink refuses the start before anything is served. · why: #820 · enforced by: `tests/it/start_gate.rs`
- **INV-BOT-193** A whole-document store replace syncs the file before its rename and the directory after it. · why: #910 · enforced by: `durable::sim_durable`, `tests/it/sim_cas_disk.rs`
- **INV-BOT-195** A step on a spawned task keeps its run's store, definition and effect policy, so it records, replays and gates as the body does. · why: #909 · enforced by: `tests/it/sim_scope_run_state.rs`
- **INV-BOT-196** Concurrent resumes of one run on one host run each step body at most once; the losers are Refused with RunInFlight. · why: #1055 · enforced by: `tests/it/sim_resume_race.rs`
- **INV-BOT-197** A sealed store answers a never-recorded step `Ok(None)`, and a key refusal fails the pending listing typed, never shortens it. · why: #1085, ADR 0065 · enforced by: `tests/it/sealed_pending_fault.rs`, `tests/it/sim_sealed_pending.rs`
- **INV-BOT-198** Under a run store an `ask` records its whole answer with a digest of prompt and budget; a resume replays it without calling the model, and another prompt is `Drift::Input`. · why: ADR 0070 · enforced by: `tests/it/sim_ask_replay.rs`
- **INV-BOT-JOURNAL-LOCK** A second `FileJournal::open` of a held file is `JournalError::Locked` before a byte is read. · why: #641 · enforced by: `journal::file::tests::refusals`
- **INV-JOURNAL-HELD-1** A held journal reads, repairs and appends through the handle that locked it, so a mandatory lock refuses only others; a held successor still supersedes its predecessor, and a dropped journal unlocks only after its last append. · why: #1443, larry run 51584247990 · enforced by: `tests/it/sim_journal_reopen.rs`, `journal::held::tests`
- **INV-EPOCH-1** A `RecordedInstant` archives as eight little-endian bytes, and a seeded `EpochClock` reads no real clock. · why: #845 · enforced by: `tests/it/sim_recorded_instant.rs`
- **INV-RECORD-1** A `RecordJournal` acknowledges a frame only after it is synced, and corrupt bytes are refused. · why: #875 · enforced by: `journal::records::sim_records`
- **INV-PROJECTION-1** A `RecordProjection` folds in sequence within its row limit until a refusal poisons it. · why: #877 · enforced by: `tests/it/sim_record_projection.rs`
- **INV-STOP-1** A journaled stop moves forward only and survives a kill. · why: #878 · enforced by: `tests/it/sim_journaled_cancel.rs`
