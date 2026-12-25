//! Where effects run: a bounded pool of owned threads, off every worker.
//!
//! A service may block on a durable write or a slow call, so it cannot run on the
//! worker that owns its tenant, which would stall that worker's other tenants. The
//! runner hands it here without waiting. Three bounds hold: how many threads run,
//! how many effects one host has out, and how many of those one tenant may have, so
//! a noisy tenant is refused before it fills the pool (ADR 0025, ADR 0134).
//!
//! An app has one pool for commands and one for every other effect, so neither can
//! starve the other. They differ in four ways:
//!
//! - Commands of one tenant run beside each other. Its other effects run one at a
//!   time, in the order its log gave them, and so take one thread at most.
//! - A command that follows other effects of its message waits for them to end, so a
//!   handler that audits and then pays never pays first. It holds no thread, and a
//!   place among the waiting commands, which have ceilings of their own. When its turn
//!   comes it takes a place of the command pool for that one, so what waits keeps out
//!   neither a command that could run nor the effects it waits for. With no place then
//!   it is answered as at a full pool ([`Pool::hand_after`]).
//! - A command queued past the deadline is not run, since whoever waited on it has
//!   heard `504`. Another effect has no deadline.
//! - A close runs no more commands, and tells whoever waits. It runs every other
//!   effect it had taken, since nobody would be told.
//!
//! A [`Ticket`] carries the slot its answer settles, and with it the rule that a
//! dropped job answers: a ticket dropped on any path before its slot was handed on
//! answers `503` from its own `Drop`, and is counted there. Its [`Permit`] travels on
//! with the answer, until a worker takes that.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use super::command::CommandLimits;
use super::{Principal, Provider};
use crate::cell::{Effect, EffectResult, Mailbox, PushRefused, ReplySlot, ReplyTag, Room};
use crate::ecs::Response;

thread_local! {
    /// Which pool and place this thread serves, so a close that arrives on one of a
    /// pool's own threads can leave that one thread out of its join.
    static SERVING: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// The slot an answer settles.
pub(super) struct Seat {
    /// The slot. Until it is completed the tenant keeps its place in its shard.
    pub(super) slot: Arc<ReplySlot>,
    /// Whether a client waits on it.
    pub(super) client: bool,
}

impl Seat {
    /// Tell the client, if one waits, that its request ends with `status`. The tenant
    /// keeps its place, since its handler has still to hear.
    pub(super) fn settle(&self, status: u16, body: &[u8]) {
        if self.client {
            self.slot.answer_early(Response::new(status, body.to_vec()));
        }
    }
}

/// What an effect came to, on its way to the `on` handler that waits for it.
pub(super) struct Answer {
    /// Who it is for.
    pub(super) tenant: Box<str>,
    /// Who asked for the effect.
    pub(super) asker: Option<Principal>,
    /// Which `on` handler receives it.
    pub(super) reply_to: ReplyTag,
    /// What it came to.
    pub(super) result: EffectResult,
    /// The slot it settles.
    pub(super) seat: Seat,
}

/// Where an answer goes back in, so the pool stays clear of the app's state type.
pub(super) trait Feedback: Send + Sync {
    /// Hand `answer` to its tenant, waiting for room if it must, and settle its seat
    /// if nothing else can. `room` goes with it.
    fn feed(&self, answer: Answer, room: Room);

    /// Tell the tenant that its effect did not run, never waiting. `room` goes with
    /// the refusal, and bounds how many there are.
    fn refuse(&self, answer: Answer, room: Room);

    /// Count an effect whose ticket was dropped, so that no handler hears of it.
    fn unfed(&self) {}
}

/// What a pool is asked to do.
pub(super) enum Work {
    /// Serve a command through [`Provider::command`].
    Command(Box<[u8]>),
    /// Serve any other effect through [`Provider::dispatch`].
    Effect(Effect),
}

/// An effect the runner hands to a pool.
pub(super) struct Request<'tenant> {
    /// Who it is for.
    pub(super) tenant: &'tenant str,
    /// Who asked for it.
    pub(super) asker: Option<Principal>,
    /// What to do.
    pub(super) work: Work,
    /// Which `on` handler receives the answer.
    pub(super) reply_to: ReplyTag,
    /// The slot its answer settles.
    pub(super) seat: Seat,
}

