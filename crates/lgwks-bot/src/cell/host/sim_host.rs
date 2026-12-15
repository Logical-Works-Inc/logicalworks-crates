//! Simulations of the host's shutdown on a runtime thread and its tenant
//! ceiling (issue #1270).
//!
//! The fool is the last owner of a host who drops it from async code while a
//! worker is busy: a drop that joins there parks a thread the runtime needs.
//! The oracle is the worker itself, which waits on a gate for as long as the
//! test keeps it shut: if the drop returned only after the worker gave up, the
//! drop joined it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use lgwks_std::seeded::Seeded;

use super::{HostCore, MAX_TENANTS, Table, cell_of, rearm};
use crate::cell::{Cell, CellRefused, Effect, ReplyRunner, Steps, SubmitRefused};
use crate::ecs::{Request, RequestFeed, Response};
use crate::journal::frame::SaturatingFrom;

/// How long a busy worker waits for its gate before it gives up. A test that
/// passes never waits this long; one that fails does, once.
const SAFETY: Duration = Duration::from_secs(10);

/// A latch the test shuts until the host is dropped.
#[derive(Default)]
struct Gate {
    /// Whether the gate is open.
    open: Mutex<bool>,
    /// Woken when the gate opens.
    opened: Condvar,
}

impl Gate {
    /// Wait for the gate to open; `false` when [`SAFETY`] ran out first or
    /// the lock broke.
    fn wait(&self) -> bool {
        let guard = match self.open.lock() {
            Ok(guard) => guard,
            Err(error) => {
                lgwks_std::trace::warn!(%error, "sim_host: the gate lock is poisoned");
                return false;
            }
        };
        match self
            .opened
            .wait_timeout_while(guard, SAFETY, |open| !*open)
        {
            Ok((open, _)) => *open,
            Err(error) => {
                lgwks_std::trace::warn!(%error, "sim_host: the gate lock is poisoned");
                false
            }
        }
    }

    /// Open the gate and wake every waiter.
    fn release(&self) {
        match self.open.lock() {
            Ok(mut open) => *open = true,
            Err(error) => lgwks_std::trace::warn!(%error, "sim_host: the gate lock is poisoned"),
        }
        self.opened.notify_all();
    }
}

/// What a busy worker reports.
enum Event {
    /// The handler is running and holds its worker.
    Started,
    /// The handler left; `opened` is whether the gate opened for it.
    Finished {
        /// Whether the gate opened rather than the safety timeout running out.
        opened: bool,
    },
}

/// How a drop simulation broke.
#[derive(Debug)]
enum DropFailed {
    /// The seeded stream refused a draw.
    Draw(String),
    /// The feed refused a submission.
    Submit(SubmitRefused),
    /// The process driver could not start.
    Driver(std::io::Error),
    /// No handler ever started.
    NotStarted(RecvTimeoutError),
    /// A worker gave up waiting: the drop waited for it first.
    Waited,
    /// A worker never finished after the drop returned.
    Lost(RecvTimeoutError),
}

impl std::fmt::Display for DropFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Draw(ref cause) => write!(f, "draw: {cause}"),
            Self::Submit(ref refusal) => write!(f, "the feed refused a submission: {refusal}"),
            Self::Driver(ref cause) => write!(f, "the driver did not start: {cause}"),
            Self::NotStarted(cause) => write!(f, "no handler started: {cause}"),
            Self::Waited => f.write_str("the drop waited for a busy worker"),
            Self::Lost(cause) => write!(f, "a worker never finished: {cause}"),
        }
    }
}

impl From<SubmitRefused> for DropFailed {
    fn from(refusal: SubmitRefused) -> Self {
        Self::Submit(refusal)
    }
}

impl From<std::io::Error> for DropFailed {
    fn from(error: std::io::Error) -> Self {
        Self::Driver(error)
    }
}

