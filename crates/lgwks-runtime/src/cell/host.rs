//! The per-tenant execution host: one thread per core, one mailbox per worker.
//!
//! A [`CellHost`] starts one supervisor thread, which starts `workers` worker
//! threads, replaces each that dies and joins them all
//! ([`supervisor`](super::supervisor), ADR 0053 decision 5). `close` or the drop
//! joins the supervisor. Each worker owns its tenants (their states, checkpoints
//! and tails) and its mailbox's receiving end, and hands both on when it dies. A
//! tenant is routed by FNV-1a, masked to the worker count, which is a power of
//! two.
//!
//! Liveness rests on three rules. Shutdown closes every mailbox, the workers
//! answer every queued job and exit, and only then are the threads joined. A
//! drop on a runtime thread, or on a worker that held the last handle, closes
//! the mailboxes and hands the join to one `cell-join` thread, so neither waits
//! on itself. And a [`Job`] that is dropped unanswered on any path answers its
//! submitter `503` from its own `Drop`, so no edge future waits on a reply that
//! will never come.
//!
//! The runner's own threads answer through [`CellHost::answer`], which may wait for
//! room, and [`CellHost::owe`], which never does. A worker never waits for one of
//! them. The mailboxes close first, which wakes a thread that waits, then the
//! workers are joined, then the runner is closed, so no two wait on each other.
//!
//! A host holds at most [`MAX_TENANTS`] tenants, split among its workers: each
//! worker's shard owns `MAX_TENANTS / workers` slots (the remainder to the low
//! shards) and the tenant's hash fixes its shard. A newcomer to a full shard
//! replaces that shard's oldest tenant that holds nothing (live state and
//! checkpoint equal the default) and has no command out, and is refused only
//! when the shard has none. A tenant with state is never dropped
//! (`a_full_host_never_evicts_a_tenant_with_state`): a `Cell`'s state has no
//! codec, so there is nowhere to put it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use super::mailbox::{Mailbox, PushRefused};
use super::reply::ReplySlot;
use super::shard::Shard;
use super::supervisor;
use super::worker::{Desk, Job, on_worker};
use super::{
    Cell, CellError, EffectCounts, EffectRunner, MAX_MESSAGE_BYTES, MAX_WORKERS, RETRY_AFTER_MS,
    Room, SubmitRefused,
};
use crate::clock::Clock;
use crate::ecs::{MAX_TENANTS, Response};
use crate::journal::frame::SaturatingFrom;

#[cfg(test)]
mod sim_host;
#[cfg(test)]
mod sim_shard;
#[cfg(test)]
pub(super) mod sim_supervisor;

/// FNV-1a offset basis over bytes.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a prime.
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// The workers a request for `workers` starts: at least one, at most
/// [`MAX_WORKERS`], a power of two so the route is a mask.
pub(crate) fn worker_count(workers: usize) -> usize {
    workers.clamp(1, MAX_WORKERS).next_power_of_two()
}

/// FNV-1a over the tenant's bytes: the route hash.
fn route_hash(tenant: &str) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in tenant.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
    }
    hash
}

/// The shard `tenant` lives in on a host of `workers` workers: the simulations'
/// model of the route.
#[cfg(test)]
pub(crate) fn shard_of(tenant: &str, workers: usize) -> usize {
    let mask = u64::saturating_from(worker_count(workers).saturating_sub(1));
    usize::saturating_from(route_hash(tenant) & mask)
}

/// The tenants shard number `shard` of `workers` owns out of `ceiling`: an even
/// split, the remainder to the low shards, so the shards sum to `ceiling`.
pub(crate) fn shard_capacity(ceiling: usize, workers: usize, shard: usize) -> usize {
    let count = worker_count(workers);
    ceiling
        .div_euclid(count)
        .saturating_add(usize::from(shard < ceiling.rem_euclid(count)))
}

/// What a slot held open across a deferral hears when its message is refused. An
/// edge answering a fresh request answers from the refusal and never reads this.
const REFUSED_BODY: &[u8] = b"the host could not take the answer; retry with the request's key";

/// The counters one host reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HostCounts {
    /// Messages the cell answered, including those a panic answered `500`.
    pub(crate) settled: u64,
    /// Submissions refused before the cell: closed, full, past the tenant
    /// ceiling, or for a tenant past its crash bound.
    pub(crate) refused: u64,
    /// Tenants dropped at the ceiling because they held nothing: default state
    /// and default checkpoint. A tenant with state is never counted here.
    pub(crate) evicted: u64,
    /// Looks at the tenants parked behind a command out, after a reply settled
    /// without its answer reaching the shard.
    pub(crate) swept: u64,
    /// Tenants the host holds state for.
    pub(crate) tenants: usize,
    /// Workers a panic ended and the supervisor replaced.
    pub(crate) panicked: u64,
    /// What became of the effects the messages asked for.
    pub(crate) effects: EffectCounts,
}

