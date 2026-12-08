# `drishti` invariants

The `drishti` part of the invariant register, one short line per rule: rule · why · enforced by. The rest is in
[`INVARIANTS.md`](../../INVARIANTS.md).

- **INV-DRISHTI-AUDIT-1** No broker decision stands without its audit record: a refused record answers `Unaudited` and undoes the admission, a route is recorded before delivery, and an unregister always stands. · why: D18, ADR 0114 · enforced by: `sim_broker_refuses_every_decision_its_sink_cannot_record`, `a_locked_audit_store_refuses_the_decision_and_keeps_nothing`
- **INV-DRISHTI-AUDIT-2** `AuditLog` acknowledges a record only after its group commits, and a full queue answers `Full` at once. · why: ADR 0114 · enforced by: `audit_log_keeps_every_acknowledged_decision_across_kill_9`, `a_full_queue_refuses_at_once`