/// How many effects are out, in all and per tenant.
#[derive(Default)]
struct Held {
    /// Effects out in all.
    total: usize,
    /// Effects out per tenant; a tenant with none has no entry, so the table never
    /// outgrows the host's own bound.
    by_tenant: BTreeMap<Box<str>, usize>,
}

/// The two ceilings on what is out, charged before an effect is queued.
struct Permits {
    /// What is out now.
    held: Mutex<Held>,
    /// Effects one host may have out.
    waiting: usize,
    /// Effects one tenant may have out.
    per_tenant: usize,
}

impl Permits {
    /// The ceilings of `limits`, with nothing out.
    fn of(limits: &CommandLimits) -> Arc<Self> {
        Arc::new(Self {
            held: Mutex::new(Held::default()),
            waiting: limits.waiting,
            per_tenant: limits.per_tenant,
        })
    }

    /// Charge one effect to `tenant`, or `None` past either ceiling.
    fn admit(permits: &Arc<Self>, tenant: &str) -> Option<Permit> {
        let Ok(mut held) = permits.held.lock() else {
            lgwks_std::trace::warn!("app: the effect permits lock is poisoned");
            return None;
        };
        let mine = match held.by_tenant.get(tenant) {
            Some(count) => *count,
            None => 0,
        };
        let total = held.total;
        if total >= permits.waiting || mine >= permits.per_tenant {
            // Outside the lock, which a subscriber that panics would break for everyone.
            drop(held);
            lgwks_std::trace::debug!(tenant, mine, total, "app: an effect is past its ceiling");
            return None;
        }
        held.total = total.saturating_add(1);
        held.by_tenant.insert(tenant.into(), mine.saturating_add(1));
        drop(held);
        Some(Permit {
            permits: Arc::clone(permits),
            tenant: tenant.into(),
        })
    }
}

/// One effect's charge, given back when it is dropped.
struct Permit {
    /// The ceilings it was charged against.
    permits: Arc<Permits>,
    /// The tenant it was charged to.
    tenant: Box<str>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let Ok(mut held) = self.permits.held.lock() else {
            lgwks_std::trace::warn!("app: the effect permits lock is poisoned");
            return;
        };
        held.total = held.total.saturating_sub(1);
        match held.by_tenant.get(&self.tenant).copied() {
            Some(count) if count > 1 => {
                held.by_tenant
                    .insert(self.tenant.clone(), count.saturating_sub(1));
            }
            Some(_) | None => {
                held.by_tenant.remove(&self.tenant);
            }
        }
    }
}

/// What a ticket owes: its answer, and the charge that goes with it.
struct Due {
    /// Who asked for the effect.
    asker: Option<Principal>,
    /// The slot its answer settles.
    seat: Seat,
    /// Its charge against the ceilings.
    permit: Permit,
}

/// One queued effect, and the duty to answer whoever waits on it.
struct Ticket {
    /// Who it is for.
    tenant: Box<str>,
    /// What to do.
    work: Work,
    /// Which `on` handler receives the answer.
    reply_to: ReplyTag,
    /// When it was queued, against the deadline.
    queued: Instant,
    /// What it owes, taken when its answer is fed back.
    due: Option<Due>,
    /// Who is told when it is dropped with that still owed.
    feed: Arc<dyn Feedback>,
}

impl Ticket {
    /// Whether it waits for its tenant's earlier effects.
    fn takes_turns(&self) -> bool {
        matches!(self.work, Work::Effect(_))
    }

