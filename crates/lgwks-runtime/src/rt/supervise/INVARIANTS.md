# `lgwks_runtime` invariants: supervised processes

The `lgwks_runtime` rules for spawn, capture, readiness, cleanup and confinement of child processes, one short line
per rule: rule · why · enforced by. The crate's other subjects are listed in [`INVARIANTS.md`](../../../INVARIANTS.md),
and the rest is in the root [`INVARIANTS.md`](../../../../../INVARIANTS.md).

- **INV-BOT-9** Process ownership covers descendants, cleanup reaps the tree, and a deadline counts from enable time. · why: bd9a372b, 2f88bad5 (#132)
- **INV-BOT-12** A process-group signal is sent only while the unreaped leader pins the group id. · why: #143 · enforced by: `tests/it/process_ownership.rs`
- **INV-BOT-13** Cleanup pending after its task ends moves to the bounded cleanup owner, and only observed absence frees capacity. · why: #143 · enforced by: `rt::supervise::tests`
- **INV-BOT-18** A supervised process reports only what it observed: bounded capture, exit, deadline and cleanup receipt. · why: #151 · enforced by: `tests/it/sim_process.rs`
- **INV-BOT-19** An `EPERM` from `killpg` on a present, unreaped group means present, and cleanup stays pending. · enforced by: `rt::supervise::tests::an_unsignalable_present_group_stays_pending_rather_than_failed`
- **INV-BOT-20** A `Host` task takes one permit per host for its tree; waiting is cancellable and the trail ring is bounded. · why: #87, #386 · enforced by: `tests/it/sim_cancel_under_load.rs`
- **INV-BOT-60** A readiness is a typed, generation-bound fact released without sleeping or polling. · why: #87 T18 · enforced by: `tests/it/sim_ready.rs`
- **INV-BOT-61** Service readiness is read from the child's own stdout in the read that captures it, with no timer. · why: #87 T18 · enforced by: `tests/it/ready.rs`
- **INV-BOT-70** `Host::run` never exceeds its admission ceiling at 10,000 runs and releases every permit on drop. · why: #203 · enforced by: `tests/it/sim_task_axes.rs`
- **INV-BOT-110** A child's framed output is read through the one `journal::frame` grammar, charged before allocation. · why: #87 T05 · enforced by: `tests/it/sim_process_output.rs`
- **INV-BOT-111** A captured stream reports head, capacity, total and truncation from one drain bounded by its ceiling. · why: #87 T05 · enforced by: `tests/it/sys_process_binding.rs`
- **INV-BOT-112** Cleanup signals the live leader's descendants by pid in bounded rounds and names the survivors. · why: #263, #272 · enforced by: `tests/it/process_escape.rs`
- **INV-BOT-113** A callback that never yields is detected from outside by a timed child and a real `SIGKILL`. · why: #87 T03 · enforced by: `tests/t03_non_yielding.rs`
- **INV-BOT-114** A capture's own cut reads as `CeilingReached`, never as the child's truncation or a clean end. · why: #87 T05 · enforced by: `tests/it/sys_process_binding.rs`
- **INV-BOT-115** The sys verbs report `stdout_frames` from the bytes `stdout` decodes. · why: #87 T05 · enforced by: `a_binary_record_round_trips_through_frames_while_stdout_is_lossy`
- **INV-BOT-156** Shutdown never reports a process that answered its token as aborted. · why: #263 · enforced by: `shutdown_reports_every_draining_cleanup_rather_than_aborting_it`
- **INV-BOT-157** `reap_orphaned_group` signals only a recorded pid whose start instant still matches. · why: #318 · enforced by: `tests/it/orphan_reap.rs`
- **INV-BOT-158** A cleanup that starts after its leader exited reads no process table and claims the group only. · why: #347 · enforced by: `a_leader_that_exited_on_its_own_reads_no_table_and_claims_no_tree`
- **INV-BOT-159** A child's environment is the in-order fold of its spec's deltas, and `env_clear` makes it an allowlist. · why: #337 · enforced by: `tests/it/sim_process_env.rs`
- **INV-BOT-163** On Windows a supervised process joins a job object, and cleanup is confirmed only by an empty job. · why: #263 · enforced by: `rt::supervise::job_cleanup::tests`, `tests/process_job.rs`
- **INV-BOT-164** A thousand trees cancelled at 1,000 in flight leave no descendant in `/proc`. · why: #263 · enforced by: `tests/it/process_fire.rs`
- **INV-BOT-176** A gated identified spawn is recorded before it runs and execs only on `release`. · why: #691 · enforced by: `tests/it/rt_process.rs`
- **INV-BOT-200** A Landlock allowlist holds 1 to 4,096 rules whose paths sum to at most 1 MiB, and one past either is refused by name before the fork. · why: #1114, ADR 0072 · enforced by: `tests/it/sim_landlock.rs`
- **INV-BOT-LEDGER-1** After any supervised run, a dropped supervisor's included, no leader stays tracked and no killed child stays parked, though no start follows. · why: #1128 G4, ADR 0081 · enforced by: `sim_ledgers_drain_after_every_shape_of_run`
- **INV-BOT-LIFELINE-1** Every supervised group is held on the lifeline before its start returns, and a start that cannot be held is refused. · why: #1160, ADR 0087 · enforced by: `a_supervised_group_dies_with_its_sigkilled_supervisor`
- **INV-BOT-DENY-1** A Linux `deny_beneath` child keeps `/dev`, and the caller's `/run/user/<uid>` is denied beside its subtrees, so the user manager cannot read them for it. · why: #1136, ADR 0083 · enforced by: `sim_deny_a_bwrap_denial_keeps_the_devices`, `sim_deny_saboteur_the_user_manager_cannot_read_a_denied_file`
