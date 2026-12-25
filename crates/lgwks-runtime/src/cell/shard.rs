//! One worker's tenants: their table, the capacity the shard owns and the
//! index of the tenants it may drop to make room.
//!
//! A shard belongs to one worker thread at a time, and passes to the next when that
//! one dies, so admission, eviction and the index
//! take no lock, and read one atomic flag only when about to refuse. A tenant is evictable while it holds
//! nothing (the worker decides that after each commit and files the tenant here)
//! and no command of it is out. The index holds exactly the evictable tenants,
//! ordered by admission, so a full shard drops the first entry of the index, its
//! oldest evictable tenant, and the same history always drops the same one.
//! A newcomer costs one index pop however many tenants the shard holds
//! (`sim_a_flood_of_newcomers_at_a_full_shard_costs_one_comparison_each`).
//!
//! A tenant that holds nothing but has a command out is parked, outside the
//! index, and filed again when the answer applies. So is one with any other effect
//! out, or its answer could come back to a full shard with no place for it. A reply settled without its
//! answer reaching the shard raises a flag, and a shard that would refuse looks
//! at its parked tenants once for each raising, so it refuses only when none is
//! free. A tenant keeps each reply it has out once, and forgets the settled ones
//! at every hold, so its list is at most what it has out plus one message's
//! effects: the pools' per-tenant ceiling (256 each by default, 65,536 at most) and
//! [`MAX_OWED`](super::MAX_OWED) bound it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::reply::ReplySlot;
use super::{CRASH_WINDOW, MAX_CRASHES};

/// The most tenants whose crashes one shard counts. Past it, the record with the
/// fewest crashes goes, so names used once cannot push out a tenant at its bound.
const MAX_CRASHERS: usize = 1_024;

/// The most answers kept for one quarantined tenant: as many as a mailbox holds
/// by default. A quarantined tenant asks for no more work, so few reach it.
const MAX_KEPT_ANSWERS: usize = 1_024;

/// Tenant names by admission number.
type ByAdmission = BTreeMap<u64, Box<str>>;

/// Where a tenant is filed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filed {
    /// Nowhere: it holds something.
    No,
    /// In the index: it holds nothing and no command is out.
    Index,
    /// Parked: it holds nothing but a command is out.
    Parked,
}

/// The evictable tenants, and the ones that would be but for a command out.
pub(super) struct Filing {
    /// The evictable tenants.
    index: ByAdmission,
    /// The tenants that hold nothing and have a command out.
    parked: ByAdmission,
    /// Raised by a held reply settled without the worker applying its answer
    /// (the pool refusing or cutting a command): a parked tenant may be free.
    settled: Arc<AtomicBool>,
}