    /// `result` as the answer this owes, with the charge that goes with it.
    fn come_to(mut self, result: EffectResult) -> Option<(Answer, Room)> {
        let Due {
            asker,
            seat,
            permit,
        } = self.due.take()?;
        let answer = Answer {
            tenant: self.tenant.clone(),
            asker,
            reply_to: self.reply_to.clone(),
            result,
            seat,
        };
        Some((answer, Box::new(permit)))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let Some(Due { seat, permit, .. }) = self.due.take() else {
            return;
        };
        self.feed.unfed();
        // Before its waiter hears, so a client that has its answer finds its room
        // already free.
        drop(permit);
        if !seat.slot.is_released() {
            seat.slot.complete(Response::new(
                503,
                b"the command did not run; retry with the request's key".to_vec(),
            ));
            // Last, so that a subscriber that panics here leaves nobody waiting.
            lgwks_std::trace::debug!(tenant = &*self.tenant, "app: an effect was dropped unrun");
        }
    }
}

/// What a client hears when its command, or an effect in front of it, finds no place. It
/// speaks of the command alone, since effects returned in front of it may have run.
pub(super) const FULL: &[u8] =
    b"the host is full and the command did not run; retry with the request's key";

/// What waits for the effect of its tenant before it to end.
enum Behind {
    /// The tenant's next effect.
    Effect(Ticket),
    /// A command, and the pool it runs on.
    Command(Ticket, Arc<PoolCore>),
}

/// The effects of each tenant that has one queued or running, in order, behind that
/// one, and the commands between them. The permits bound them.
type Turns = BTreeMap<Box<str>, VecDeque<Behind>>;

/// The turn of a tenant whose effect a thread is running. Dropped unpassed, as the
/// thread ends, it passes the turn on itself, or the tenant's later effects would
/// never run.
struct Turn<'core> {
    /// The pool the effect runs on.
    core: &'core PoolCore,
    /// Whose turn it is, until it is passed on.
    tenant: Option<Box<str>>,
}

impl Turn<'_> {
    /// [`PoolCore::pass_turn`], once.
    fn pass(mut self) -> Option<Ticket> {
        self.core.pass_turn(&self.tenant.take()?)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let Some(tenant) = self.tenant.take() else {
            return;
        };
        // A closed queue hands the next effect back, and this thread can run none.
        if let Some(ticket) = self.core.pass_turn(&tenant) {
            drop(ticket);
            self.core.drop_turns(&tenant);
        }
    }
}

/// What every thread of one pool shares.
struct PoolCore {
    /// The queue, bounded by the host's ceiling.
    queue: Mailbox<Ticket>,
    /// The ceilings charged before an effect queues or waits here.
    permits: Arc<Permits>,
    /// The ceilings on this pool's commands that wait for effects of another. They are
    /// apart from `permits`, or slow effects would keep out commands that could run,
    /// and apart from the effects', or a tenant with one place there could never have a
    /// command run after an effect.
    behind: Arc<Permits>,
    /// The effects that wait for their tenant's turn, and the commands among them.
    turns: Mutex<Turns>,
    /// Who serves them.
    provider: Arc<dyn Provider>,
    /// Where answers go back in.
    feed: Arc<dyn Feedback>,
    /// How long a command may queue.
    deadline: Duration,
    /// Whether the pool is stopping, so a queued command is not started.
    closing: AtomicBool,
}

