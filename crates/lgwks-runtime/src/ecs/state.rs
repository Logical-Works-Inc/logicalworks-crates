//! The tick's owned state (W3, #1003): every value the tick reads and writes,
//! as a plain field, and the change stamps that answer "which sources moved
//! since the decision pass last ran".
//!
//! This replaced a `bevy_ecs` world. Each former resource is a field here, read
//! without a type-map lookup; the source entities became one column of domains
//! and one of [`Revisions`]; the two-system schedule became [`TickState::decide`],
//! two calls in the order the schedule's `.chain()` declared.
//!
//! [`Revisions`] answers what `Changed<Revision>` answered, by bevy's rule, and
//! `ecs/tests/sim_state.rs` holds the two to the same answer over 2,048 seeded
//! runs: a source moved if its revision was bumped after the decision pass last
//! *ran* — whether or not that run reached its query — and on the first run
//! every source counts as moved, because a spawned component reads as changed.

use std::time::Duration;

use crate::gate::GrantSet;
use crate::spec::Erased;

use super::EcsError;
use super::entry::RetrySchedule;
use super::fold::{fire_plan, observe_fold};
use super::ledger::Ledger;
use super::resources::{
    AdmitScratch, ChangeTicks, Committed, EcsChain, Invalidated, Plan, Policy, PollScratch,
    SlotAdmission, TickReport,
};
use super::runs::RunHooks;
use super::wake::Cadences;

/// Everything one bot's tick reads and writes, one field per fact.
pub(super) struct TickState {
    /// The capability proof the bot mints from; swapped by `replace_grants`.
    pub(super) grants: GrantSet,
    /// Effects fired on the most recent tick.
    pub(super) fired: usize,
    /// The first tick-time failure, parked here by the decision pass, which
    /// returns nothing, and taken by the tick.
    pub(super) error: Option<EcsError>,
    /// The retry schedule and this tick's one reading of its clock.
    pub(super) policy: Policy,
    /// The per-poll deadline, as the fold names it on a typed cancellation.
    /// Set from the same value as `EcsBot::poll_deadline`, which bounds the
    /// poll, so the number on the error and the number that bounded the poll
    /// cannot differ.
    pub(super) budget: Duration,
    /// Each chain's cadence and the bot's wakes.
    pub(super) cadences: Cadences,
    /// Each source's domain identifier, in chain order.
    pub(super) domains: Vec<String>,
    /// Each source's revision and change stamp, in chain order.
    pub(super) revisions: Revisions,
    /// Every chain, in declaration order.
    pub(super) chains: Vec<EcsChain>,
    /// The observed value per chain, from the most recent successful poll.
    ///
    /// Paired to `chains` by index, and by index only: a vector position
    /// carries no type. Nothing here proves that `observed[i]` belongs to
    /// `chains[i]`, which is why each value keeps its witness and the fold
    /// compares it against the chain's before committing anything.
    pub(super) observed: Vec<Option<Erased>>,
    /// The eligible work of the bot.
    pub(super) ledger: Ledger,
    /// The observation phase's results, staged for the fold.
    ///
    /// The verb futures are non-`Send` and may need an executor, so they are
    /// awaited by the driver *outside* the decision step, and what crosses into
    /// it is this data, one entry per chain in chain order: the fold commits
    /// positionally, so a result that arrived early cannot be committed to the
    /// wrong chain. An `Ok(None)` is not "no observation": it is the source's
    /// answer that its value is **equal** to the baseline it was handed, so the
    /// value already held stays. Only `Ok(Some(_))` carries a new payload.
    pub(super) polled: Vec<Result<Option<Erased>, EcsError>>,
    /// The revision each chain's committed value was read at, and this tick's.
    pub(super) ticks: ChangeTicks,
    /// The decision pass's per-tick scratch.
    pub(super) admit: AdmitScratch,
    /// Which chains moved on this tick, one flag per chain.
    pub(super) moved: Vec<bool>,
    /// The effect program the decision pass recorded.
    pub(super) plan: Plan,
    /// The observation phase's reusable buffers.
    pub(super) poll: PollScratch,
    /// The chains whose cached baseline cannot be trusted, and why.
    pub(super) invalidated: Invalidated,
    /// Whether each chain's committed observation has been admitted yet.
    pub(super) committed: Committed,
    /// What the most recent tick observed about its own sources.
    pub(super) report: TickReport,
    /// The run feed's bound system, once `RunFeed::bind` binds one.
    pub(super) hooks: Option<RunHooks>,
}

