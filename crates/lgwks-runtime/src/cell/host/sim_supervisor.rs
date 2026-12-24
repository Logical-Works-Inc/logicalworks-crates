//! Simulations of the supervised host (#1006, ADR 0053 decision 5).
//!
//! The fools: a handler that panics, a service that panics while it serves an
//! effect, a state whose clone, comparison or drop panics, a tenant that panics on
//! everything, and a worker that turns out to hold the last handle of its host. The
//! oracle is a plain map of counts: a message that panicked in `apply` never
//! happened, every other one happened once, every submission hears exactly one
//! answer, and no neighbour notices.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lgwks_std::seeded::{DrawError, Seeded};

use super::{CellHost, HostCore};
use crate::cell::mailbox::Mailbox;
use crate::cell::shard::Shard;
use crate::cell::supervisor::Reaper;
use crate::cell::worker::{Desk, Job};
use crate::cell::{
    CHECKPOINT_EVERY, CRASH_WINDOW, Cell, CellError, CellRefused, Delivery, DynHost, Effect,
    EffectRunner, MAX_CRASHES, Outbox, ReplySlot, ReplyTag, Steps, SubmitRefused,
};
use crate::clock::Clock;
use crate::ecs::{MAX_TENANTS, Response};

/// How long a simulation waits for something that must happen. One that passes
/// never waits this long.
const SAFETY: Duration = Duration::from_secs(20);

/// The next stamp.
static STAMPS: AtomicU64 = AtomicU64::new(1_000);

/// What a panic's payload counts as it is freed.
struct Freed(Arc<AtomicU64>);

impl Drop for Freed {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Which of a state's own methods panics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Trap {
    /// None.
    #[default]
    Off,
    /// Its clone.
    Clone,
    /// Its comparison.
    Compare,
    /// Its drop, unless the thread is already unwinding.
    Drop,
    /// Its drop, even while the thread unwinds, which aborts the process.
    DropAlways,
}

/// A tenant's state: a count, and one method that may panic.
#[derive(Default)]
pub(crate) struct Counted {
    /// The messages folded in.
    n: u64,
    /// The method that panics.
    trap: Trap,
}

impl Clone for Counted {
    fn clone(&self) -> Self {
        assert_ne!(self.trap, Trap::Clone, "a trapped state was cloned");
        Self {
            n: self.n,
            trap: self.trap,
        }
    }
}

impl PartialEq for Counted {
    fn eq(&self, other: &Self) -> bool {
        assert_ne!(self.trap, Trap::Compare, "a trapped state was compared");
        self.n == other.n
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let sprung = match self.trap {
            Trap::Drop => !std::thread::panicking(),
            Trap::DropAlways => true,
            Trap::Off | Trap::Clone | Trap::Compare => false,
        };
        assert!(!sprung, "a trapped state was dropped");
    }
}

/// A panic's payload whose own drop panics, once, with another, unless the thread
/// is unwinding. The flag says whether this one still will.
struct Grenade(bool);

impl Drop for Grenade {
    fn drop(&mut self) {
        if self.0 && !std::thread::panicking() {
            std::panic::resume_unwind(Box::new(Self(false)));
        }
    }
}

/// What a message does.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Act {
    /// Add one and answer the count.
    Bump,
    /// Answer the count.
    Read,
    /// Change the state, then panic.
    Boom,
    /// Add one, send three effects of which the services of those in the mask
    /// panic, and answer the count.
    Serve(u8),
    /// Add one, as the answer to work already done.
    Answer,
    /// Make the count one no other message was given, and answer it: a handler
    /// that is not a pure function.
    Stamp,
    /// Set a trap and answer the count.
    Set(Trap),
    /// Panic with a value whose own drop panics.
    Grenade,
}

/// One message.
#[derive(Clone)]
pub(crate) struct Msg {
    /// Who it is for.
    tenant: Box<str>,
    /// What it does.
    act: Act,
}

/// The cell under simulation.
pub(crate) struct Counter;

impl Cell for Counter {
    type State = Counted;
    type Message = Msg;

    fn tenant(message: &Msg) -> &str {
        &message.tenant
    }

