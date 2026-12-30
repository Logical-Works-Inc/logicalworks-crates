//! One worker's desk: its mailbox, its tenants and the message it is serving.
//!
//! A [`Desk`] outlives the thread that serves it. A panic in a tenant's code ends
//! the thread; the [`supervisor`](super::supervisor) hands the desk to a new one,
//! which reads from the desk how far the message had come and finishes it
//! ([`Desk::recover`]). So the desk names each step before the tenant's code runs
//! in it, and none of that code runs while the shard's own tables are changing.
//!
//! Every death uses up one step of one message: the message itself, one of its
//! effects, one logged message that no longer replays, or the housekeeping after
//! it. No step is tried twice, so a tenant that panics on everything still costs
//! one worker per message, up to [`MAX_CRASHES`](super::MAX_CRASHES).

use std::cell::Cell as LocalCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::host::HostCore;
use super::mailbox::Mailbox;
use super::reply::ReplySlot;
use super::shard::{Admission, Shard, TenantCell, World};
use super::{
    CHECKPOINT_BYTES, CHECKPOINT_EVERY, Cell, CellRefused, Delivery, MAX_EFFECTS_PER_APPLY,
    MAX_STEPS_PER_MESSAGE, OWED_GATE, Outbox, Room, Steps,
};
use crate::ecs::Response;

thread_local! {
    /// Whether this thread serves a desk.
    static SERVING: LocalCell<bool> = const { LocalCell::new(false) };
}

/// Whether the caller is on a worker thread, which must not join the supervisor.
pub(super) fn on_worker() -> bool {
    SERVING.get()
}

/// One submission: a message and where its answer goes.
///
/// The message is `Some` until it is applied. A job dropped before its slot is
/// settled answers `503` on the way out, unless the runner took the slot, and
/// with it that same duty.
pub(super) struct Job<M> {
    /// The message, taken when it is applied.
    message: Option<M>,
    /// Where the answer goes.
    reply: Arc<ReplySlot>,
    /// Whether the runner holds the slot now.
    held: bool,
    /// What the job is charged to, given back when a worker takes it.
    room: Option<Room>,
    /// Whether it counts against its tenant's [`MAX_OWED`](super::MAX_OWED).
    owed: bool,
}

impl<M> Job<M> {
    /// `message`, answered through `reply`.
    pub(super) fn new(message: M, reply: Arc<ReplySlot>) -> Self {
        Self {
            message: Some(message),
            reply,
            held: false,
            room: None,
            owed: false,
        }
    }

    /// This job, holding `room` until a worker takes it. One that holds none is a
    /// refusal its own worker made, which its tenant's count bounds instead.
    pub(super) fn charged(mut self, room: Option<Room>) -> Self {
        self.owed = room.is_none();
        self.room = room;
        self
    }

    /// What a job that was not queued is charged to, leaving its slot unanswered.
    pub(super) fn into_room(mut self) -> Option<Room> {
        self.held = true;
        self.room.take()
    }

    /// Answer the submitter without the message having been applied.
    pub(super) fn answer(&self, status: u16, body: &[u8]) {
        self.reply.complete(Response::new(status, body.to_vec()));
    }
}

impl<M> Drop for Job<M> {
    fn drop(&mut self) {
        if !self.held && !self.reply.is_released() {
            lgwks_std::trace::debug!("cell: a job was dropped unanswered");
            self.answer(503, b"the cell host dropped the request");
        }
    }
}

/// How far the message in service has come.
enum Step {
    /// Its tenant is being admitted, or cloned out of its checkpoint.
    Opening,
    /// Its tenant is being rebuilt, and this place in the tail is replaying.
    Replaying(usize),
    /// It is being applied. A panic here commits nothing.
    Applying,
    /// It is in the tenant's log, and its effects are going out.
    Delivering(Outbox),
    /// It is answered, and its tenant is being checkpointed.
    Checkpointing,
    /// It is answered, and its tenant is being compared with an empty one.
    Comparing,
}

/// The message in service.
struct Service<M> {
    /// The message and its submitter.
    job: Job<M>,
    /// Who it is for.
    tenant: Box<str>,
    /// How far it has come.
    step: Step,
}

/// One worker's mailbox, tenants and unfinished work.
pub(super) struct Desk<C: Cell> {
    /// The cell, runner and counters.
    pub(super) core: Arc<HostCore<C>>,
    /// The mailbox this desk drains.
    mailbox: Arc<Mailbox<Job<C::Message>>>,
    /// The tenants, owned outright.
    shard: Shard<C::State, C::Message>,
    /// Jobs taken from the mailbox and not yet served.
    batch: VecDeque<Job<C::Message>>,
    /// The message being served.
    now: Option<Service<C::Message>>,
    /// The tenant the last admission dropped. It waits here, not on the stack, so
    /// that another tenant's panic never unwinds through its drop.
    evicted: Option<TenantCell<C::State, C::Message>>,
}

