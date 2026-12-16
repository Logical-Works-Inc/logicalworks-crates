//! The round's own mechanics: the state one tenant retains, how an arrival
//! parks, and how a freed permit is served. The public decisions in the parent
//! module drive these; nothing here is reachable from outside the scheduler.

use std::collections::VecDeque;

use super::{Arrival, DeficitRoundRobin, Grant, GrantOutcome, Tenant};

/// The fair-queuing state one tenant retains while it is not idle.
///
/// Private to the scheduler: a caller that could edit a deficit could hand
/// itself a turn, and the point of this type is that the order is decided by
/// the algorithm and nothing else.
#[derive(Debug)]
pub(super) struct Entry<W> {
    /// Waiting admissions, oldest first.
    pub(super) queue: VecDeque<W>,
    /// Waiters in `queue` whose owner has gone away, not yet skipped by a
    /// grant. They cost nothing to keep until the next grant passes them, and
    /// counting them separately is what keeps the queue bound honest — a bound
    /// that counted abandoned waiters would refuse live work on behalf of
    /// callers that left.
    pub(super) abandoned: usize,
    /// Admissions currently charged to this tenant. Bounded by the policy's
    /// per-tenant ceiling by construction: it rises only in `arrive`'s
    /// immediate path and in `grant`, both of which check the ceiling first.
    pub(super) in_flight: usize,
    /// The tenant's unspent turn, in permits. Grows by the weight when a turn
    /// opens, shrinks by one per grant, resets when the queue empties.
    deficit: u32,
    /// Whether a turn is open for this tenant — it is at the front of the ring
    /// with deficit remaining.
    turn_open: bool,
    /// Whether the tenant is on the active ring. Only tenants with waiters
    /// **under their ceiling** are on the ring; a tenant at its ceiling parks
    /// off it until one of its admissions completes.
    pub(super) on_ring: bool,
}

impl<W> Default for Entry<W> {
    /// An idle entry: nothing waiting, nothing in flight, no turn, off the
    /// ring.
    ///
    /// Written by hand rather than derived, because the derive would demand
    /// `W: Default` and a waiter is whatever the executor parked — a wait
    /// slot, a number in a simulation — none of which is default-constructible
    /// and none of which needs to be.
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            abandoned: 0,
            in_flight: 0,
            deficit: 0,
            turn_open: false,
            on_ring: false,
        }
    }
}

impl<W> Entry<W> {
    /// Give up the ring seat and close the turn, so the tenant's next turn
    /// starts from its weight and not from a deficit it left behind.
    pub(super) fn leave_ring(&mut self) {
        self.on_ring = false;
        self.deficit = 0;
        self.turn_open = false;
    }

    /// Waiters still owned by somebody.
    pub(super) fn live(&self) -> usize {
        self.queue.len().saturating_sub(self.abandoned)
    }

    /// Whether nothing of this tenant is retained.
    pub(super) fn is_idle(&self) -> bool {
        self.queue.is_empty() && self.in_flight == 0 && !self.on_ring
    }
}