    fn weight(message: &Msg) -> usize {
        message.tenant.len()
    }

    fn is_answer(message: &Msg) -> bool {
        matches!(message.act, Act::Answer)
    }

    fn apply(
        &self,
        state: &mut Counted,
        message: Msg,
        budget: &mut Steps,
    ) -> Result<Vec<Effect>, CellRefused> {
        budget.spend(1)?;
        let mut effects = Vec::new();
        match message.act {
            Act::Read => {}
            Act::Bump | Act::Answer => state.n = state.n.saturating_add(1),
            Act::Stamp => state.n = STAMPS.fetch_add(1, Ordering::Relaxed),
            Act::Boom => {
                state.n = 1_000_000;
                assert_ne!(state.n, 1_000_000, "the handler panics half way");
            }
            Act::Set(trap) => state.trap = trap,
            Act::Grenade => std::panic::resume_unwind(Box::new(Grenade(true))),
            Act::Serve(mask) => {
                state.n = state.n.saturating_add(1);
                for place in 0..3_u8 {
                    let trapped = mask & (1 << place) != 0;
                    effects.push(Effect::Ask {
                        prompt: if trapped { "boom" } else { "fine" }.into(),
                        reply_to: ReplyTag::new(&place.to_string()),
                    });
                }
            }
        }
        effects.push(Effect::reply(200, state.n.to_string().into_bytes()));
        Ok(effects)
    }
}

/// What the services saw, in order: `s` for one that began, `l` for one answered
/// as lost, each with its tag.
#[derive(Default)]
struct Services {
    /// The log.
    seen: Mutex<Vec<String>>,
}

impl Services {
    /// Log `what` happened to `tag`.
    fn saw(&self, what: &str, tag: &ReplyTag) {
        match self.seen.lock() {
            Ok(mut seen) => seen.push(format!("{what}{}", tag.as_str())),
            Err(error) => lgwks_std::trace::warn!(%error, "sim_supervisor: the log broke"),
        }
    }

    /// The log so far.
    fn log(&self) -> Vec<String> {
        match self.seen.lock() {
            Ok(seen) => seen.clone(),
            Err(error) => vec![error.to_string()],
        }
    }
}

impl EffectRunner for Services {
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        if let Some(lost) = outbox.cut_off() {
            self.saw("l", &lost.reply_to);
        }
        while let Some(effect) = outbox.next() {
            if let Effect::Ask { prompt, reply_to } = effect {
                self.saw("s", &reply_to);
                assert_ne!(&*prompt, "boom", "the service panics");
            }
        }
        outbox.delivery()
    }
}

/// How a simulation broke.
#[derive(Debug)]
pub(crate) enum SimFailed {
    /// The host refused a submission.
    Submit(SubmitRefused),
    /// The host or a reply slot failed.
    Cell(CellError),
    /// The seeded stream refused a draw.
    Draw(DrawError),
    /// The mailbox refused a job.
    Mailbox,
    /// An answer the model does not give.
    Answer {
        /// What was asked, and of whom.
        asked: String,
        /// The status and body the model gives.
        expected: (u16, String),
        /// The status and body heard.
        heard: (u16, String),
    },
    /// Something that must happen did not.
    Waited(RecvTimeoutError),
    /// A property did not hold.
    Broke(&'static str),
}

impl std::fmt::Display for SimFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Submit(ref refusal) => write!(f, "the host refused a submission: {refusal}"),
            Self::Cell(ref cause) => write!(f, "the host failed: {cause}"),
            Self::Draw(ref cause) => write!(f, "the seeded stream refused a draw: {cause}"),
            Self::Mailbox => f.write_str("the mailbox refused a job"),
            Self::Answer {
                ref asked,
                ref expected,
                ref heard,
            } => write!(f, "{asked}: heard {heard:?}, the model gives {expected:?}"),
            Self::Waited(cause) => write!(f, "it never happened: {cause}"),
            Self::Broke(what) => f.write_str(what),
        }
    }
}

impl From<SubmitRefused> for SimFailed {
    fn from(refusal: SubmitRefused) -> Self {
        Self::Submit(refusal)
    }
}