impl<C: Cell> Desk<C> {
    /// A desk with no tenant yet.
    pub(super) fn new(
        core: Arc<HostCore<C>>,
        mailbox: Arc<Mailbox<Job<C::Message>>>,
        shard: Shard<C::State, C::Message>,
    ) -> Self {
        Self {
            core,
            mailbox,
            shard,
            batch: VecDeque::new(),
            now: None,
            evicted: None,
        }
    }

    /// Finish what a dead worker left, then serve the mailbox, a batch at a
    /// time, until it is closed and drained.
    pub(super) fn serve(&mut self) {
        SERVING.set(true);
        self.recover();
        self.discard();
        loop {
            while let Some(job) = self.batch.pop_front() {
                self.serve_one(job);
                self.discard();
                self.mailbox.make_room(self.batch.len());
                self.serve_owed();
            }
            match self.mailbox.take_batch(&mut self.batch) {
                // Before the batch, which was sent later.
                Ok(true) => self.serve_owed(),
                Ok(false) => return,
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "cell: a worker stops on a broken mailbox");
                    return;
                }
            }
        }
    }

    /// Tell tenants of the effects this worker refused them: at most as many as one
    /// message can add, so the lane does not grow behind the queue, and a tenant that
    /// asks again at every refusal does not keep the queue waiting.
    fn serve_owed(&mut self) {
        for _ in 0..MAX_EFFECTS_PER_APPLY {
            let Some(job) = self.mailbox.take_owed() else {
                return;
            };
            self.serve_one(job);
            self.discard();
        }
    }

    /// Give up the desk when no thread can serve it: close its mailbox, and answer
    /// everything on it `503` by dropping it.
    pub(super) fn abandon(mut self) {
        lgwks_std::trace::warn!("cell: a desk nobody can serve is given up; its jobs answer 503");
        self.mailbox.close();
        self.batch.clear();
        while matches!(self.mailbox.take_batch(&mut self.batch), Ok(true)) {
            self.batch.clear();
            while self.mailbox.take_owed().is_some() {}
        }
    }

    /// Drop the evicted tenant, with nothing in service: that runs its own code.
    fn discard(&mut self) {
        let evicted = self.evicted.take();
        drop(evicted);
    }

    /// Finish the message a dead worker was serving, from the step it died in.
    fn recover(&mut self) {
        let Some(service) = self.now.take() else {
            return;
        };
        self.shard.crashed(&service.tenant, self.core.clock.now());
        match service.step {
            Step::Opening | Step::Applying => {
                lgwks_std::trace::warn!(
                    tenant = &*service.tenant,
                    "cell: a message ended its worker; it was not applied"
                );
                self.core.settled.fetch_add(1, Ordering::Relaxed);
                service.job.answer(
                    500,
                    b"the tenant cell panicked; the message was not applied",
                );
            }
            Step::Replaying(at) => {
                if let Some(cell) = self.shard.table.get_mut(&service.tenant) {
                    forget::<C>(cell, at);
                }
                // The message itself has not been tried yet.
                self.batch.push_front(service.job);
            }
            Step::Delivering(_) => {
                self.now = Some(service);
                self.deliver();
            }
            Step::Checkpointing => self.file_as_holding(&service.tenant, false),
            Step::Comparing => self.file_as_holding(&service.tenant, true),
        }
    }

    /// File `tenant` as one that holds something, when that could not be read;
    /// with `keep`, for good, and otherwise put its next checkpoint off.
    fn file_as_holding(&mut self, tenant: &str, keep: bool) {
        lgwks_std::trace::warn!(tenant, "cell: a tenant's clone or comparison panicked");
        if let Some(cell) = self.shard.table.get_mut(tenant) {
            // A clone and a comparison only read the state, and a new checkpoint is
            // whole before the old one drops, so there is nothing to rebuild.
            cell.world.clear_poison();
            if keep {
                cell.keep = true;
            } else {
                // Tried again at twice the tail, so a clone that always panics
                // ends one worker for each doubling and not one for each message.
                let logged = world_of(cell).tail.len();
                cell.retry_at = logged.saturating_mul(2);
            }
            self.shard.filing.file(cell, false);
        }
    }

    /// Admit the job's tenant, apply its message, log it, deliver its effects,
    /// answer it and file the tenant.
    fn serve_one(&mut self, mut job: Job<C::Message>) {
        let Some(tenant) = job.message.as_ref().map(C::tenant).map(Box::from) else {
            return;
        };
        // Before the message runs, so whoever its answer frees finds the room free.
        let room = job.room.take();
        drop(room);
        if core::mem::take(&mut job.owed)
            && let Some(cell) = self.shard.table.get_mut(&tenant)
        {
            cell.owed = cell.owed.saturating_sub(1);
        }
        let service = self.now.insert(Service {
            job,
            tenant,
            step: Step::Opening,
        });
        // Before admission, so a quarantined tenant takes nobody's place.
        if self
            .shard
            .is_quarantined(&service.tenant, || self.core.clock.now())
        {
            lgwks_std::trace::debug!(
                tenant = &*service.tenant,
                "cell: a quarantined tenant is refused"
            );
            self.core.refused.fetch_add(1, Ordering::Relaxed);
            service
                .job
                .answer(503, b"the tenant panicked too often; retry in a minute");
            if let Some(answer) = service.job.message.take_if(|message| C::is_answer(message)) {
                self.shard.keep_answer(&service.tenant, answer);
            }
            self.now = None;
            return;
        }
        let kept = self.shard.take_answers(&service.tenant);
        if !kept.is_empty() {
            // They came first, so they are folded first. Whoever waited on them
            // was answered when they were kept.
            if let Some(service) = self.now.take() {
                self.batch.push_front(service.job);
            }
            for answer in kept.into_iter().rev() {
                self.batch
                    .push_front(Job::new(answer, Arc::new(ReplySlot::new())));
            }
            return;
        }
        if self.shard.owed(&service.tenant) >= OWED_GATE
            && !service.job.message.as_ref().is_some_and(C::is_answer)
        {
            lgwks_std::trace::debug!(
                tenant = &*service.tenant,
                "cell: a tenant with too many refusals to hear is refused a request"
            );
            self.core.refused.fetch_add(1, Ordering::Relaxed);
            service.job.answer(
                503,
                b"the tenant has too many refused effects to hear of first; retry",
            );
            self.now = None;
            return;
        }
        let (admitted, evicted) = self.shard.admit(&service.tenant);
        self.evicted = evicted;
        let swept = self.shard.take_swept();
        if swept > 0 {
            self.core.swept.fetch_add(swept, Ordering::Relaxed);
        }
        match admitted {
            Admission::Room => {
                self.core.tenants.fetch_add(1, Ordering::AcqRel);
            }
            Admission::Replaced => {
                self.core.evicted.fetch_add(1, Ordering::Relaxed);
            }
            Admission::Present | Admission::Refused => {}
        }
        if self.transact() {
            self.deliver();
        }
        self.now = None;
    }

    /// Apply the message in service and log it; `false` when it was refused and
    /// answered.
    fn transact(&mut self) -> bool {
        let Some(service) = self.now.as_mut() else {
            return false;
        };
        let core = &*self.core;
        let refuse = |job: &Job<C::Message>, body: &[u8]| {
            core.refused.fetch_add(1, Ordering::Relaxed);
            job.answer(503, body);
            false
        };
        let Some(cell) = self.shard.table.get_mut(&service.tenant) else {
            if service.job.message.as_ref().is_some_and(C::is_answer) {
                lgwks_std::trace::warn!(
                    tenant = &*service.tenant,
                    "cell: an answer found no place for its tenant and is lost"
                );
            }
            return refuse(&service.job, b"tenant ceiling reached");
        };
        let mut world = match cell.world.lock() {
            Ok(world) => world,
            Err(poisoned) => {
                let mut world = poisoned.into_inner();
                rebuild(core, &mut world, &mut service.step);
                cell.world.clear_poison();
                world
            }
        };
        let Some(message) = service.job.message.take() else {
            return false;
        };
        service.step = Step::Applying;
        let bytes = C::weight(&message);
        let logged = message.clone();
        let mut budget = Steps::new(MAX_STEPS_PER_MESSAGE);
        let effects = match core.cell.apply(&mut world.state, message, &mut budget) {
            Ok(effects) => effects,
            Err(CellRefused::BudgetSpent) => {
                return refuse(&service.job, b"the cell spent its step budget");
            }
        };
        let asker = C::asker(&logged).cloned();
        let owed = cell.owed;
        world.tail_bytes = world.tail_bytes.saturating_add(bytes);
        world.tail.push(logged);
        drop(world);
        core.settled.fetch_add(1, Ordering::Relaxed);
        service.step = Step::Delivering(Outbox::new(
            service.tenant.clone(),
            asker,
            Arc::clone(&service.job.reply),
            effects,
            owed,
        ));
        true
    }

    /// Deliver what is left of the message's effects, answer it, then checkpoint
    /// and file its tenant.
    fn deliver(&mut self) {
        let Some(service) = self.now.as_mut() else {
            return;
        };
        let Step::Delivering(ref mut outbox) = service.step else {
            return;
        };
        let delivery = self.core.runner.run(outbox);
        let (owed, out) = outbox.settle_up();
        service.step = Step::Checkpointing;
        let Some(cell) = self.shard.table.get_mut(&service.tenant) else {
            return;
        };
        cell.owed = owed;
        self.shard.filing.hold_all(cell, out);
        // The answer settles its reply before the tenant is filed, so a tenant
        // whose last command was just answered is filed as one with none out.
        let reply = &service.job.reply;
        match delivery {
            Delivery::Answer(response) => reply.complete_applied(response),
            Delivery::Held => {
                service.job.held = true;
                self.shard.filing.hold(cell, Arc::clone(reply));
            }
            Delivery::Silent => {
                lgwks_std::trace::debug!("cell: the cell returned no reply effect");
                reply.complete_applied(Response::new(500, b"the cell returned no answer".to_vec()));
            }
        }
        let empty = match cell.world.lock() {
            Ok(mut world) => {
                if is_due(&world, cell.retry_at) {
                    checkpoint(&mut world);
                    cell.retry_at = 0;
                }
                service.step = Step::Comparing;
                !cell.keep && holds_nothing(&world)
            }
            Err(_) => {
                lgwks_std::trace::warn!("cell: a tenant's world broke after its commit");
                false
            }
        };
        self.shard.filing.file(cell, empty);
        self.now = None;
    }
}