/// Why an effect's answer was not queued. Unless the host is closed its slot is
/// untouched, and what it was charged to comes back for the refusal owed instead.
pub(crate) enum AnswerRefused {
    /// It is past [`MAX_MESSAGE_BYTES`].
    TooLarge(Option<Room>),
    /// The mailbox stayed full.
    Full(Option<Room>),
    /// The host is closed, and the slot is settled.
    Closed,
}

/// The erased host behind [`RequestFeed`](crate::ecs::RequestFeed): the feed
/// stays non-generic over its handler while the host stays generic over its
/// cell.
pub(crate) trait DynHost<M>: Send + Sync {
    /// Queue `message` for `tenant` without waiting.
    ///
    /// # Errors
    ///
    /// [`SubmitRefused`] when the message, the mailbox or the host refuses.
    fn try_submit(
        &self,
        tenant: &str,
        message: M,
        reply: Arc<ReplySlot>,
    ) -> Result<(), SubmitRefused>;

    /// Queue `message` for `tenant`, waiting for room. Simulation-gated: the
    /// only caller is the blocking answer; the shipped path never waits.
    ///
    /// # Errors
    ///
    /// [`CellError::Closed`] when the host shut down, [`CellError::Poisoned`]
    /// on a poisoned mailbox lock.
    #[cfg(test)]
    fn submit_wait(&self, tenant: &str, message: M, reply: Arc<ReplySlot>)
    -> Result<(), CellError>;

    /// The counts the host has recorded.
    fn counts(&self) -> HostCounts;

    /// Refuse later submissions, answer every queued job and join every
    /// worker. Idempotent.
    fn close(&self);
}

/// What every worker of one host shares: the cell, the runner and the
/// counters. No mailbox or join handle is here, so a worker never keeps its
/// host alive.
pub(super) struct HostCore<C> {
    /// The cell every worker applies.
    pub(super) cell: C,
    /// The runner every worker delivers through.
    pub(super) runner: Arc<dyn EffectRunner>,
    /// The clock crash windows are counted on.
    pub(super) clock: Clock,
    /// Whether the host is closed.
    pub(super) closed: AtomicBool,
    /// Messages the cell answered, including those a panic answered `500`.
    pub(super) settled: AtomicU64,
    /// Submissions refused before the cell.
    pub(super) refused: AtomicU64,
    /// Empty tenants dropped to make room in a full shard.
    pub(super) evicted: AtomicU64,
    /// Looks at parked tenants.
    pub(super) swept: AtomicU64,
    /// Workers a panic ended.
    pub(super) panicked: AtomicU64,
    /// Tenants held across every shard: a gauge each worker moves for its own
    /// admissions and evictions. No decision reads it.
    pub(super) tenants: AtomicU64,
}

/// The supervisor's join handle, until a shutdown takes it.
type Supervisor = Arc<Mutex<Option<JoinHandle<()>>>>;

/// The per-tenant execution host for one [`Cell`].
///
/// The host owns the mailboxes and the supervisor's join handle; the workers own
/// their tenants. Dropping the host closes the mailboxes and joins the
/// supervisor, which leaves after its last worker: on the dropping thread, or,
/// when that is a runtime thread or a worker, on one detached `cell-join` thread.
pub(crate) struct CellHost<C: Cell> {
    /// The cell, runner and counters the workers serve under.
    core: Arc<HostCore<C>>,
    /// One bounded mailbox per worker.
    boxes: Vec<Arc<Mailbox<Job<C::Message>>>>,
    /// Workers minus one: the route mask.
    mask: u64,
    /// The supervisor thread, taken and joined on shutdown. Shared so a
    /// `cell-join` thread can take it.
    supervisor: Supervisor,
}

impl<C: Cell> CellHost<C> {
    /// Start `workers` threads serving `cell`, each behind a mailbox of
    /// `mailbox_bound` jobs. `workers` is capped at [`MAX_WORKERS`] and rounded
    /// up to a power of two.
    ///
    /// # Errors
    ///
    /// [`CellError::Spawn`] when a thread cannot be started; the ones already
    /// started are shut down and joined first.
    pub(crate) fn start(
        cell: C,
        runner: Arc<dyn EffectRunner>,
        workers: usize,
        mailbox_bound: usize,
    ) -> Result<Self, CellError> {
        Self::start_under(
            cell,
            runner,
            workers,
            mailbox_bound,
            MAX_TENANTS,
            Clock::wall(),
        )
    }