impl From<CellError> for SimFailed {
    fn from(cause: CellError) -> Self {
        Self::Cell(cause)
    }
}

impl From<DrawError> for SimFailed {
    fn from(cause: DrawError) -> Self {
        Self::Draw(cause)
    }
}

/// Log that `what` broke and hand it back.
pub(crate) fn broke<T>(what: &'static str) -> Result<T, SimFailed> {
    lgwks_std::trace::warn!(what, "sim_supervisor: a property broke");
    Err(SimFailed::Broke(what))
}

/// A mailbox and a core with no host, for a desk served by hand.
pub(crate) struct Bench {
    /// What the desk counts on.
    pub(crate) core: Arc<HostCore<Counter>>,
    /// What the desk drains.
    pub(crate) mailbox: Arc<Mailbox<Job<Msg>>>,
}

impl Bench {
    /// An open bench.
    pub(crate) fn new() -> Self {
        let host = CellHost::with_boxes(
            Counter,
            Arc::new(Services::default()),
            0,
            1,
            Clock::wall(),
            false,
        );
        let core = Arc::clone(&host.core);
        drop(host);
        core.closed.store(false, Ordering::Release);
        Self {
            core,
            mailbox: Arc::new(Mailbox::new(8)),
        }
    }

    /// A desk on this bench.
    pub(crate) fn desk(&self) -> Desk<Counter> {
        Desk::new(
            Arc::clone(&self.core),
            Arc::clone(&self.mailbox),
            Shard::new(8),
        )
    }

    /// Queue `act` for `tenant`.
    pub(crate) fn post(&self, tenant: &str, act: Act) -> Result<Arc<ReplySlot>, SimFailed> {
        let slot = Arc::new(ReplySlot::new());
        let message = Msg {
            tenant: tenant.into(),
            act,
        };
        match self.mailbox.try_push(Job::new(message, Arc::clone(&slot))) {
            Ok(()) => Ok(slot),
            Err(_) => Err(SimFailed::Mailbox),
        }
    }
}

/// A host under simulation, its services and its clock.
struct Sim {
    /// The host.
    host: CellHost<Counter>,
    /// What serves its effects.
    services: Arc<Services>,
    /// The clock its crash windows run on.
    clock: Clock,
}

impl Sim {
    /// A host of `workers` workers, `ceiling` tenants and a virtual clock.
    fn new(workers: usize, ceiling: usize) -> Result<Self, SimFailed> {
        let services = Arc::new(Services::default());
        let clock = Clock::virtual_at(Duration::ZERO);
        let runner: Arc<dyn EffectRunner> = Arc::<Services>::clone(&services);
        let host = CellHost::start_under(Counter, runner, workers, 4_096, ceiling, clock.clone())?;
        Ok(Self {
            host,
            services,
            clock,
        })
    }

    /// Queue `act` for `tenant`.
    fn post(&self, tenant: &str, act: Act) -> Result<Arc<ReplySlot>, SimFailed> {
        let slot = Arc::new(ReplySlot::new());
        let message = Msg {
            tenant: tenant.into(),
            act,
        };
        self.host.try_submit(tenant, message, Arc::clone(&slot))?;
        Ok(slot)
    }

    /// Send `act` for `tenant` and require `status`, and `count` as the body of a
    /// `200`.
    fn ask(&self, tenant: &str, act: Act, status: u16, count: u64) -> Result<(), SimFailed> {
        let heard = self.post(tenant, act)?.wait_blocking()?;
        agree(&format!("{act:?} of {tenant}"), heard, status, count)
    }
}

/// Require `heard` to be `status`, and to carry `count` when that is `200`.
fn agree(asked: &str, heard: Response, status: u16, count: u64) -> Result<(), SimFailed> {
    let code = heard.status();
    let body = String::from_utf8_lossy(&heard.into_body()).into_owned();
    if code == status && (status != 200 || body == count.to_string()) {
        return Ok(());
    }
    let failure = SimFailed::Answer {
        asked: asked.to_owned(),
        expected: (status, count.to_string()),
        heard: (code, body),
    };
    lgwks_std::trace::warn!(%failure, "sim_supervisor: an answer broke the model");
    Err(failure)
}