impl Filing {
    /// No tenant filed.
    fn new() -> Self {
        Self {
            index: BTreeMap::new(),
            parked: BTreeMap::new(),
            settled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Record that the runner took `slot` for a command of `cell`, and watch
    /// the slot for a settling no worker applies.
    pub(super) fn hold<S, M>(&self, cell: &mut TenantCell<S, M>, slot: Arc<ReplySlot>) {
        slot.watch(&self.settled);
        cell.hold(slot);
    }

    /// Record `out`, the slots of the effects `cell` has just sent out, and watch
    /// each as [`Filing::hold`] does.
    pub(super) fn hold_all<S, M>(&self, cell: &mut TenantCell<S, M>, out: Vec<Arc<ReplySlot>>) {
        if out.is_empty() {
            return;
        }
        cell.held.retain(|held| !held.is_released());
        for slot in &out {
            slot.watch(&self.settled);
        }
        cell.held.extend(out);
    }

    /// File `cell` where it belongs once `empty` is known: nowhere when it holds
    /// something, parked when a command is out, in the index otherwise. Called
    /// after each apply, and after the runner holds a reply.
    pub(super) fn file<S, M>(&mut self, cell: &mut TenantCell<S, M>, empty: bool) {
        let want = if !empty {
            Filed::No
        } else if cell.in_flight() {
            Filed::Parked
        } else {
            Filed::Index
        };
        if want == cell.filed {
            return;
        }
        match cell.filed {
            Filed::Index => self.index.remove(&cell.seq),
            Filed::Parked => self.parked.remove(&cell.seq),
            Filed::No => None,
        };
        match want {
            Filed::Index => self.index.insert(cell.seq, cell.name.clone()),
            Filed::Parked => self.parked.insert(cell.seq, cell.name.clone()),
            Filed::No => None,
        };
        cell.filed = want;
    }
}

/// One tenant's state and the command log it is the fold of.
pub(super) struct World<S, M> {
    /// The live state: `checkpoint` folded with `tail`.
    pub(super) state: S,
    /// The state as of the last checkpoint.
    pub(super) checkpoint: S,
    /// Messages applied since the checkpoint, in order.
    pub(super) tail: Vec<M>,
    /// The tail's total weight.
    pub(super) tail_bytes: usize,
}

/// The workers one tenant ended, in a window counted from the first.
struct Crashes<M> {
    /// Workers ended since `since`.
    count: u32,
    /// When the window opened, on the host's clock.
    since: Duration,
    /// Answers that came while the tenant was refused, in order.
    kept: VecDeque<M>,
}

impl<M> Crashes<M> {
    /// One crash, which opens a window at `now`.
    fn first(now: Duration) -> Self {
        Self {
            count: 1,
            since: now,
            kept: VecDeque::new(),
        }
    }

    /// Whether the window is still open at `now`.
    fn is_open(&self, now: Duration) -> bool {
        now.saturating_sub(self.since) < CRASH_WINDOW
    }
}

/// One tenant's cell: its world, and what the shard keeps about it. No code of
/// the tenant's runs on anything here but the world.
pub(super) struct TenantCell<S, M> {
    /// The tenant's world. Only its worker locks it, so it is never contended: a
    /// poisoned lock means the tenant's code ended a worker with it half changed.
    pub(super) world: Mutex<World<S, M>>,
    /// Whether comparing the state with the default ended a worker: it is not
    /// compared again, and the tenant is never dropped.
    pub(super) keep: bool,
    /// The tail length below which no checkpoint is tried, after a clone of the
    /// state ended a worker. Zero once a checkpoint has succeeded.
    pub(super) retry_at: usize,
    /// Refusals its own worker made and it has not heard yet.
    pub(super) owed: usize,
    /// The tenant's name, its key in the table.
    name: Box<str>,
    /// Admission order, its key in the index.
    seq: u64,
    /// Where the tenant is filed under `seq`.
    filed: Filed,
    /// Replies the runner holds for commands and other effects this tenant has out,
    /// one entry per reply, until their answers settle them.
    held: Vec<Arc<ReplySlot>>,
}

impl<S: Default, M> TenantCell<S, M> {
    /// A tenant holding nothing, admitted as number `seq`.
    fn new(name: Box<str>, seq: u64) -> Self {
        Self {
            world: Mutex::new(World {
                state: S::default(),
                checkpoint: S::default(),
                tail: Vec::new(),
                tail_bytes: 0,
            }),
            keep: false,
            retry_at: 0,
            owed: 0,
            name,
            seq,
            filed: Filed::No,
            held: Vec::new(),
        }
    }
}

impl<S, M> TenantCell<S, M> {
    /// Whether a command of this tenant still waits on its answer. A settled
    /// reply is forgotten.
    fn in_flight(&mut self) -> bool {
        self.held.retain(|slot| !slot.is_released());
        !self.held.is_empty()
    }

    /// Record that the runner took `slot` for a command, after forgetting the
    /// replies already settled, so a tenant of any state holds no more than the
    /// requests it has out, and one more. Every command of one request's chain
    /// holds the same slot, so a slot already held is not recorded again.
    fn hold(&mut self, slot: Arc<ReplySlot>) {
        self.held.retain(|held| !held.is_released());
        if self.held.iter().any(|held| Arc::ptr_eq(held, &slot)) {
            return;
        }
        self.held.push(slot);
    }
}

/// What admitting a tenant did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    /// The tenant was already here.
    Present,
    /// The tenant was added to a shard with room.
    Room,
    /// The tenant was added in place of the oldest evictable one.
    Replaced,
    /// The shard is full and holds no evictable tenant.
    Refused,
}

/// What admitting a tenant did, and the tenant it dropped. The caller drops that
/// one last, since its state's own drop may panic.
type Admitted<S, M> = (Admission, Option<TenantCell<S, M>>);

/// A worker's tenants.
pub(super) struct Shard<S, M> {
    /// The tenants by name.
    pub(super) table: BTreeMap<Box<str>, TenantCell<S, M>>,
    /// The evictable and the parked tenants.
    pub(super) filing: Filing,
    /// The tenants that ended a worker lately, kept apart from `table` so that
    /// dropping a tenant does not forget what it cost.
    crashes: BTreeMap<Box<str>, Crashes<M>>,
    /// The most tenants the shard holds.
    capacity: usize,
    /// The admission number the next tenant takes.
    next_seq: u64,
    /// Looks at the parked tenants since the host last took the count.
    swept: u64,
}

impl<S, M> Shard<S, M> {
    /// Record that `tenant` ended a worker at `now`.
    pub(super) fn crashed(&mut self, tenant: &str, now: Duration) {
        if let Some(crashes) = self.crashes.get_mut(tenant) {
            if crashes.is_open(now) {
                crashes.count = crashes.count.saturating_add(1);
            } else {
                crashes.count = 1;
                crashes.since = now;
            }
            return;
        }
        if self.crashes.len() >= MAX_CRASHERS {
            self.crashes
                .retain(|_, crashes| crashes.is_open(now) || !crashes.kept.is_empty());
        }
        if self.crashes.len() >= MAX_CRASHERS {
            let fewest = self.crashes.iter().min_by_key(|entry| entry.1.count);
            if let Some(name) = fewest.map(|entry| entry.0.clone())
                && let Some(gone) = self.crashes.remove(&name)
                && !gone.kept.is_empty()
            {
                lgwks_std::trace::warn!(
                    tenant = &*name,
                    answers = gone.kept.len(),
                    "cell: too many tenants crash; kept answers are dropped"
                );
            }
        }
        self.crashes.insert(tenant.into(), Crashes::first(now));
    }

