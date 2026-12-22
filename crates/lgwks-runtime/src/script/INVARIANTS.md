# `lgwks_runtime` invariants: flows, time and observation

The `lgwks_runtime` rules for clocks, observation, model output, repair, reviews, publication and the ECS world's
ticks, one short line per rule: rule · why · enforced by. The crate's other subjects are listed in
[`INVARIANTS.md`](../../INVARIANTS.md), and the rest is in the root [`INVARIANTS.md`](../../../../INVARIANTS.md).

- **INV-BOT-8** A state watch that returns to a value it landed before fires again (edge, not level). · why: 3291773c (#138)
- **INV-BOT-30** One declared `Clock` governs every deadline, and a paused logical clock never disables the wall watchdog. · why: #152 · enforced by: `tests/it/sim_clock.rs`
- **INV-BOT-33** A repair resumes one run once for exactly its ticket's needs, and the host grant never widens. · why: #87 T23 · enforced by: `tests/it/sim_repair.rs`
- **INV-BOT-34** A repair ticket's identity is its content; a repeat or an old epoch is refused and leaves the ledger as it was. · why: #87 T24 · enforced by: `tests/it/sim_repair.rs`
- **INV-BOT-35** A run's root budget is charged by every attempt and repair and never refilled. · why: #87 T13 · enforced by: `a_spent_budget_refuses_every_later_attempt`
- **INV-BOT-36** Each repair refusal arm is observable alone and leaves the file byte-identical. · why: #87 T24 · enforced by: `a_mixed_decision_order_pins_each_arm`
- **INV-BOT-37** Durable repair state is read back by a second host from the file, never a handle. · why: #87 T23 · enforced by: `a_repaired_run_survives_a_reopened_host`
- **INV-BOT-80** A GitHub publication is reported only from an independent read-back at the pinned head. · why: #151 · enforced by: `tests/it/pr_review_journey.rs`, `tests/it/sim_review_pr.rs`
- **INV-BOT-81** A review reads the named repository's bounded diff as data, and its outcomes stay distinct. · why: #151 · enforced by: `tests/it/gh_binding.rs`
- **INV-BOT-90** Model output is untrusted input admitted by a bounded decoder against the host's `Surface`. · why: #87 T26 · enforced by: `tests/it/sim_proposal.rs`
- **INV-BOT-91** A completion claim is `Admitted` only with its evidence and full coverage. · why: #87 T27 · enforced by: `tests/it/proposal.rs`
- **INV-BOT-94** Repeated unchanged failure reaches a finite `Intervention`, and new evidence never refunds spend. · why: #87 T29 · enforced by: `repeated_unchanged_failure_reaches_a_finite_intervention_t29`
- **INV-BOT-95** Untrusted output reaches a run only through `script::admit`, whose refusals are typed and located. · why: #87 · enforced by: `an_injected_instruction_is_refused_at_its_step_on_a_real_run`
- **INV-BOT-96** Each review refusal arm is its own seeded property. · why: #231 · enforced by: `tests/sim_review_families/subject_arms.rs`
- **INV-BOT-97** Saturation tiers reach a verified `Published` per run, one create per receiver. · why: #151 · enforced by: `tests/sim_review_path.rs`
- **INV-BOT-120** A baseline marked unsound by a `RefreshReason` is polled until a committed read spends the mark. · why: #87 T08 · enforced by: `tests/it/sim_observe_refresh.rs`
- **INV-BOT-121** A value replaced before any generation took it is reported as superseded. · why: #87 T09 · enforced by: `tests/it/observe_refresh.rs`
- **INV-BOT-122** A chain held open does not starve an independent chain. · why: #87 T06 · enforced by: `tests/it/observe_refresh.rs`
- **INV-BOT-123** A poll pending past its wall deadline is dropped and reported while its neighbours act. · why: #87 T06 · enforced by: `ecs::tests::an_expired_wave_still_reads_a_source_ready_on_its_next_turn`
- **INV-BOT-124** One lazy watchdog serves each observation wave, and a wave whose sources all answer starts none. · why: #87 T06 · enforced by: `tests/it/observe_refresh.rs`
- **INV-BOT-140** An awaited answer registers its waker before reading the slot, so no wakeup is lost. · why: #239 · enforced by: `an_answer_published_during_registration_still_wakes_the_poll`
- **INV-BOT-153** A reading is admitted only when two reads agree on length, mtime and BLAKE3. · why: #278 · enforced by: `tests/it/sim_stability.rs`
- **INV-BOT-155** A source may skip its poll only when its revision equals the one committed with the value. · why: #279 · enforced by: `tests/it/sim_change_ticks.rs`
- **INV-BOT-160** A lease minted on one clock is judged on another only within a declared skew bound. · why: #278 · enforced by: `tests/it/sim_skew.rs`
- **INV-BOT-174** `EcsBot::replace_grants` swaps grants between ticks without touching another bot. · why: #716 · enforced by: `tests/it/grant_replace.rs`
- **INV-BOT-177** A run enters the world through the journal, and each settled run fires once across a restart. · why: ADR 0006 · enforced by: `tests/it/sim_run_events.rs`
- **INV-BOT-179** A world ticks only when a tick is due, and one wake polls exactly one source. · why: ADR 0006 · enforced by: `src/ecs/wake/sim_wake.rs`
- **INV-BOT-183** An `await approval` parks holding no task, and a gated `act` runs only on an approval of its bytes. · why: #784 · enforced by: `tests/it/sim_approval.rs`
- **INV-BOT-184** `fetch`, `ask` and `send` each reach outside through one typed word under declared budgets. · why: #783 · enforced by: `tests/it/sim_outside_bounds.rs`
- **INV-BOT-199** Under a `justify` token rule an `ask` reserves its budget before the model and settles to the bill; racing asks never bill past the allowance, and a replay spends nothing. · why: ADR 0071 · enforced by: `tests/it/sim_ask_replay.rs`, `script::justify::tests`
