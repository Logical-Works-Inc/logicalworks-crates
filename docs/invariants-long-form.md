# Invariants: the long form

`INVARIANTS.md` and each crate's `INVARIANTS.md` files are the enforced register: one short line per rule, with its reason and the test that enforces it, each file within 120 lines at 120 columns (ADR 0040). These pages keep the reasoning, the measurements and the stated limits behind each line, moved here when the register was cut to one line per rule (#381). Where the two disagree, the register's line is the rule and the page is the defect to fix. A Director correction or an incident fix adds or replaces its register line in the same PR, and its reasoning here.

| Page |
|---|
| [Surfaces and dependencies](invariants/surfaces.md) |
| [Defects that shipped](invariants/shipped-defects.md) |
| [Repairs and budgets](invariants/repairs.md) |
| [Clocks, readiness and inspection](invariants/clocks-and-readiness.md) |
| [Captured process output](invariants/process-output.md) |
| [Process cleanup](invariants/process-cleanup.md) |
| [Replay, epochs and record identity](invariants/replay-identity.md) |
| [Test stores](invariants/test-stores.md) |
| [Authoring trials](invariants/authoring-trials.md) |
| [lgwks_std](invariants/std.md) |
| [lgwks_ast](invariants/ast.md) |
| [Docs](invariants/docs.md) |
| [The durable run store](invariants/run-store.md) |
| [The effect journal](invariants/journal.md) |
| [Requests, leases and record versions](invariants/requests.md) |
| [Supervised processes and tasks](invariants/processes-and-tasks.md) |
| [The observation tick](invariants/observation.md) |
| [Sources, specs and authority](invariants/sources-and-authority.md) |
| [Reviews and publications](invariants/reviews.md) |
| [Model output and evidence](invariants/model-output.md) |
| [Governance as code](invariants/governance.md) |
| [Open questions for the Director](invariants/questions.md) |