impl PoolCore {
    /// Run effects until the queue closes and drains.
    fn serve(&self) {
        loop {
            match self.queue.take_one() {
                Ok(Some(ticket)) => {
                    let mut next = Some(ticket);
                    while let Some(ticket) = next {
                        let turn = ticket.takes_turns().then(|| Turn {
                            core: self,
                            tenant: Some(ticket.tenant.clone()),
                        });
                        self.run_one(ticket);
                        next = turn.and_then(Turn::pass);
                    }
                }
                Ok(None) => return,
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "app: a pool thread stops on a broken queue");
                    return;
                }
            }
        }
    }

    /// `ticket` back, when it may be queued now; otherwise it waits behind its
    /// tenant's earlier effects.
    fn take_turn(&self, ticket: Ticket) -> Option<Ticket> {
        if !ticket.takes_turns() {
            return Some(ticket);
        }
        let Ok(mut turns) = self.turns.lock() else {
            lgwks_std::trace::warn!("app: the effect turns lock is poisoned");
            return Some(ticket);
        };
        match turns.get_mut(&ticket.tenant) {
            Some(behind) => {
                behind.push_back(Behind::Effect(ticket));
                None
            }
            None => {
                turns.insert(ticket.tenant.clone(), VecDeque::new());
                Some(ticket)
            }
        }
    }

    /// Keep `ticket`, a command of `pool` with a place among those that wait, until what its tenant has
    /// here has ended. It comes back when the tenant has nothing here.
    fn follow(&self, ticket: Ticket, pool: &Arc<Self>) -> Option<Ticket> {
        let Ok(mut turns) = self.turns.lock() else {
            // Whether an effect is out cannot be read, so the command does not run:
            // the ticket answers its waiter as it drops.
            lgwks_std::trace::warn!("app: the effect turns lock is poisoned");
            return None;
        };
        let Some(behind) = turns.get_mut(&ticket.tenant) else {
            return Some(ticket);
        };
        behind.push_back(Behind::Command(ticket, Arc::clone(pool)));
        None
    }

    /// Queue `ticket`, a command whose turn has come, on a place of this pool in
    /// exchange for the one it waited on. With no place here, or past its deadline, it
    /// does not run, and is answered at once.
    fn start(&self, mut ticket: Ticket) {
        if self.has_lapsed(&ticket) {
            self.refuse(ticket);
            return;
        }
        let place = Permits::admit(&self.permits, &ticket.tenant);
        let Some(ref mut due) = ticket.due else {
            return;
        };
        match place {
            Some(place) => {
                due.permit = place;
                self.enqueue(ticket);
            }
            None => {
                due.seat.settle(503, FULL);
                self.refuse(ticket);
            }
        }
    }

    /// Whether `ticket` is a command past its deadline, whose client has heard `504`.
    fn has_lapsed(&self, ticket: &Ticket) -> bool {
        !ticket.takes_turns() && ticket.queued.elapsed() >= self.deadline
    }

    /// Tell the handler of `ticket` that it is unavailable and did not run.
    fn refuse(&self, ticket: Ticket) {
        let tenant = ticket.tenant.clone();
        if let Some((answer, room)) = ticket.come_to(EffectResult::Unavailable) {
            self.feed.refuse(answer, room);
        }
        // Last, so that a subscriber that panics here takes no refusal with it.
        lgwks_std::trace::debug!(tenant = &*tenant, "app: a command found no place in time");
    }

    /// Queue `ticket`. Its permit was charged first and outlasts the queue, so the
    /// queue refuses it only as the host closes or its lock breaks. A refused ticket
    /// answers its waiter as it drops.
    fn enqueue(&self, ticket: Ticket) {
        if let Err(
            PushRefused::Closed(refused)
            | PushRefused::Poisoned(refused)
            | PushRefused::Full(refused),
        ) = self.queue.try_push(ticket)
        {
            lgwks_std::trace::warn!(
                tenant = &*refused.tenant,
                "app: a closed pool refused an effect"
            );
            if refused.takes_turns() {
                self.drop_turns(&refused.tenant);
            }
        }
    }

    /// Hand on what stood behind the effect of `tenant` that has just ended: each
    /// command up to its next effect, and that effect. The effect goes to the back of
    /// the queue, so that a busy tenant does not keep a thread from the others. It
    /// comes back when the queue is closed, for this thread to run.
    fn pass_turn(&self, tenant: &str) -> Option<Ticket> {
        let ticket = loop {
            match self.next_behind(tenant)? {
                Behind::Command(ticket, pool) => {
                    // A fault of the host's own must not cost the tenant its turn.
                    let started = catch_unwind(AssertUnwindSafe(|| pool.start(ticket)));
                    if let Err(payload) = started {
                        lgwks_std::trace::warn!(tenant, "app: starting a command panicked");
                        discard(payload);
                    }
                }
                Behind::Effect(ticket) => break ticket,
            }
        };
        match self.queue.try_push(ticket) {
            Ok(()) => None,
            Err(
                PushRefused::Closed(ticket)
                | PushRefused::Full(ticket)
                | PushRefused::Poisoned(ticket),
            ) => {
                lgwks_std::trace::debug!(
                    tenant,
                    "app: a closing pool runs a tenant's last effects"
                );
                Some(ticket)
            }
        }
    }

    /// Take the first of what waits behind `tenant`'s effect. With nothing left the
    /// tenant has no turn here any more.
    fn next_behind(&self, tenant: &str) -> Option<Behind> {
        match self.turns.lock() {
            Ok(mut turns) => {
                let next = turns.get_mut(tenant).and_then(VecDeque::pop_front);
                if next.is_none() {
                    turns.remove(tenant);
                }
                next
            }
            Err(_) => {
                lgwks_std::trace::warn!("app: the effect turns lock is poisoned");
                None
            }
        }
    }

    /// Drop all that waits behind an effect of `tenant` that no thread will run.
    fn drop_turns(&self, tenant: &str) {
        let behind = match self.turns.lock() {
            Ok(mut turns) => turns.remove(tenant),
            Err(_) => {
                lgwks_std::trace::warn!("app: the effect turns lock is poisoned");
                None
            }
        };
        // Each ticket answers its waiter, outside the lock.
        drop(behind);
    }

    /// Run one effect, unless it is a command and the pool is stopping or it queued
    /// too long, and feed its answer back.
    fn run_one(&self, ticket: Ticket) {
        if !ticket.takes_turns() && self.closing.load(Ordering::Acquire) {
            return;
        }
        if self.has_lapsed(&ticket) {
            self.refuse(ticket);
            return;
        }
        let result = self.serve_work(&ticket);
        if let Some((answer, room)) = ticket.come_to(result) {
            self.feed.feed(answer, room);
        }
    }

    /// What the provider answers. It is called once: a service that panics may have
    /// acted, so its effect is unavailable and never tried again.
    fn serve_work(&self, ticket: &Ticket) -> EffectResult {
        let served = catch_unwind(AssertUnwindSafe(|| match ticket.work {
            Work::Command(ref body) => {
                let asker = ticket.due.as_ref().and_then(|due| due.asker.as_ref());
                self.provider.command(&ticket.tenant, asker, body)
            }
            Work::Effect(ref effect) => self.provider.dispatch(&ticket.tenant, effect),
        }));
        match served {
            Ok(Some(bytes)) => EffectResult::Value(bytes.into_boxed_slice()),
            Ok(None) => EffectResult::Unavailable,
            Err(payload) => {
                lgwks_std::trace::warn!(tenant = &*ticket.tenant, "app: a provider panicked");
                discard(payload);
                EffectResult::Unavailable
            }
        }
    }
}