    /// [`CellHost::start`] with `ceiling` tenants shared among the shards, and
    /// crash windows counted on `clock`.
    pub(crate) fn start_under(
        cell: C,
        runner: Arc<dyn EffectRunner>,
        workers: usize,
        mailbox_bound: usize,
        ceiling: usize,
        clock: Clock,
    ) -> Result<Self, CellError> {
        let count = worker_count(workers);
        let host = Self::with_boxes(cell, runner, count, mailbox_bound, clock, false);
        let desks = host
            .boxes
            .iter()
            .enumerate()
            .map(|(worker, mailbox)| {
                Desk::new(
                    Arc::clone(&host.core),
                    Arc::clone(mailbox),
                    Shard::new(shard_capacity(ceiling, count, worker)),
                )
            })
            .collect();
        match supervisor::start(desks) {
            Ok((handle, started)) => {
                *held(&host.supervisor)? = Some(handle);
                if let Err(error) = started {
                    lgwks_std::trace::warn!(%error, "cell: a worker thread could not start");
                    host.shutdown();
                    return Err(CellError::Spawn(error));
                }
                Ok(host)
            }
            Err(error) => {
                lgwks_std::trace::warn!(%error, "cell: the supervisor thread could not start");
                Err(CellError::Spawn(error))
            }
        }
    }

    /// A host that refuses every submission: the degradation when no worker
    /// could start, warned at the call site.
    #[must_use]
    pub(crate) fn closed(cell: C, runner: Arc<dyn EffectRunner>) -> Self {
        Self::with_boxes(cell, runner, 0, 1, Clock::wall(), true)
    }

    /// A host with `count` empty mailboxes and no worker yet.
    fn with_boxes(
        cell: C,
        runner: Arc<dyn EffectRunner>,
        count: usize,
        mailbox_bound: usize,
        clock: Clock,
        closed: bool,
    ) -> Self {
        Self {
            core: Arc::new(HostCore {
                cell,
                runner,
                clock,
                closed: AtomicBool::new(closed),
                settled: AtomicU64::new(0),
                refused: AtomicU64::new(0),
                evicted: AtomicU64::new(0),
                swept: AtomicU64::new(0),
                panicked: AtomicU64::new(0),
                tenants: AtomicU64::new(0),
            }),
            boxes: (0..count)
                .map(|_| Arc::new(Mailbox::new(mailbox_bound)))
                .collect(),
            mask: u64::saturating_from(count.saturating_sub(1)),
            supervisor: Arc::new(Mutex::new(None)),
        }
    }

    /// The mailbox `tenant` routes to: FNV-1a over its bytes, masked.
    fn mailbox_of(&self, tenant: &str) -> Option<&Arc<Mailbox<Job<C::Message>>>> {
        self.boxes
            .get(usize::saturating_from(route_hash(tenant) & self.mask))
    }

    /// Refuse the submission, logged and counted.
    fn refuse<T>(&self, tenant: &str, refusal: SubmitRefused) -> Result<T, SubmitRefused> {
        lgwks_std::trace::debug!(tenant, %refusal, "cell: a submission was refused");
        self.core.refused.fetch_add(1, Ordering::Relaxed);
        Err(refusal)
    }

    /// The mailbox of an open host that `tenant` routes to, or the refusal.
    fn route(&self, tenant: &str) -> Result<&Arc<Mailbox<Job<C::Message>>>, SubmitRefused> {
        if self.core.closed.load(Ordering::Acquire) {
            return self.refuse(tenant, SubmitRefused::Closed);
        }
        match self.mailbox_of(tenant) {
            Some(mailbox) => Ok(mailbox),
            None => self.refuse(tenant, SubmitRefused::Closed),
        }
    }

