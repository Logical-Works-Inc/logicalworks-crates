//! One worker's tenants: their table, the capacity the shard owns and the
//! index of the tenants it may drop to make room.
//!
//! A shard is owned by one worker thread, so admission, eviction and the index
//! take no lock and read no shared atomic. A tenant is evictable while it holds
//! nothing (the host decides that after each apply and files the tenant here)
//! and no command of it is out. The index is ordered by admission, so a full
//! shard drops its oldest evictable tenant, and the same history always drops
//! the same one. Admission looks at no more than [`EVICT_PROBES`] index entries,
//! so a newcomer costs `O(log n)` however many tenants the shard holds.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::reply::ReplySlot;

/// Commands one tenant may have out before it is pinned.
const MAX_HELD: usize = 16;

/// Index entries one admission inspects before it refuses. A tenant with a
/// command out is skipped, moved to the back, and counts as one probe.
const EVICT_PROBES: usize = 8;

/// The tenants of a shard, keyed by name, and the evictable ones by admission.
pub(super) type Index = BTreeMap<u64, Box<str>>;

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
    /// Admission order, renewed when a probe skips the tenant; its key in the
    /// index.
    seq: u64,
    /// Whether the tenant is filed in the index under `seq`.
    filed: bool,
    /// Replies the runner holds for commands this tenant has out, until their
    /// answers settle them. At most [`MAX_HELD`].
    held: Vec<Arc<ReplySlot>>,
    /// Set when `held` overflowed: the tenant is never evictable again.
    pinned: bool,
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
            filed: false,
            held: Vec::new(),
            pinned: false,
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

    /// Record that the runner took `slot` for a command. Past [`MAX_HELD`] the
    /// tenant is pinned instead, so no answer can find it gone.
    pub(super) fn hold(&mut self, slot: Arc<ReplySlot>) {
        if self.in_flight() && self.held.len() >= MAX_HELD {
            lgwks_std::trace::warn!(
                tenant = &*self.name,
                "cell: too many commands are out; the tenant is pinned"
            );
            self.pinned = true;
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
    /// The evictable tenants by admission order.
    pub(super) index: Index,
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
            index: BTreeMap::new(),
            capacity,
            next_seq: 0,
        }
    }

    /// The next admission number.
    fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        seq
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
        let seq = self.take_seq();
        self.table
            .insert(tenant.into(), TenantCell::new(tenant.into(), seq));
        if full {
            Admission::Replaced
        } else {
            Admission::Room
        }
    }

    /// Drop the oldest evictable tenant that has no command out, looking at no
    /// more than [`EVICT_PROBES`] of them. A skipped tenant goes to the back of
    /// the index, so the probes of the next admission reach past it.
    fn evict_one(&mut self) -> bool {
        let mut skipped: Vec<Box<str>> = Vec::new();
        let mut dropped = false;
        for _ in 0..EVICT_PROBES {
            let Some((_, name)) = self.index.pop_first() else {
                break;
            };
            let Some(cell) = self.table.get_mut(&name) else {
                lgwks_std::trace::warn!(
                    tenant = &*name,
                    "cell: the index named a tenant the table lacks"
                );
                continue;
            };
            cell.filed = false;
            if cell.in_flight() {
                skipped.push(name);
                continue;
            }
            self.table.remove(&name);
            dropped = true;
            break;
        }
        for name in skipped {
            let seq = self.take_seq();
            if let Some(cell) = self.table.get_mut(&name) {
                cell.seq = seq;
                cell.filed = true;
                self.index.insert(seq, name);
            }
        }
        dropped
    }

    /// File `cell` in `index` when it `empty` and may be dropped, and take it
    /// out when it no longer is. Called after each apply.
    pub(super) fn file(index: &mut Index, cell: &mut TenantCell<S, M>, empty: bool) {
        match (empty && !cell.pinned, cell.filed) {
            (true, false) => {
                index.insert(cell.seq, cell.name.clone());
                cell.filed = true;
            }
            (false, true) => {
                index.remove(&cell.seq);
                cell.filed = false;
            }
            (true, true) | (false, false) => {}
        }
    }
}