/// Drop a panic's `payload`. The drop is the service's own code, so it may panic with
/// another; one that never stops holds its thread, as a service that never returns.
fn discard(mut payload: Box<dyn std::any::Any + Send>) {
    while let Err(next) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        payload = next;
    }
}

/// A pool of one host: its threads, its queue and its ceilings.
///
/// Its threads are joined when the host closes, so none outlives it. A service that
/// never returns holds that join; ADR 0025 says so.
pub(super) struct Pool {
    /// What the threads share.
    core: Arc<PoolCore>,
    /// The threads, taken and joined on close.
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Pool {
    /// Start `limits`' threads, called after `name`, serving `provider`.
    ///
    /// # Errors
    ///
    /// The cause when a thread cannot start; those already started are joined first.
    pub(super) fn start(
        name: &str,
        limits: &CommandLimits,
        provider: Arc<dyn Provider>,
        feed: Arc<dyn Feedback>,
    ) -> Result<Self, std::io::Error> {
        let pool = Self {
            core: Arc::new(PoolCore {
                queue: Mailbox::new(limits.waiting),
                permits: Permits::of(limits),
                behind: Permits::of(limits),
                turns: Mutex::new(Turns::new()),
                provider,
                feed,
                deadline: limits.deadline(),
                closing: AtomicBool::new(false),
            }),
            threads: Mutex::new(Vec::with_capacity(limits.threads)),
        };
        let mut started = Vec::with_capacity(limits.threads);
        for thread in 0..limits.threads {
            let core = Arc::clone(&pool.core);
            let spawned = Builder::new()
                .name(format!("lgwks-{name}-{thread:03}"))
                .spawn(move || {
                    SERVING.set(Some((Arc::as_ptr(&core).addr(), thread)));
                    core.serve();
                });
            match spawned {
                Ok(handle) => started.push(handle),
                Err(cause) => {
                    lgwks_std::trace::warn!(%cause, thread, "app: a pool thread could not start");
                    pool.keep(started);
                    pool.close();
                    return Err(cause);
                }
            }
        }
        pool.keep(started);
        Ok(pool)
    }

    /// Hold `handles` for the close that joins them.
    fn keep(&self, handles: Vec<JoinHandle<()>>) {
        match self.threads.lock() {
            Ok(mut held) => held.extend(handles),
            Err(_) => lgwks_std::trace::warn!("app: the pool thread table is poisoned"),
        }
    }

    /// Queue `request` without waiting; it comes back when a ceiling refuses it.
    ///
    /// # Errors
    ///
    /// The request itself, past the host's or the tenant's ceiling.
    pub(super) fn hand<'tenant>(&self, request: Request<'tenant>) -> Result<(), Request<'tenant>> {
        let ticket = self.ticket(request, &self.core.permits)?;
        if let Some(ticket) = self.core.take_turn(ticket) {
            self.core.enqueue(ticket);
        }
        Ok(())
    }

    /// [`Pool::hand`] for a command that must not start before the effects its tenant
    /// has on `effects` have ended. Until then it is charged to the commands that wait,
    /// and it takes a place here as its turn comes, or is answered then if there is
    /// none. Its deadline counts from now, as its client's does.
    ///
    /// # Errors
    ///
    /// The request itself, past the host's or the tenant's ceiling on waiting commands.
    pub(super) fn hand_after<'tenant>(
        &self,
        request: Request<'tenant>,
        effects: &Self,
    ) -> Result<(), Request<'tenant>> {
        let ticket = self.ticket(request, &self.core.behind)?;
        if let Some(ticket) = effects.core.follow(ticket, &self.core) {
            self.core.start(ticket);
        }
        Ok(())
    }

    /// `request` with a place of `places` taken, or the request back past a ceiling.
    fn ticket<'tenant>(
        &self,
        request: Request<'tenant>,
        places: &Arc<Permits>,
    ) -> Result<Ticket, Request<'tenant>> {
        let Some(permit) = Permits::admit(places, request.tenant) else {
            lgwks_std::trace::debug!(tenant = %request.tenant, "app: a pool ceiling refused this request");
            return Err(request);
        };
        Ok(Ticket {
            tenant: request.tenant.into(),
            work: request.work,
            reply_to: request.reply_to,
            queued: Instant::now(),
            due: Some(Due {
                asker: request.asker,
                seat: request.seat,
                permit,
            }),
            feed: Arc::clone(&self.core.feed),
        })
    }

    /// Whether a close has begun, for a sim that must act after it did.
    #[cfg(test)]
    pub(super) fn is_closing(&self) -> bool {
        self.core.closing.load(Ordering::Acquire)
    }

    /// Start no more commands, answer those queued, run the other effects queued and
    /// join the threads. Idempotent. A command that still waits for an effect of
    /// another pool is answered when that effect ends, so whoever closes both pools
    /// leaves nobody waiting.
    ///
    /// A thread holding the last handle on the host can arrive here itself, so it
    /// joins everyone but itself; it exits as soon as this returns.
    pub(super) fn close(&self) {
        self.core.closing.store(true, Ordering::Release);
        self.core.queue.close();
        let handles = match self.threads.lock() {
            Ok(mut held) => core::mem::take(&mut *held),
            Err(_) => {
                lgwks_std::trace::warn!("app: the pool thread table is poisoned");
                Vec::new()
            }
        };
        let pool = Arc::as_ptr(&self.core).addr();
        for (place, handle) in handles.into_iter().enumerate() {
            if SERVING.get() != Some((pool, place)) && handle.join().is_err() {
                lgwks_std::trace::warn!("app: a pool thread panicked on the way out");
            }
        }
    }
}

impl Drop for Pool {
    /// Closes a pool whose host never started, so its threads do not wait for ever.
    fn drop(&mut self) {
        self.close();
    }
}