/// Whether `world` holds nothing a fresh tenant would not: its live state and
/// its checkpoint are the default, so the tail folds to the default too and
/// dropping it loses no answer.
fn holds_nothing<S: Default + PartialEq, M>(world: &World<S, M>) -> bool {
    let nothing = S::default();
    world.state == nothing && world.checkpoint == nothing
}

/// Whether the tail is long or heavy enough to checkpoint, and at least
/// `retry_at` long.
fn is_due<S, M>(world: &World<S, M>, retry_at: usize) -> bool {
    let full = world.tail.len() >= CHECKPOINT_EVERY || world.tail_bytes >= CHECKPOINT_BYTES;
    full && world.tail.len() >= retry_at
}

/// Make the live state the new checkpoint and clear the tail. A clone that
/// panics leaves the old checkpoint and tail in place, which still fold to the
/// live state.
fn checkpoint<S: Clone, M>(world: &mut World<S, M>) {
    let checkpoint = world.state.clone();
    world.tail.clear();
    world.tail_bytes = 0;
    world.checkpoint = checkpoint;
}

/// The world of `cell`, whether or not a panic left its lock poisoned.
fn world_of<S, M>(cell: &mut TenantCell<S, M>) -> &mut World<S, M> {
    match cell.world.get_mut() {
        Ok(world) => world,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Drop the logged message at `at`, which panicked in replay: its handler is not
/// a pure function of its state and message, so it cannot be folded again.
fn forget<C: Cell>(cell: &mut TenantCell<C::State, C::Message>, at: usize) {
    let world = world_of(cell);
    if at >= world.tail.len() {
        return;
    }
    lgwks_std::trace::warn!(
        at,
        "cell: a logged message panicked in replay; it is dropped"
    );
    let after = world.tail.split_off(at.saturating_add(1));
    if let Some(removed) = world.tail.pop() {
        world.tail_bytes = world.tail_bytes.saturating_sub(C::weight(&removed));
    }
    world.tail.extend(after);
}

/// Rebuild the live state as the checkpoint folded with the tail, naming in
/// `step` each logged message as it replays.
///
/// Replayed effects are discarded: the live run already delivered them. A
/// checkpoint whose clone panics ends the worker and leaves the world poisoned
/// with its log whole, so the tenant is refused rather than restarted empty.
fn rebuild<C: Cell>(core: &HostCore<C>, world: &mut World<C::State, C::Message>, step: &mut Step) {
    let mut state = world.checkpoint.clone();
    for (at, message) in world.tail.iter().enumerate() {
        *step = Step::Replaying(at);
        let mut budget = Steps::new(MAX_STEPS_PER_MESSAGE);
        if let Err(refused) = core.cell.apply(&mut state, message.clone(), &mut budget) {
            lgwks_std::trace::warn!(%refused, at, "cell: a logged message was refused in replay");
        }
    }
    *step = Step::Opening;
    world.state = state;
}