/// One panic, one tenant: over 64 tenants on four workers with everything queued
/// at once, the tenants that never panic lose no message and no state.
#[test]
fn sim_supervisor_one_panic_one_tenant() -> Result<(), SimFailed> {
    for seed in 0..8_u64 {
        let mut stream = Seeded::from_seed(seed);
        let sim = Sim::new(4, MAX_TENANTS)?;
        let mut model: BTreeMap<u64, u64> = BTreeMap::new();
        let mut waiting = Vec::new();
        let mut booms = 0_u64;
        for _ in 0..2_000 {
            let tenant = stream.below(64)?;
            let count = model.entry(tenant).or_default();
            let boom = tenant == 0 && booms < 60 && stream.below(2)? == 0;
            if !boom {
                *count = count.saturating_add(1);
            }
            booms = booms.saturating_add(u64::from(boom));
            let act = if boom { Act::Boom } else { Act::Bump };
            let slot = sim.post(&format!("t{tenant}"), act)?;
            waiting.push((tenant, slot, if boom { 500 } else { 200 }, *count));
        }
        for (tenant, slot, status, count) in waiting {
            agree(
                &format!("seed {seed}, t{tenant}"),
                slot.wait_blocking()?,
                status,
                count,
            )?;
        }
        let counts = sim.host.counts();
        if counts.panicked != booms || counts.settled != 2_000 || counts.refused != 0 {
            return broke("the counts are not one crash a panic and one answer a message");
        }
    }
    Ok(())
}

/// A tenant past its bound is refused without costing a worker, keeps its state,
/// and is served again when the window ends. Its neighbour, on the same worker, is
/// served throughout.
#[test]
fn sim_supervisor_quarantine() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 8)?;
    sim.ask("bad", Act::Bump, 200, 1)?;
    for crash in 0..u64::from(MAX_CRASHES) {
        sim.ask("bad", Act::Boom, 500, 0)?;
        sim.ask("good", Act::Bump, 200, crash.saturating_add(1))?;
    }
    for _ in 0..1_000 {
        sim.ask("bad", Act::Boom, 503, 0)?;
    }
    sim.ask("bad", Act::Read, 503, 0)?;
    sim.ask("good", Act::Read, 200, u64::from(MAX_CRASHES))?;
    let counts = sim.host.counts();
    if counts.panicked != u64::from(MAX_CRASHES) || counts.refused != 1_001 {
        return broke("a quarantined tenant still ended workers");
    }
    if sim.clock.advance(CRASH_WINDOW).is_err() {
        return broke("the virtual clock did not advance");
    }
    sim.ask("bad", Act::Read, 200, 1)
}

/// Ten thousand seeded crashes, of every kind at once: each submission hears one
/// answer, each count is the model's, and the counters add up.
#[test]
fn sim_supervisor_no_lost_reply() -> Result<(), SimFailed> {
    const CRASHES: u64 = 10_000;
    let sim = Sim::new(4, MAX_TENANTS)?;
    let mut stream = Seeded::from_seed(1_006);
    let mut model: BTreeMap<u64, u64> = BTreeMap::new();
    let (mut crashes, mut sent) = (0_u64, 0_u64);
    while crashes < CRASHES {
        let mut waiting = Vec::new();
        for _ in 0..1_000 {
            // Enough tenants that none nears its bound.
            let tenant = stream.below(1_024)?;
            let count = model.entry(tenant).or_default();
            let (act, status) = match stream.below(4)? {
                0 => (Act::Boom, 500),
                1 => {
                    let mask = u8::try_from(stream.below(8)?).or(broke("a mask past a byte"))?;
                    crashes = crashes.saturating_add(u64::from(mask.count_ones()));
                    (Act::Serve(mask), 200)
                }
                _ => (Act::Bump, 200),
            };
            if status == 500 {
                crashes = crashes.saturating_add(1);
            } else {
                *count = count.saturating_add(1);
            }
            sent = sent.saturating_add(1);
            waiting.push((
                tenant,
                sim.post(&format!("t{tenant}"), act)?,
                status,
                *count,
            ));
        }
        for (tenant, slot, status, count) in waiting {
            agree(&format!("t{tenant}"), slot.wait_blocking()?, status, count)?;
        }
    }
    let counts = sim.host.counts();
    if counts.panicked != crashes || counts.settled != sent || counts.refused != 0 {
        return broke("an answer or a crash went uncounted");
    }
    Ok(())
}