/// Log `failure` and hand it back.
fn broke<T>(failure: DropFailed) -> Result<T, DropFailed> {
    lgwks_std::trace::warn!(?failure, "sim_host: a property broke");
    Err(failure)
}

/// Events the test queues at most: two per busy tenant, six tenants at most,
/// with room to spare. A full queue drops the event and says so.
const EVENTS: usize = 16;

/// Tell the test what the handler did.
fn report(events: &SyncSender<Event>, event: Event) {
    if events.try_send(event).is_err() {
        lgwks_std::trace::warn!("sim_host: the event queue is full or the test left");
    }
}

/// Drop the last handle of a feed on a runtime thread while `blocked` tenants
/// hold their workers on a shut gate. The drop must return with the gate still
/// shut, and every worker must still finish once it opens.
fn drop_while_busy(blocked: u64) -> Result<(), DropFailed> {
    let gate = Arc::new(Gate::default());
    let (events, seen) = sync_channel(EVENTS);
    let held = Arc::clone(&gate);
    let feed = RequestFeed::new(move |request: &Request<'_>, hits: &mut u64| {
        if request.path() == "/hold" {
            report(&events, Event::Started);
            let opened = held.wait();
            report(&events, Event::Finished { opened });
        }
        *hits = hits.saturating_add(1);
        Response::new(200, Vec::new())
    });
    let mut pending = Vec::new();
    for tenant in 0..blocked {
        pending.push(feed.try_submit(&format!("held-{tenant}"), "POST", "/hold", b"")?);
    }
    match seen.recv_timeout(SAFETY) {
        Ok(Event::Started) => {}
        Ok(Event::Finished { .. }) => return broke(DropFailed::Waited),
        Err(error) => return broke(DropFailed::NotStarted(error)),
    }
    crate::rt::runtime::driver()?.block_on(async move {
        drop(feed);
    });
    gate.release();
    let mut finished = 0_u64;
    while finished < blocked {
        match seen.recv_timeout(SAFETY) {
            Ok(Event::Started) => {}
            Ok(Event::Finished { opened: true }) => finished = finished.saturating_add(1),
            Ok(Event::Finished { opened: false }) => return broke(DropFailed::Waited),
            Err(error) => return broke(DropFailed::Lost(error)),
        }
    }
    Ok(())
}

#[test]
fn a_cell_host_dropped_on_a_runtime_thread_returns_without_joining() -> Result<(), DropFailed> {
    drop_while_busy(1)
}

#[test]
fn sim_a_drop_on_a_runtime_thread_never_waits_for_any_number_of_busy_workers()
-> Result<(), DropFailed> {
    for seed in 0..8_u64 {
        let blocked = Seeded::from_seed(seed)
            .below(6)
            .map_err(|error| DropFailed::Draw(error.to_string()))?
            .saturating_add(1);
        drop_while_busy(blocked)?;
    }
    Ok(())
}

thread_local! {
    /// State comparisons the host has made on this thread.
    static COMPARES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A state that counts each comparison, so a walk of the table is a number.
#[derive(Clone, Default)]
struct Probe(u64);

impl PartialEq for Probe {
    fn eq(&self, other: &Self) -> bool {
        COMPARES.with(|seen| seen.set(seen.get().saturating_add(1)));
        self.0 == other.0
    }
}

/// A cell whose message is its tenant's name and whose state counts messages.
struct ProbeCell;

impl Cell for ProbeCell {
    type State = Probe;
    type Message = String;

    fn tenant(message: &String) -> &str {
        message
    }

    fn weight(message: &String) -> usize {
        message.len()
    }

    fn apply(
        &self,
        state: &mut Probe,
        _message: String,
        _budget: &mut Steps,
    ) -> Result<Vec<Effect>, CellRefused> {
        state.0 = state.0.saturating_add(1);
        Ok(Vec::new())
    }
}

/// How the ceiling simulation broke.
#[derive(Debug)]
enum CeilingFailed {
    /// A tenant under the ceiling was refused.
    Filling(usize),
    /// A newcomer was admitted to a table of tenants that all hold state.
    Admitted(usize),
    /// The flood walked the table more than once, or not at all.
    Walks(u64),
    /// The newcomer was refused although one tenant held nothing.
    NotAdmitted,
    /// The host's counts are not those of one eviction.
    Counts {
        /// Tenants the host says it holds.
        tenants: u64,
        /// Tenants the host says it dropped.
        evicted: u64,
    },
    /// A tenant with state was dropped.
    Lost,
}

impl std::fmt::Display for CeilingFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Filling(at) => write!(f, "tenant {at} under the ceiling was refused"),
            Self::Admitted(at) => write!(f, "newcomer {at} was admitted to a full table"),
            Self::Walks(compares) => write!(f, "the flood made {compares} comparisons"),
            Self::NotAdmitted => f.write_str("the newcomer was refused despite an empty tenant"),
            Self::Counts { tenants, evicted } => {
                write!(f, "{tenants} tenants held, {evicted} dropped")
            }
            Self::Lost => f.write_str("a tenant with state was dropped"),
        }
    }
}

