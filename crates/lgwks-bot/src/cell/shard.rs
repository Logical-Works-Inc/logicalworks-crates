//! One worker's tenants: their table, the capacity the shard owns and the
//! index of the tenants it may drop to make room.
//!
//! A shard is owned by one worker thread, so admission, eviction and the index
//! take no lock and read no shared atomic. A tenant is evictable while it holds
//! nothing (the host decides that after each apply and files the tenant here)
//! and no command of it is out. The index holds exactly the evictable tenants,
//! ordered by admission, so a full shard drops the first entry of the index, its
//! oldest evictable tenant, and the same history always drops the same one.
//! A newcomer costs `O(log n)` however many tenants the shard holds.
//!
//! A tenant that holds nothing but has a command out is parked, outside the
//! index, and filed again when the answer applies. The replies a tenant holds
//! are kept once each, so they number at most the commands the pool lets one
//! tenant have out (256 by default, 65,536 at most).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::reply::ReplySlot;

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
    /// Refused admissions since the parked tenants were last looked at.
    credit: usize,
}

impl Filing {
    /// No tenant filed.
    fn new() -> Self {
        Self {
            index: BTreeMap::new(),
            parked: BTreeMap::new(),
            credit: 0,
        }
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

/// One tenant's cell: its state and the command log it is the fold of.
pub(super) struct TenantCell<S, M> {
    /// The live state: `checkpoint` folded with `tail`.
    pub(super) state: S,
    /// The state as of the last checkpoint.
    pub(super) checkpoint: S,
    /// Messages applied since the checkpoint, in order.
    pub(super) tail: Vec<M>,
    /// The tail's total weight.
    pub(super) tail_bytes: usize,
    /// The tenant's name, its key in the table.
    name: Box<str>,
    /// Admission order, its key in the index.
    seq: u64,
    /// Where the tenant is filed under `seq`.
    filed: Filed,
    /// Replies the runner holds for commands this tenant has out, one entry per
    /// reply, until their answers settle them.
    held: Vec<Arc<ReplySlot>>,
}

impl<S: Default, M> TenantCell<S, M> {
    /// A tenant holding nothing, admitted as number `seq`.
    fn new(name: Box<str>, seq: u64) -> Self {
        Self {
            state: S::default(),
            checkpoint: S::default(),
            tail: Vec::new(),
            tail_bytes: 0,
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
        self.held.retain(|slot| !slot.is_settled());
        !self.held.is_empty()
    }

    /// Record that the runner took `slot` for a command. Every command of one
    /// request's chain holds the same slot, so a slot already held is not
    /// recorded again: the list is as long as the tenant has requests out.
    pub(super) fn hold(&mut self, slot: Arc<ReplySlot>) {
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

/// A worker's tenants.
pub(super) struct Shard<S, M> {
    /// The tenants by name.
    pub(super) table: BTreeMap<Box<str>, TenantCell<S, M>>,
    /// The evictable and the parked tenants.
    pub(super) filing: Filing,
    /// The most tenants the shard holds.
    capacity: usize,
    /// The admission number the next tenant takes.
    next_seq: u64,
}

impl<S: Default, M> Shard<S, M> {
    /// An empty shard of `capacity` tenants.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            table: BTreeMap::new(),
            filing: Filing::new(),
            capacity,
            next_seq: 0,
        }
    }

    /// Make room for `tenant` if it is new, dropping the oldest evictable
    /// tenant when the shard is full.
    pub(super) fn admit(&mut self, tenant: &str) -> Admission {
        if self.table.contains_key(tenant) {
            return Admission::Present;
        }
        let full = self.table.len() >= self.capacity;
        if full && !self.evict_one() {
            lgwks_std::trace::warn!(
                tenant,
                "cell: the tenant's shard is full of tenants to keep"
            );
            return Admission::Refused;
        }
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        self.table
            .insert(tenant.into(), TenantCell::new(tenant.into(), seq));
        if full {
            Admission::Replaced
        } else {
            Admission::Room
        }
    }

    /// Drop the oldest evictable tenant. When the index is empty the parked
    /// tenants are looked at first, in case an answer settled a reply without
    /// reaching the shard; that look costs the parked tenants, and is made once
    /// per as many refusals, so a flood of newcomers pays `O(1)` each.
    fn evict_one(&mut self) -> bool {
        if self.filing.index.is_empty() {
            self.release_settled();
        }
        while let Some((_, name)) = self.filing.index.pop_first() {
            if self.table.remove(&name).is_some() {
                return true;
            }
            lgwks_std::trace::warn!(
                tenant = &*name,
                "cell: the index named a tenant the table lacks"
            );
        }
        false
    }

    /// File again the parked tenants whose replies have all settled.
    fn release_settled(&mut self) {
        self.filing.credit = self.filing.credit.saturating_add(1);
        if self.filing.credit < self.filing.parked.len() {
            return;
        }
        self.filing.credit = 0;
        let names: Vec<Box<str>> = self.filing.parked.values().cloned().collect();
        for name in names {
            if let Some(cell) = self.table.get_mut(&name) {
                self.filing.file(cell, true);
            }
        }
    }
}