/// Every pattern of panicking services over three effects: each effect is begun
/// once, in order, each that panicked is answered as lost, and the message that
/// asked for them stands.
#[test]
fn a_service_that_panics_loses_its_own_effect_and_no_other() -> Result<(), SimFailed> {
    for mask in 0..8_u8 {
        let sim = Sim::new(1, 8)?;
        sim.ask("neighbour", Act::Bump, 200, 1)?;
        sim.ask("asks", Act::Serve(mask), 200, 1)?;
        let mut expected = Vec::new();
        for place in 0..3_u8 {
            expected.push(format!("s{place}"));
            if mask & (1 << place) != 0 {
                expected.push(format!("l{place}"));
            }
        }
        if sim.services.log() != expected {
            return broke("an effect was served twice, skipped or not answered");
        }
        sim.ask("asks", Act::Read, 200, 1)?;
        sim.ask("neighbour", Act::Read, 200, 1)?;
    }
    Ok(())
}

/// A state that cannot be cloned costs a checkpoint, never its count: the log
/// before the trap still folds, and a rebuild that fails refuses the message.
#[test]
fn a_state_whose_clone_panics_is_never_restarted_empty() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 8)?;
    let every = u64::try_from(CHECKPOINT_EVERY).or(broke("a checkpoint past u64"))?;
    for n in 1..every {
        sim.ask("odd", Act::Bump, 200, n)?;
    }
    // This one fills the tail, so the clone panics after it is answered.
    sim.ask("odd", Act::Set(Trap::Clone), 200, every.saturating_sub(1))?;
    // The old checkpoint and the tail fold to the same count, and the trap.
    sim.ask("odd", Act::Read, 200, every.saturating_sub(1))?;
    sim.ask("odd", Act::Set(Trap::Off), 200, every.saturating_sub(1))?;
    sim.ask("odd", Act::Bump, 200, every)?;
    sim.ask("good", Act::Bump, 200, 1)
}

/// A comparison that panics is asked once: its tenant is kept for good, and its
/// later messages cost no worker.
#[test]
fn a_state_whose_comparison_panics_ends_one_worker() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 8)?;
    sim.ask("odd", Act::Set(Trap::Compare), 200, 0)?;
    for n in 1..200 {
        sim.ask("odd", Act::Bump, 200, n)?;
    }
    match sim.host.counts().panicked {
        1 => Ok(()),
        _ => broke("a comparison known to panic was made again"),
    }
}

/// An evicted state whose drop panics costs the newcomer nothing.
#[test]
fn a_dropped_state_that_panics_ends_no_message() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 1)?;
    // The trap is set on a state equal to the default, so it is evictable.
    sim.ask("odd", Act::Set(Trap::Drop), 200, 0)?;
    sim.ask("newcomer", Act::Bump, 200, 1)?;
    sim.ask("newcomer", Act::Read, 200, 1)?;
    match sim.host.counts() {
        counts if counts.evicted == 1 && counts.panicked == 1 && counts.tenants == 1 => Ok(()),
        _ => broke("the eviction was not one eviction and one crash"),
    }
}

/// A payload whose drop panics is dropped on a thread of its own, so it ends the worker it was raised on and no other.
#[test]
fn a_payload_whose_drop_panics_does_not_reach_the_supervisor() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 8)?;
    sim.ask("t", Act::Bump, 200, 1)?;
    for _ in 0..5 {
        sim.ask("t", Act::Grenade, 500, 0)?;
        sim.ask("t", Act::Read, 200, 1)?;
        sim.ask("neighbour", Act::Read, 200, 0)?;
    }
    match sim.host.counts().panicked {
        5 => Ok(()),
        _ => broke("a payload ended another worker"),
    }
}