/// What [`TickState::new`] is built from: the parts `assemble` admitted.
pub(super) struct Parts {
    /// The grant set, cloned in so a caller's later change cannot narrow it.
    pub(super) grants: GrantSet,
    /// The retry schedule.
    pub(super) policy: RetrySchedule,
    /// The per-poll deadline.
    pub(super) budget: Duration,
    /// Each chain's cadence, already validated.
    pub(super) cadences: Cadences,
    /// The chains, in declaration order.
    pub(super) chains: Vec<EcsChain>,
    /// The ledger, with the journal's attempts folded in.
    pub(super) ledger: Ledger,
}

impl TickState {
    /// The state of a bot that has not ticked, sized to its chains where a
    /// buffer has a slot per chain, so the observation path never resizes them.
    /// `seen` starts empty of revisions: a chain with no committed value has
    /// nothing a source's revision could equal, so its first tick is a poll
    /// like any other.
    pub(super) fn new(parts: Parts) -> Self {
        let count = parts.chains.len();
        let domains = parts
            .chains
            .iter()
            .map(|chain| chain.source.domain_id().to_owned())
            .collect();
        Self {
            grants: parts.grants,
            fired: 0,
            error: None,
            policy: Policy::new(parts.policy),
            budget: parts.budget,
            cadences: parts.cadences,
            domains,
            revisions: Revisions::new(count),
            chains: parts.chains,
            // Not `vec![None; count]`: `Box<dyn Any>` is not `Clone`, so the
            // repeat-form macro cannot build this.
            observed: (0..count).map(|_| None).collect(),
            ledger: parts.ledger,
            polled: Vec::new(),
            ticks: ChangeTicks {
                seen: vec![None; count],
                polled: vec![None; count],
            },
            admit: AdmitScratch::default(),
            moved: Vec::new(),
            plan: Plan::default(),
            poll: PollScratch::default(),
            invalidated: Invalidated {
                reasons: vec![None; count],
            },
            committed: Committed {
                slots: vec![SlotAdmission::default(); count],
            },
            report: TickReport::default(),
            hooks: None,
        }
    }

    /// The decision step: commit the observations, then decide the effects.
    ///
    /// The order the schedule's `.chain()` declared, as two calls on one
    /// thread, so it is a property of this function rather than of an executor.
    pub(super) fn decide(&mut self) {
        observe_fold(self);
        fire_plan(self);
    }
}

/// The revision of every source, and the stamp of its last bump.
#[derive(Debug)]
pub(super) struct Revisions {
    /// The revision each source last moved to, in chain order.
    values: Vec<u64>,
    /// The epoch of each source's last bump; the spawn is epoch 1.
    stamps: Vec<u64>,
    /// The epoch a bump made now is stamped with.
    epoch: u64,
    /// The epoch the decision pass last ran at; a stamp above it has moved.
    seen: u64,
    /// Whether the decision pass has reached its query once, which is what
    /// `AdmitScratch::movers.is_some()` answered.
    queried: bool,
}

impl Revisions {
    /// `count` sources at revision zero, every one reading as moved.
    pub(super) fn new(count: usize) -> Self {
        Self {
            values: vec![0; count],
            stamps: vec![1; count],
            epoch: 1,
            seen: 0,
            queried: false,
        }
    }

    /// The revision `chain` last moved to, or zero for a chain it does not hold.
    pub(super) fn value(&self, chain: usize) -> u64 {
        match self.values.get(chain) {
            Some(value) => *value,
            None => 0,
        }
    }

    /// Record that `chain` moved: its revision steps and its stamp is now.
    pub(super) fn bump(&mut self, chain: usize) {
        if let (Some(value), Some(stamp)) = (self.values.get_mut(chain), self.stamps.get_mut(chain))
        {
            *value = value.wrapping_add(1);
            *stamp = self.epoch;
        }
    }

    /// The decision pass ran and returned before its query: every bump so far
    /// is behind it, as a system's `last_run` moves whether or not it queries.
    pub(super) fn ran(&mut self) {
        self.seen = self.epoch;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The decision pass's query: one flag per chain, set for every source
    /// bumped since the pass last ran. Counts as a run.
    pub(super) fn movers(&mut self, moving: &mut [bool]) {
        for (flag, stamp) in moving.iter_mut().zip(&self.stamps) {
            *flag = *stamp > self.seen;
        }
        self.queried = true;
        self.ran();
    }

    /// Whether the decision pass has queried once.
    pub(super) fn queried(&self) -> bool {
        self.queried
    }

    /// The epoch a bump made now is stamped with. It moves only when the
    /// decision pass runs, so an unchanged epoch is a step that did not run.
    #[cfg(test)]
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
}