    /// Queue `message`, the answer to an effect, waiting at most `patience` for
    /// room. Never called on a worker, which may be the one to make it.
    ///
    /// # Errors
    ///
    /// [`AnswerRefused`], and nothing is queued.
    pub(crate) fn answer(
        &self,
        tenant: &str,
        message: C::Message,
        reply: Arc<ReplySlot>,
        room: Room,
        patience: Duration,
    ) -> Result<(), AnswerRefused> {
        let bytes = C::weight(&message);
        if bytes > MAX_MESSAGE_BYTES {
            lgwks_std::trace::debug!(tenant, bytes, "cell: an answer is past the ceiling");
            return Err(AnswerRefused::TooLarge(Some(room)));
        }
        let Some(mailbox) = self.mailbox_of(tenant) else {
            lgwks_std::trace::debug!(tenant, "cell: a host with no worker takes no answer");
            reply.complete(Response::new(503, REFUSED_BODY.to_vec()));
            return Err(AnswerRefused::Closed);
        };
        let job = Job::new(message, reply).charged(Some(room));
        match mailbox.push_within(job, patience) {
            Ok(()) => Ok(()),
            Err(PushRefused::Full(job)) => {
                lgwks_std::trace::debug!(tenant, "cell: a full mailbox took no answer");
                Err(AnswerRefused::Full(job.into_room()))
            }
            Err(PushRefused::Closed(job) | PushRefused::Poisoned(job)) => {
                lgwks_std::trace::debug!(tenant, "cell: a closed mailbox took no answer");
                job.answer(503, REFUSED_BODY);
                Err(AnswerRefused::Closed)
            }
        }
    }

    /// Queue `message`, a refusal the tenant is owed, whatever its mailbox holds.
    /// With `room` it comes from a pool, for the lost answer of an effect that ran or a
    /// command that did not, and is heard in that answer's place. With none it is heard after the message in service, and
    /// counts against [`MAX_OWED`](super::MAX_OWED), which the caller has asked
    /// [`Outbox::owe`](super::Outbox::owe) about.
    ///
    /// # Errors
    ///
    /// [`SubmitRefused::Closed`], and the slot is settled.
    pub(crate) fn owe(
        &self,
        tenant: &str,
        message: C::Message,
        reply: Arc<ReplySlot>,
        room: Option<Room>,
    ) -> Result<(), SubmitRefused> {
        let pooled = room.is_some();
        let job = Job::new(message, reply).charged(room);
        match self.mailbox_of(tenant).map(|mailbox| match pooled {
            true => mailbox.push_over(job),
            false => mailbox.push_owed(job),
        }) {
            Some(Ok(())) => Ok(()),
            // A job dropped here answers its slot itself.
            Some(Err(_)) | None => {
                lgwks_std::trace::debug!(tenant, "cell: a closed host takes no refusal");
                Err(SubmitRefused::Closed)
            }
        }
    }

    /// Whether an answer waits for room in `tenant`'s mailbox.
    #[cfg(test)]
    pub(crate) fn is_awaited(&self, tenant: &str) -> bool {
        self.mailbox_of(tenant)
            .is_some_and(|mailbox| mailbox.is_awaited())
    }

    /// Whether the owed lane beside `tenant`'s mailbox holds anything.
    #[cfg(test)]
    pub(crate) fn is_owing(&self, tenant: &str) -> bool {
        self.mailbox_of(tenant)
            .is_some_and(|mailbox| mailbox.is_owing())
    }

    /// Whether `tenant`'s mailbox is closed, which the host refuses before.
    #[cfg(test)]
    pub(crate) fn is_closed(&self, tenant: &str) -> bool {
        self.mailbox_of(tenant)
            .is_some_and(|mailbox| mailbox.is_closed())
    }

    /// Refuse later submissions and close every mailbox, so each worker
    /// answers what is queued and leaves. Does not wait for any of them.
    fn signal(&self) {
        self.core.closed.store(true, Ordering::Release);
        for mailbox in &self.boxes {
            mailbox.close();
        }
    }

    /// Signal, then join the supervisor, and through it every worker, on this
    /// thread. Idempotent: a second call finds no handle left to join.
    fn shutdown(&self) {
        self.signal();
        join_supervisor(&self.supervisor, &self.core);
    }

    /// Hand the join to `start`, which runs it off this thread. When `start`
    /// refuses, the join runs here: a blocked thread beats a worker nobody
    /// joins. A worker cannot join itself, so there the runner alone is closed;
    /// the signalled threads leave on their own.
    fn join_elsewhere(&self, start: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>) {
        let supervisor = Arc::clone(&self.supervisor);
        let core = Arc::clone(&self.core);
        if let Err(error) = start(Box::new(move || join_supervisor(&supervisor, &core))) {
            lgwks_std::trace::warn!(%error, "cell: the join thread could not start; joining here");
            if on_worker() {
                self.core.runner.close();
            } else {
                join_supervisor(&self.supervisor, &self.core);
            }
        }
    }