/// A clone that always panics costs a worker for each doubling of the log, and the
/// tenant is served throughout.
#[test]
fn a_state_that_never_clones_is_served_without_a_worker_a_message() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 8)?;
    sim.ask("odd", Act::Set(Trap::Clone), 200, 0)?;
    for n in 1..=500 {
        sim.ask("odd", Act::Bump, 200, n)?;
    }
    match sim.host.counts().panicked {
        // At 16, 32, 64, 128, 256 and, once, a message or so past each.
        1..=8 => Ok(()),
        _ => broke("a clone known to panic was tried too often"),
    }
}

/// A failed clone or comparison leaves the live state alone: a count no replay
/// could give again is still there.
#[test]
fn a_failed_checkpoint_or_comparison_keeps_the_live_state() -> Result<(), SimFailed> {
    for trap in [Trap::Clone, Trap::Compare] {
        let sim = Sim::new(1, 8)?;
        for _ in 0..CHECKPOINT_EVERY.saturating_sub(2) {
            sim.post("odd", Act::Bump)?.wait_blocking()?;
        }
        let stamped = sim.post("odd", Act::Stamp)?.wait_blocking()?.into_body();
        sim.post("odd", Act::Set(trap))?.wait_blocking()?;
        let read = sim.post("odd", Act::Read)?.wait_blocking()?;
        if read.status() != 200 || read.into_body() != stamped {
            return broke("a healthy state was rebuilt");
        }
        if sim.host.counts().panicked != 1 {
            return broke("the trap was not sprung once");
        }
    }
    Ok(())
}

/// Answers that reach a quarantined tenant are folded, in order and once, before
/// its next message after the window; whoever waited on them hears `503` at once.
#[test]
fn a_quarantined_tenants_answers_are_kept() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 1)?;
    for _ in 0..MAX_CRASHES {
        sim.ask("bad", Act::Boom, 500, 0)?;
    }
    for _ in 0..5 {
        sim.ask("bad", Act::Answer, 503, 0)?;
        sim.ask("bad", Act::Bump, 503, 0)?;
    }
    // The tenant itself holds nothing and is turned out; its answers stay.
    sim.ask("other", Act::Read, 200, 0)?;
    if sim.clock.advance(CRASH_WINDOW).is_err() {
        return broke("the virtual clock did not advance");
    }
    sim.ask("bad", Act::Read, 200, 5)?;
    sim.ask("bad", Act::Read, 200, 5)
}

/// Every payload that is not text is freed while the host serves.
#[test]
fn a_payload_is_freed_while_the_host_serves() -> Result<(), SimFailed> {
    let freed = Arc::new(AtomicU64::new(0));
    let mut reaper = Reaper::default();
    for _ in 0..50 {
        reaper.reap(Some(Box::new(Freed(Arc::clone(&freed)))));
    }
    let began = std::time::Instant::now();
    while freed.load(Ordering::Relaxed) < 50 {
        if began.elapsed() > SAFETY {
            return broke("a payload was kept");
        }
        reaper.reap(None);
        std::thread::yield_now();
    }
    reaper.finish();
    Ok(())
}

/// An evicted state is dropped apart from the message that evicted it, so its own
/// panic and the newcomer's are two crashes and not one abort.
#[test]
fn a_dropped_state_and_its_newcomer_may_both_panic() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 1)?;
    sim.ask("odd", Act::Set(Trap::DropAlways), 200, 0)?;
    sim.ask("newcomer", Act::Boom, 500, 0)?;
    sim.ask("newcomer", Act::Read, 200, 0)?;
    match sim.host.counts().panicked {
        2 => Ok(()),
        _ => broke("two panics were not two crashes"),
    }
}

/// Two tenants that always panic and turn each other out of the last free place
/// are each refused at the bound all the same.
#[test]
fn an_eviction_does_not_forget_a_tenants_crashes() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 2)?;
    sim.ask("keep", Act::Bump, 200, 1)?;
    for _ in 0..MAX_CRASHES {
        sim.ask("left", Act::Boom, 500, 0)?;
        sim.ask("right", Act::Boom, 500, 0)?;
    }
    sim.ask("left", Act::Boom, 503, 0)?;
    sim.ask("right", Act::Boom, 503, 0)?;
    sim.ask("keep", Act::Read, 200, 1)?;
    // Two thousand names that crash once each do not push the two out.
    for name in 0..2_000 {
        sim.ask(&format!("once-{name}"), Act::Boom, 500, 0)?;
    }
    sim.ask("left", Act::Boom, 503, 0)
}