    /// Whether `tenant` ended its most workers in a window still open. The clock
    /// is read only for a tenant at the bound.
    pub(super) fn is_quarantined(&self, tenant: &str, now: impl FnOnce() -> Duration) -> bool {
        match self.crashes.get(tenant) {
            Some(crashes) => crashes.count >= MAX_CRASHES && crashes.is_open(now()),
            None => false,
        }
    }

    /// Refusals `tenant` has still to hear.
    pub(super) fn owed(&self, tenant: &str) -> usize {
        self.table.get(tenant).map_or(0, |cell| cell.owed)
    }

    /// Keep `answer` for a quarantined `tenant`.
    pub(super) fn keep_answer(&mut self, tenant: &str, answer: M) {
        match self.crashes.get_mut(tenant) {
            Some(crashes) if crashes.kept.len() < MAX_KEPT_ANSWERS => {
                crashes.kept.push_back(answer);
            }
            Some(_) | None => {
                lgwks_std::trace::warn!(
                    tenant,
                    "cell: a quarantined tenant has too many answers; one is dropped"
                );
            }
        }
    }

    /// Take the answers kept for `tenant`, in order.
    pub(super) fn take_answers(&mut self, tenant: &str) -> VecDeque<M> {
        match self.crashes.get_mut(tenant) {
            Some(crashes) => core::mem::take(&mut crashes.kept),
            None => VecDeque::new(),
        }
    }
}

impl<S: Default, M> Shard<S, M> {
    /// The looks at the parked tenants since the last call, for the host's
    /// counter.
    pub(super) fn take_swept(&mut self) -> u64 {
        std::mem::take(&mut self.swept)
    }