    /// Whether the supervisor is left to join.
    fn has_workers(&self) -> bool {
        match held(&self.supervisor) {
            Ok(handle) => handle.is_some(),
            Err(error) => {
                lgwks_std::trace::warn!(%error, "cell: the drop cannot see its supervisor");
                false
            }
        }
    }
}

/// The supervisor's handle, or a typed refusal when its lock is poisoned.
fn held(
    supervisor: &Mutex<Option<JoinHandle<()>>>,
) -> Result<std::sync::MutexGuard<'_, Option<JoinHandle<()>>>, CellError> {
    match supervisor.lock() {
        Ok(handle) => Ok(handle),
        Err(_) => {
            lgwks_std::trace::warn!("cell: the supervisor handle's lock is poisoned");
            Err(CellError::Poisoned {
                what: "supervisor handle",
            })
        }
    }
}

/// Take the supervisor's handle and join it, then close the runner.
fn join_supervisor<C: Cell>(supervisor: &Mutex<Option<JoinHandle<()>>>, core: &HostCore<C>) {
    // A refusal is told where the lock is read.
    let handle = held(supervisor).ok().and_then(|mut handle| handle.take());
    if let Some(handle) = handle
        && handle.join().is_err()
    {
        lgwks_std::trace::warn!("cell: the supervisor panicked on the way out");
    }
    core.runner.close();
}

impl<C: Cell> DynHost<C::Message> for CellHost<C> {
    fn try_submit(
        &self,
        tenant: &str,
        message: C::Message,
        reply: Arc<ReplySlot>,
    ) -> Result<(), SubmitRefused> {
        let bytes = C::weight(&message);
        if bytes > MAX_MESSAGE_BYTES {
            return self.refuse(
                tenant,
                SubmitRefused::TooLarge {
                    bytes,
                    ceiling: MAX_MESSAGE_BYTES,
                },
            );
        }
        let mailbox = self.route(tenant)?;
        let job = Job::new(message, reply);
        // A refused job is answered by the edge from the refusal, so its own
        // drop must not answer first: settle it quietly with the same status.
        match mailbox.try_push(job) {
            Ok(()) => Ok(()),
            Err(PushRefused::Full(job)) => {
                job.answer(503, REFUSED_BODY);
                self.refuse(
                    tenant,
                    SubmitRefused::Overloaded {
                        retry_after_ms: RETRY_AFTER_MS,
                    },
                )
            }
            Err(PushRefused::Closed(job) | PushRefused::Poisoned(job)) => {
                job.answer(503, REFUSED_BODY);
                self.refuse(tenant, SubmitRefused::Closed)
            }
        }
    }

    #[cfg(test)]
    fn submit_wait(
        &self,
        tenant: &str,
        message: C::Message,
        reply: Arc<ReplySlot>,
    ) -> Result<(), CellError> {
        let mailbox = self.route(tenant).or(Err(CellError::Closed))?;
        let job = Job::new(message, reply);
        mailbox.push_blocking(job).inspect_err(|error| {
            lgwks_std::trace::debug!(%error, tenant, "cell: the waiting submit was refused");
            self.core.refused.fetch_add(1, Ordering::Relaxed);
        })
    }

    fn counts(&self) -> HostCounts {
        HostCounts {
            settled: self.core.settled.load(Ordering::Relaxed),
            refused: self.core.refused.load(Ordering::Relaxed),
            evicted: self.core.evicted.load(Ordering::Relaxed),
            swept: self.core.swept.load(Ordering::Relaxed),
            tenants: usize::saturating_from(self.core.tenants.load(Ordering::Acquire)),
            panicked: self.core.panicked.load(Ordering::Relaxed),
            effects: self.core.runner.effects(),
        }
    }

    fn close(&self) {
        self.shutdown();
    }
}

impl<C: Cell> Drop for CellHost<C> {
    /// Closes the mailboxes, then joins the supervisor. On a runtime thread, or
    /// on a worker that held the last handle, the join moves to a `cell-join`
    /// thread, which a busy worker can hold for as long as its handler runs; if
    /// that thread cannot start, or this is neither, the join runs here.
    fn drop(&mut self) {
        self.signal();
        let must_leave = crate::rt::runtime::inside_runtime() || on_worker();
        if !must_leave || !self.has_workers() {
            join_supervisor(&self.supervisor, &self.core);
            return;
        }
        self.join_elsewhere(|work| {
            Builder::new()
                .name("cell-join".to_owned())
                .spawn(work)
                .map(|_detached| ())
        });
    }
}
