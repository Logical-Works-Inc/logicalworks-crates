# ADR 0114: the drishti broker audit fails closed, on a durable group-commit log

Status: **accepted**, 2026-12-08.
Approved-By: AskUserQuestion 1aa39413-1dbd-4fab-b36a-0ab41aaabbd0/toolu_016o23ATNihusQaW9fPiCRtR
Director answer: "Accept (Recommended)"

Stakeholders: hosts that embed the drishti native-host broker (widgets, the command bar, ML peers); the tenants whose
decisions it records; auditors who read the trail.
Concerns: a decision the trail does not hold; a trail lost to a crash; a flood that stalls every tenant.
Requirements: R10
Viewpoint: a host that must prove every broker decision, after a crash, to an auditor.
Elements and relations: `drishti::native_host::broker` (`AuditFn`, `AuditFault`, `BrokerError::Unaudited`);
`drishti::native_host::audit_log` (`AuditLog`, `AuditRecord`); `lgwks_deps::sqlite`; decision D18.

## Context

D18 required that every broker decision reach an audit sink. The sink returned nothing, so a sink that dropped a
record changed no decision: the audit failed open. A route was delivered before it was recorded. D18 named the gap:
"durable audit storage, sink backpressure" were not proved.

## Frontier

This is how the code I have written or will write attempts to be frontier and universal.
- Windows `CrashOnAuditFail` halts the whole machine when the security log cannot take an event
  (`STATUS_AUDIT_FAILED`, 0xC0000244), so one tenant's full log stops every tenant, and handle withdrawals stop too.
- Linux audit chooses silent, printk or panic on failure (`auditctl -f 0|1|2`; the default 1 only logs). It queues
  in a kernel backlog (`-b`, default 64) and waits `backlog_wait_time` when that is full.
- LevelDB's `DBImpl::Write` joins queued writers into one batch under the front writer, so one log sync serves many
  callers. PostgreSQL's `commit_delay` does the same for commits.
- Here each decision fails closed alone. A full queue refuses at once and never waits. An unregister always stands.
  Commits are shared without a background thread.

Strategic fit: drishti is the Logic OS frontend organ (mission: replace Microsoft's stack by 2027-03-21). An audited
desktop is what the CLOUD Act moat is sold on.

## Decision

- `AuditFn` returns `Result<(), AuditFault>` (`Full`, `Unavailable`). A refused record answers
  `BrokerError::Unaudited` and undoes the admission.
- A route is recorded before any listener or tap runs. A subscription or tap stays hidden until its record lands.
- An unregister stands whether or not its record lands; the lost record is logged at error level.
- `AuditLog` keeps records in one SQLite file through `lgwks_deps::sqlite::open` (WAL, `synchronous = FULL`), with
  `fullfsync`. It acknowledges a record only after its group commits. Its queue holds at most `capacity` records
  (at most 65,536), and a record past that answers `Full`. A commit waits at most 1 s on another lock holder.
- Each record says whether the broker verified its caller (a session or a live registration) or only took a forged or
  retired handle's claim. A claimed record stays under the tenant it names, as evidence, marked `verified = false`.
  Claimed records hold at most half the queue, so a forged-handle flood cannot starve a real tenant's decisions.
- A file-backed log reads through a second, read-only WAL connection, so a read never waits on the writer.

## Alternatives rejected

- A second, fallible constructor beside `Broker::new`: the fail-open path would keep shipping.
- Halting the broker on the first failed record (`CrashOnAuditFail`): every tenant stops, and so does every unregister.
- An async queue acknowledged before commit: a `kill -9` loses records the broker already acted on.
- Waiting when the queue is full (Linux `backlog_wait_time`): one slow disk stalls every decision.

## Consequences

`AuditFn` changes shape, so drishti takes a minor bump (0.4.0) at the next release. Every sink returns `Ok(())` or a
fault. The decision reverses if a host needs a decision to stand while its trail is down; that host would need a
separate, named degraded mode.

## Correspondence

Amends D18 in `crates/drishti/docs/decisions.md`. Adds INV-DRISHTI-AUDIT-1 and INV-DRISHTI-AUDIT-2 to
`crates/drishti/INVARIANTS.md`. Uses the estate store of `lgwks_deps::sqlite` (#696).

## Verification

- `sim_broker_refuses_every_decision_its_sink_cannot_record`: 300 seeds, each replayed for one trace hash.
- `a_locked_audit_store_refuses_the_decision_and_keeps_nothing`: a real file held locked by another connection.
- `audit_log_keeps_every_acknowledged_decision_across_kill_9`: SIGKILL after 1, 37 and 400 acknowledged records.
- `audit_log_group_commit_answers_concurrent_decisions`: on the Toronto box, 16 callers wrote 8,000 records in 170 ms,
  with registration p50 189 µs, p95 1.1 ms and p99 3.6 ms.
- `a_full_queue_refuses_at_once` and `a_committed_group_leaves_no_answer_behind` (unit tests).
- Opus risk review of #1243: `a_forged_handle_names_its_claimed_tenant_unverified`,
  `claimed_records_never_take_the_reserved_half`, `a_read_never_waits_on_the_writer`,
  `a_subscription_awaiting_its_record_hears_and_shows_nothing`, `a_refused_route_keeps_the_throttled_count`,
  `an_unrecorded_denial_answers_unaudited`, `an_unrecorded_telemetry_denial_answers_unaudited`.
- `api-drive-host` prints the durable trail (`durable=` lines) from a broker over an `AuditLog`.