    /// An empty shard of `capacity` tenants.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            table: BTreeMap::new(),
            filing: Filing::new(),
            crashes: BTreeMap::new(),
            capacity,
            next_seq: 0,
            swept: 0,
        }
    }

    /// Make room for `tenant` if it is new, dropping the oldest evictable
    /// tenant when the shard is full. A newcomer holds nothing, so it is filed as
    /// evictable until a message commits something.
    pub(super) fn admit(&mut self, tenant: &str) -> Admitted<S, M> {
        if self.table.contains_key(tenant) {
            return (Admission::Present, None);
        }
        let full = self.table.len() >= self.capacity;
        if full && !self.may_evict() {
            lgwks_std::trace::warn!(
                tenant,
                "cell: the tenant's shard is full of tenants to keep"
            );
            return (Admission::Refused, None);
        }
        // The state's own default may panic, so it runs before anything changes.
        let mut fresh = TenantCell::new(tenant.into(), self.next_seq);
        let evicted = if full { self.evict_one() } else { None };
        if full && evicted.is_none() {
            return (Admission::Refused, None);
        }
        self.next_seq = self.next_seq.saturating_add(1);
        self.filing.file(&mut fresh, true);
        self.table.insert(tenant.into(), fresh);
        let admission = if full {
            Admission::Replaced
        } else {
            Admission::Room
        };
        (admission, evicted)
    }

    /// Whether a tenant is evictable. When the index is empty the parked tenants
    /// are looked at, but only if a held reply settled without its answer
    /// reaching the shard since the last look: a refusal costs one atomic swap,
    /// and the look costs the parked tenants once per such settling.
    fn may_evict(&mut self) -> bool {
        if self.filing.index.is_empty() && self.filing.settled.swap(false, Ordering::AcqRel) {
            self.release_settled();
        }
        !self.filing.index.is_empty()
    }

    /// Take the oldest evictable tenant out.
    fn evict_one(&mut self) -> Option<TenantCell<S, M>> {
        while let Some((_, name)) = self.filing.index.pop_first() {
            if let Some(evicted) = self.table.remove(&name) {
                return Some(evicted);
            }
            lgwks_std::trace::warn!(
                tenant = &*name,
                "cell: the index named a tenant the table lacks"
            );
        }
        None
    }

    /// File again the parked tenants whose replies have all settled.
    fn release_settled(&mut self) {
        self.swept = self.swept.saturating_add(1);
        let names: Vec<Box<str>> = self.filing.parked.values().cloned().collect();
        for name in names {
            if let Some(cell) = self.table.get_mut(&name) {
                self.filing.file(cell, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::Response;

    /// A tenant of a state that is never the default after its first message.
    fn stateful() -> TenantCell<u8, ()> {
        TenantCell::new("t".into(), 0)
    }

    fn reply() -> Arc<ReplySlot> {
        Arc::new(ReplySlot::new())
    }

    fn answer(slot: &ReplySlot) {
        slot.complete(Response::new(200, Vec::new()));
    }

    #[test]
    fn a_stateful_tenant_forgets_each_reply_once_answered() {
        let mut filing = Filing::new();
        let mut cell = stateful();
        for _ in 0..1_000 {
            let slot = reply();
            cell.hold(Arc::clone(&slot));
            filing.file(&mut cell, false);
            assert!(cell.held.len() <= 1, "answered replies were kept");
            answer(&slot);
        }
        let out: Vec<Arc<ReplySlot>> = (0..1_000).map(|_| reply()).collect();
        for (at, slot) in out.iter().enumerate() {
            cell.hold(Arc::clone(slot));
            filing.file(&mut cell, false);
            assert_eq!(cell.held.len(), at + 1, "more replies than requests out");
        }
        for slot in &out {
            answer(slot);
        }
        cell.hold(reply());
        assert_eq!(cell.held.len(), 1, "answered replies were kept");
    }

    /// Catches a tenant dropped for a newcomer once its client was told, while the
    /// refusal its handler is owed is still on its way.
    #[test]
    fn an_early_answer_keeps_the_tenants_place_until_the_slot_completes() {
        let mut filing = Filing::new();
        let mut cell = stateful();
        let early = reply();
        filing.hold(&mut cell, Arc::clone(&early));
        early.answer_early(Response::new(502, Vec::new()));
        assert!(early.is_settled(), "the client is told");
        filing.file(&mut cell, true);
        assert_eq!(cell.filed, Filed::Parked);
        assert!(!filing.settled.load(Ordering::Acquire));
        answer(&early);
        assert!(filing.settled.load(Ordering::Acquire));
        filing.file(&mut cell, true);
        assert_eq!(cell.filed, Filed::Index);
    }

    #[test]
    fn a_chain_of_commands_on_one_reply_holds_it_once() {
        let mut cell = stateful();
        let slot = reply();
        for _ in 0..50 {
            cell.hold(Arc::clone(&slot));
        }
        assert_eq!(cell.held.len(), 1, "one reply was held more than once");
    }

    #[test]
    fn only_a_completion_no_worker_applied_raises_the_shard_flag() {
        let filing = Filing::new();
        let mut cell = stateful();
        let applied = reply();
        filing.hold(&mut cell, Arc::clone(&applied));
        applied.complete_applied(Response::new(200, Vec::new()));
        assert!(
            !filing.settled.load(Ordering::Acquire),
            "an applied answer raised it"
        );
        let cut = reply();
        filing.hold(&mut cell, Arc::clone(&cut));
        answer(&cut);
        assert!(
            filing.settled.load(Ordering::Acquire),
            "an unapplied settling did not"
        );
        filing.settled.store(false, Ordering::Release);
        let late = reply();
        answer(&late);
        filing.hold(&mut cell, late);
        assert!(
            filing.settled.load(Ordering::Acquire),
            "a reply settled before its hold did not"
        );
    }
}
