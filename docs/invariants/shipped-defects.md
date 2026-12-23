# Defects that shipped

Each of these was a shipped defect. Treat the list as the spec. [Index](../invariants-long-form.md).

- **INV-BOT-1** Journal before acknowledge: a live settlement is journaled before it is acknowledged. · why: cef8059b (#112)
- **INV-BOT-2** A settlement binds to the generation it names; a transition binds to the payload it was opened under; a dispatch digest binds to the admitted input, not a revision. · why: ac2fbc11 (F03), d5da9cbb (F04), 3534e9e4 (#114)
- **INV-BOT-3** An abandoned entry and a recovered unknown are barriers, never skipped past. · why: fe1a7fde (F02), 98872468 (#113)
- **INV-BOT-4** A known effect outcome is kept even when its record fails to land; outcome receipts must be durable and bound. · why: bb3e152e (#111), 65236222, 9eafabed
- **INV-BOT-5** Observation fingerprints commit only together with their values; detached fingerprints are retired. · why: 78fa72d8 (#110), bb3b8802
- **INV-BOT-6** Stale effect controllers are fenced (generation/lease fencing). · why: d0610245 (#137)
- **INV-BOT-7** A journal read failure is an error, never `NoSuchWork`. Errors are not absence. · why: 7f3dd387 (#139)
- **INV-BOT-8** A state watch that returns to a previously landed value fires again (edge, not level, identity). · why: 3291773c (#138)
- **INV-BOT-9** Process ownership covers descendants; cleanup reaps the tree. A process spec deadline counts from enable time. · why: bd9a372b (#117), 2f88bad5 (#132)
- **INV-BOT-10** External handoffs are admitted on the real dispatch path, not a side path; locator ladder eligibility is enforced. · why: fff9d335 (#115), da0a3471 (#116)
- **INV-BOT-11** Builders that can be dropped unused are `#[must_use]` and state their authority. · why: bb2ee99f (#94)
- **INV-BOT-14** Shipped journals refuse appends and opens beyond their explicit event/byte ceilings without deleting or partially replaying committed or unresolved evidence. · why: #143 R06 · enforced by: `journal::tests::memory_journal_refuses_history_beyond_its_declared_limit`, `file::tests::scanning_refuses_a_complete_event_beyond_the_limit`, `file::tests::batch_admission_refuses_history_over_the_event_limit_without_writing`, and `file::tests::open_refuses_an_over_limit_file_without_truncating_it`