impl<W> DeficitRoundRobin<W> {
    /// [`arrive`](Self::arrive), building the waiter only when the arrival
    /// actually parks.
    ///
    /// An arrival admitted at once or refused never needs a waiter, and under a
    /// flood those are most arrivals. Building the waiter up front made every
    /// decision pay an allocation and a free, so its cost rode on the
    /// allocator's contention rather than on the round (#375). `make_waiter`
    /// runs at most once, and only on the [`Arrival::Queued`] path.
    pub(crate) fn arrive_with<P, F, M>(
        &mut self,
        tenant: &Tenant,
        make_waiter: M,
        acquire: F,
    ) -> Arrival<P>
    where
        F: FnOnce() -> Option<P>,
        M: FnOnce() -> W,
    {
        self.step(1);
        let ceiling = self.policy.per_tenant_limit;
        let queue_limit = self.policy.queue_per_tenant;
        // The entry exists from the first arrival and is removed once idle, so
        // a tenant that arrives, drains and leaves costs nothing afterwards.
        let entry = self.entries.entry(tenant.clone()).or_default();
        if self.ring.is_empty()
            && entry.in_flight < ceiling
            && let Some(permit) = acquire()
        {
            entry.in_flight = entry.in_flight.saturating_add(1);
            return Arrival::Immediate(permit);
        }
        if entry.live() >= queue_limit {
            // The empty entry an arrival may have created must not outlive the
            // refusal that created it: an idle tenant with no queue is
            // indistinguishable from one that never arrived.
            if entry.is_idle() {
                self.entries.remove(tenant);
            }
            return Arrival::Refused { limit: queue_limit };
        }
        if self.retained >= self.policy.queue_total {
            // The supervisor's own bound, checked after the tenant's so the
            // refusal names the loudest owner of the pressure first: a caller who
            // is told "this tenant is at its bound" can fix it, and a caller told
            // "the supervisor is full" cannot. The entry is removed for the same
            // reason as above.
            if entry.is_idle() {
                self.entries.remove(tenant);
            }
            return Arrival::SupervisorFull {
                limit: self.policy.queue_total,
            };
        }
        entry.queue.push_back(make_waiter());
        self.retained = self.retained.saturating_add(1);
        // A tenant at its ceiling parks off the ring; `note_release` re-arms it
        // the moment one of its admissions completes. The waiter is still
        // counted against the queue bound, which is the bound that protects the
        // supervisor's memory while it waits.
        if !entry.on_ring && entry.in_flight < ceiling {
            entry.on_ring = true;
            self.ring.push_back(tenant.clone());
        }
        Arrival::Queued
    }

    /// The body of [`grant`](Self::grant): walk the ring from its front until a
    /// tenant with a live waiter takes `permit`, or hand it back idle.
    pub(super) fn serve<P, F>(&mut self, permit: P, is_live: &mut F) -> GrantOutcome<W, P>
    where
        F: FnMut(&W) -> bool,
    {
        loop {
            self.step(1);
            let Some(front) = self.ring.front().cloned() else {
                return GrantOutcome::Idle(permit);
            };
            let Some(entry) = self.entries.get_mut(&front) else {
                // Unreachable — a ring member always has an entry — but handled
                // rather than asserted: a ring that outlived its entry would
                // spin, and dropping the stale member repairs it.
                self.ring.pop_front();
                continue;
            };
            // Skip the abandoned heads this tenant accumulated. Each skip spends
            // one unit of `abandoned`, so the count cannot drift.
            let mut skipped = 0_u64;
            while entry.queue.front().is_some_and(|waiter| !is_live(waiter)) {
                entry.queue.pop_front();
                entry.abandoned = entry.abandoned.saturating_sub(1);
                self.retained = self.retained.saturating_sub(1);
                skipped = skipped.saturating_add(1);
            }
            self.work = self.work.saturating_add(skipped);
            if entry.queue.is_empty() {
                // Nothing left to serve: retire the member and try the next.
                self.ring.pop_front();
                entry.leave_ring();
                if entry.is_idle() {
                    self.entries.remove(&front);
                }
                continue;
            }
            // Ring members are servable by construction — `arrive` and
            // `note_release` arm them only under the ceiling and `grant` parks
            // them at it — so the turn opens here without a second check.
            if !entry.turn_open {
                let weight = self.policy.weight_of(&front).get();
                entry.deficit = entry.deficit.saturating_add(weight);
                entry.turn_open = true;
            }
            let Some(waiter) = entry.queue.pop_front() else {
                continue;
            };
            self.retained = self.retained.saturating_sub(1);
            entry.deficit = entry.deficit.saturating_sub(1);
            entry.in_flight = entry.in_flight.saturating_add(1);
            let drained = entry.queue.is_empty();
            let at_ceiling = entry.in_flight >= self.policy.per_tenant_limit;
            if drained || at_ceiling || entry.deficit == 0 {
                // The turn closes. A drained queue retires the member; a ceiling
                // parks it for `note_release` to re-arm; a spent deficit
                // rotates it behind the tenants that have not had this turn yet.
                self.ring.pop_front();
                if drained || at_ceiling {
                    entry.leave_ring();
                    if entry.is_idle() {
                        self.entries.remove(&front);
                    }
                } else {
                    entry.turn_open = false;
                    self.ring.push_back(front.clone());
                }
            }
            return GrantOutcome::Granted(Grant {
                tenant: front,
                waiter,
                permit,
            });
        }
    }
}
