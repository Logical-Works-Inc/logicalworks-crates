//! What a supervisor shows its owner: its counters, its snapshot, the tasks it
//! tracks and its tenants' load, each read from the admission's own state.

use super::TaskId;
use super::report::{LiveTask, Stats, SupervisorSnapshot, TaskState};
use super::supervisor::Supervisor;
#[cfg(feature = "script")]
use crate::script::Tenant;

impl Supervisor {
    /// A snapshot of the counters.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::{Stats, Supervisor};
    ///
    /// fn counters(supervisor: &Supervisor) -> Stats {
    ///     supervisor.stats()
    /// }
    /// ```
    #[must_use]
    pub fn stats(&self) -> Stats {
        Stats {
            spawned: self.spawned,
            completed: self.completed,
            succeeded: self.succeeded,
            failed: self.failed,
            cancelled: self.cancelled,
            aborted: self.aborted,
            panicked: self.panicked,
            refused: self.refused,
            reports_dropped: self.reports_dropped,
        }
    }

    /// Number of retained Unix process-group cleanup obligations still charged
    /// to this supervisor's in-flight capacity.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::Supervisor;
    ///
    /// fn cleanups_owed(supervisor: &Supervisor) -> usize {
    ///     supervisor.pending_cleanup_count()
    /// }
    /// ```
    #[cfg(all(unix, feature = "process"))]
    #[must_use]
    pub fn pending_cleanup_count(&self) -> usize {
        self.cleanup_owners.pending_count()
    }

    /// A bounded, point-in-time view of what this supervisor owns right now.
    ///
    /// Reads the supervisor's own admission and reporting fields directly — the
    /// same fields [`Supervisor::stats`](crate::rt::supervise::Supervisor::stats) and the permit pool are built from — so
    /// what it reports and what the supervisor does cannot drift apart. It
    /// allocates a `Vec` proportional to the in-flight ceiling and retains
    /// nothing afterwards.
    ///
    /// # What it deliberately does not carry
    ///
    /// Terminal outcomes stay in the report stream ([`Supervisor::next_report`](crate::rt::supervise::Supervisor::next_report)),
    /// where the retention cap already governs them. A snapshot with its own copy
    /// of them would be a second ledger, and two ledgers disagree.
    ///
    /// `a_fresh_supervisor_snapshot_holds_every_permit` (`tests/it/rt_front_door.rs`) holds it: a
    /// supervisor of two reports a ceiling of two, two free permits and `NextAction::Admit`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::{Supervisor, SupervisorSnapshot};
    ///
    /// fn now(supervisor: &Supervisor) -> SupervisorSnapshot {
    ///     supervisor.snapshot()
    /// }
    /// ```
    #[must_use]
    pub fn snapshot(&self) -> SupervisorSnapshot {
        let live_limit = self.max_in_flight;
        let mut live: Vec<LiveTask> = Vec::with_capacity(self.identities.len().min(live_limit));
        let mut live_truncated: usize = 0;
        // Spawn order, from the supervisor's own identity map: the engine's join
        // order is arbitrary, and a listing that reordered itself between two
        // reads could not be asserted against.
        let mut ordered: Vec<TaskId> = self.identities.values().copied().collect();
        ordered.sort_unstable_by_key(|task| task.get());
        for (index, task) in ordered.into_iter().enumerate() {
            if index < live_limit {
                live.push(LiveTask {
                    task,
                    state: TaskState::Running { position: index },
                });
            } else {
                live_truncated = live_truncated.saturating_add(1);
            }
        }
        #[cfg(all(unix, feature = "process"))]
        let pending_cleanups = self.cleanup_owners.pending_count();
        SupervisorSnapshot {
            max_in_flight: self.max_in_flight,
            stats: self.stats(),
            live,
            live_truncated,
            cancelled: self.token.is_cancelled(),
            reports_pending: self.reports.len(),
            #[cfg(all(unix, feature = "process"))]
            pending_cleanups,
        }
    }