/// Tenants whose first message panics hold nothing, so they never fill a shard.
#[test]
fn a_flood_of_first_messages_that_panic_leaves_room() -> Result<(), SimFailed> {
    let sim = Sim::new(1, 4)?;
    sim.ask("keep", Act::Bump, 200, 1)?;
    for name in 0..100 {
        sim.ask(&format!("flood-{name}"), Act::Boom, 500, 0)?;
    }
    sim.ask("late", Act::Bump, 200, 1)?;
    sim.ask("keep", Act::Read, 200, 1)?;
    match sim.host.counts().refused {
        0 => Ok(()),
        _ => broke("a tenant that holds nothing kept its place"),
    }
}

/// Everything queued before a close is answered, crashes included.
#[test]
fn a_close_with_crashes_queued_answers_every_job() -> Result<(), SimFailed> {
    let sim = Sim::new(2, 64)?;
    let mut waiting = Vec::new();
    for at in 0..200_u64 {
        let act = if at.is_multiple_of(3) {
            Act::Boom
        } else {
            Act::Bump
        };
        waiting.push((sim.post(&format!("t{}", at.rem_euclid(8)), act)?, act));
    }
    sim.host.close();
    for (slot, act) in waiting {
        let expected = if matches!(act, Act::Boom) { 500 } else { 200 };
        if slot.wait_blocking()?.status() != expected {
            return broke("a job queued before the close was not served");
        }
    }
    Ok(())
}

/// A runner that takes the host's last handle and drops it on the worker.
struct LastHandle {
    /// The handle, put here once the host has started.
    host: Mutex<Option<CellHost<Counter>>>,
    /// Told once the drop has returned.
    left: std::sync::mpsc::SyncSender<()>,
    /// Times the runner was closed.
    closed: Arc<AtomicU64>,
}

impl EffectRunner for LastHandle {
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        while outbox.next().is_some() {}
        let last = match self.host.lock() {
            Ok(mut host) => host.take(),
            Err(_) => None,
        };
        drop(last);
        if self.left.try_send(()).is_err() {
            lgwks_std::trace::warn!("sim_supervisor: the test left");
        }
        outbox.delivery()
    }

    fn close(&self) {
        self.closed.fetch_add(1, Ordering::Relaxed);
    }
}

/// A worker that drops the last handle of its own host does not wait on itself.
#[test]
fn a_host_dropped_on_its_own_worker_returns_and_still_closes() -> Result<(), SimFailed> {
    let (left, gone) = sync_channel(1);
    let closed = Arc::new(AtomicU64::new(0));
    let runner = Arc::new(LastHandle {
        host: Mutex::new(None),
        left,
        closed: Arc::clone(&closed),
    });
    let erased: Arc<dyn EffectRunner> = Arc::<LastHandle>::clone(&runner);
    let host = CellHost::start(Counter, erased, 1, 8)?;
    let slot = Arc::new(ReplySlot::new());
    let message = Msg {
        tenant: "t".into(),
        act: Act::Bump,
    };
    match runner.host.lock() {
        Ok(mut place) => {
            // Submitted under the lock, so the worker finds the handle there.
            host.try_submit("t", message, Arc::clone(&slot))?;
            *place = Some(host);
        }
        Err(_) => return broke("the runner's lock broke"),
    }
    gone.recv_timeout(SAFETY).map_err(SimFailed::Waited)?;
    agree("the last message", slot.wait_blocking()?, 200, 1)?;
    let began = std::time::Instant::now();
    while closed.load(Ordering::Relaxed) == 0 {
        if began.elapsed() > SAFETY {
            return broke("the runner was never closed");
        }
        std::thread::yield_now();
    }
    Ok(())
}