/// Log `failure` and hand it back.
fn lost<T>(failure: CeilingFailed) -> Result<T, CeilingFailed> {
    lgwks_std::trace::warn!(?failure, "sim_host: the ceiling broke");
    Err(failure)
}

/// A host core over [`ProbeCell`] with nothing held.
fn probe_core() -> HostCore<ProbeCell> {
    HostCore {
        cell: ProbeCell,
        runner: Arc::new(ReplyRunner),
        closed: AtomicBool::new(false),
        settled: AtomicU64::new(0),
        refused: AtomicU64::new(0),
        evicted: AtomicU64::new(0),
        panicked: AtomicU64::new(0),
        tenants: AtomicU64::new(0),
    }
}

/// Newcomers a flood sends at a full table.
const FLOOD: usize = 20_000;

/// The largest table the host admits holds state in every tenant; a flood of
/// newcomers walks it once, and the walk's cost is one comparison per tenant.
/// The memo resets only when an applied tenant holds nothing again, and then
/// one newcomer is admitted by dropping exactly that tenant.
#[test]
fn sim_a_flood_of_newcomers_at_a_full_table_walks_it_once() -> Result<(), CeilingFailed> {
    let core = probe_core();
    let ceiling = u64::saturating_from(MAX_TENANTS);
    let mut table: Table<ProbeCell> = BTreeMap::new();
    let mut saturated = false;
    for id in 0..MAX_TENANTS {
        let name = format!("t{id}");
        match cell_of::<ProbeCell>(&core, &mut table, &mut saturated, &name) {
            Some(cell) => cell.state = Probe(1),
            None => return lost(CeilingFailed::Filling(id)),
        }
    }
    COMPARES.with(|seen| seen.set(0));
    for id in 0..FLOOD {
        let name = format!("late-{id}");
        if cell_of::<ProbeCell>(&core, &mut table, &mut saturated, &name).is_some() {
            return lost(CeilingFailed::Admitted(id));
        }
    }
    let walked = COMPARES.with(std::cell::Cell::get);
    if walked != ceiling {
        return lost(CeilingFailed::Walks(walked));
    }
    if let Some(cell) = table.get_mut("t7") {
        cell.state = Probe(0);
        rearm::<ProbeCell>(&mut saturated, cell);
    }
    if cell_of::<ProbeCell>(&core, &mut table, &mut saturated, "late-admitted").is_none() {
        return lost(CeilingFailed::NotAdmitted);
    }
    let tenants = core.tenants.load(Ordering::Acquire);
    let evicted = core.evicted.load(Ordering::Acquire);
    if tenants != ceiling || evicted != 1 {
        return lost(CeilingFailed::Counts { tenants, evicted });
    }
    if table.contains_key("t7") || !table.contains_key("t8") || !table.contains_key("late-admitted")
    {
        return lost(CeilingFailed::Lost);
    }
    Ok(())
}