    /// How many tasks this supervisor is still tracking.
    ///
    /// The tracked count, not the accounting one:
    /// [`Stats::in_flight`](crate::rt::supervise::Stats::in_flight) reads
    /// `spawned - completed`, which keeps counting a task that ended and
    /// released its permit until the next reap. This reads the identity map
    /// `reap` drains, so it is the live tasks plus the ended-but-unreaped
    /// ones — it can briefly exceed the in-flight bound, exactly as the
    /// counters can, and
    /// [`Supervisor::snapshot`](crate::rt::supervise::Supervisor::snapshot) lists the first bound of
    /// it with the remainder in `live_truncated`. An owner reconciling its
    /// own ledger against this supervisor reads this and
    /// [`task_state`](Self::task_state), not the counters: a task the owner
    /// placed that this no longer tracks, with no report drained for it, is
    /// how a lost report shows itself (#703).
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::Supervisor;
    ///
    /// fn tracked(supervisor: &Supervisor) -> usize {
    ///     supervisor.in_flight()
    /// }
    /// ```
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.identities.len()
    }

    /// What `task` is doing right now, or `None` when this supervisor no
    /// longer tracks it.
    ///
    /// The checkable form of #703: a task the owner placed that is neither
    /// tracked here nor in a drained report was absorbed without attribution
    /// (counted in [`Stats::reports_dropped`](crate::rt::supervise::Stats::reports_dropped)) or was never
    /// placed. Terminal outcomes are not listed; they are in the report
    /// stream ([`Supervisor::next_report`](crate::rt::supervise::Supervisor::next_report)), so a task whose
    /// report is still queued already reads `None` here. The position is the
    /// spawn order among the tracked tasks, the same numbering
    /// [`Supervisor::snapshot`](crate::rt::supervise::Supervisor::snapshot) uses.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::{Supervisor, TaskId, TaskState};
    ///
    /// fn state_of(supervisor: &Supervisor, task: TaskId) -> Option<TaskState> {
    ///     supervisor.task_state(task)
    /// }
    /// ```
    #[must_use]
    pub fn task_state(&self, task: TaskId) -> Option<TaskState> {
        // One pass and no allocation: the spawn-order position is the count of
        // tracked identities issued before this one, so an owner reconciling
        // every task pays one pass per question rather than a copy and a sort.
        let mut tracked = false;
        let mut position = 0_usize;
        for live in self.identities.values() {
            if *live == task {
                tracked = true;
            } else if live.get() < task.get() {
                position = position.saturating_add(1);
            }
        }
        tracked.then_some(TaskState::Running { position })
    }

    /// How many of `tenant`'s admissions this supervisor holds, and how many it
    /// has waiting.
    ///
    /// `(in flight, queued)`, read from the same per-tenant counters admission
    /// charges and the round serves (INV-BOT-31's rule: inspection reads the
    /// admission's own state, never a second ledger). `(0, 0)` for a tenant that
    /// has never arrived, for an untenanted supervisor, and for one whose entry
    /// the scheduler has already retired as idle.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::{rt::supervise::Supervisor, script::Tenant};
    ///
    /// fn capacity(supervisor: &Supervisor, tenant: &Tenant) -> (usize, usize) {
    ///     supervisor.tenant_capacity(tenant)
    /// }
    /// ```
    #[cfg(feature = "script")]
    #[must_use]
    pub fn tenant_capacity(&self, tenant: &Tenant) -> (usize, usize) {
        match self.tenancy.as_ref() {
            Some(shell) => shell.counts_of(tenant),
            None => (0, 0),
        }
    }

    /// Cumulative admission-side cost of this supervisor's tenancy round.
    ///
    /// `(admit_ops, admit_nanos, release_ops, release_nanos)`: how many
    /// lock-hold arrival decisions the round has taken and their cumulative
    /// wall time in nanoseconds, beside how many releases completing tasks
    /// took through the same lock and theirs. The arrival half is the
    /// arrival's wait slot plus the round and the pump under the scheduler
    /// lock (#351's admission side). The wait to *take* that lock is not
    /// charged: it is another decision holding the round, counted by that
    /// decision. A tenanted admission's reap, its task spawn, and the
    /// executor's own polls are outside the counters too, so the remainder of
    /// a measured admission wait is the scheduling share. `(0, 0, 0, 0)` for a
    /// supervisor built without a [`TenancyPolicy`], which takes no round
    /// decisions at all.
    ///
    /// `one_tenanted_admission_takes_at_least_one_arrival_decision` (`tests/it/rt_front_door.rs`)
    /// holds it: one `spawn_for` on a supervisor of four takes at least one arrival decision.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::rt::supervise::Supervisor;
    ///
    /// fn cost(supervisor: &Supervisor) -> (u64, u64, u64, u64) {
    ///     supervisor.admission_cost()
    /// }
    /// ```
    #[cfg(feature = "script")]
    #[must_use]
    pub fn admission_cost(&self) -> (u64, u64, u64, u64) {
        match self.tenancy.as_ref() {
            Some(shell) => shell.decision_cost(),
            None => (0, 0, 0, 0),
        }
    }
}
