//! Simulations of the host's shutdown (issue #1270).
//!
//! The fool is the last owner of a host who drops it from async code while a
//! worker is busy: a drop that joins there parks a thread the runtime needs.
//! The oracle is the worker itself, which waits on a gate for as long as the
//! test keeps it shut: if the drop returned only after the worker gave up, the
//! drop joined it. Two more fools: a system that cannot start the join thread,
//! and a supervisor handle poisoned by a panic.

use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::Builder;
use std::time::Duration;

use lgwks_std::seeded::Seeded;

use super::sim_shard::HeldCell;
use super::{CellHost, held};
use crate::cell::{CellError, ReplyRunner, SubmitRefused};
use crate::ecs::{Request, RequestFeed, Response};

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
        match self.opened.wait_timeout_while(guard, SAFETY, |open| !*open) {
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

/// How a shutdown simulation broke.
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
    /// The host would not start.
    Start(CellError),
    /// A worker handle was left after the join.
    Unjoined(&'static str),
    /// The poisoned handle did not read as poisoned.
    NotPoisoned,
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
            Self::Start(ref cause) => write!(f, "the host did not start: {cause}"),
            Self::Unjoined(how) => write!(f, "a worker was left unjoined after {how}"),
            Self::NotPoisoned => f.write_str("the supervisor's handle did not read as poisoned"),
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

impl From<CellError> for DropFailed {
    fn from(error: CellError) -> Self {
        Self::Start(error)
    }
}

/// Log `failure` and hand it back.
fn broke<T>(failure: DropFailed) -> Result<T, DropFailed> {
    lgwks_std::trace::warn!(%failure, "sim_host: a property broke");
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

/// A host of `workers` idle workers over the reply runner.
fn idle_host(workers: usize) -> Result<CellHost<HeldCell>, DropFailed> {
    Ok(CellHost::start(
        HeldCell,
        Arc::new(ReplyRunner),
        workers,
        8,
    )?)
}

#[test]
fn sim_a_join_thread_that_cannot_start_leaves_the_join_to_the_dropping_thread()
-> Result<(), DropFailed> {
    for workers in [1_usize, 2, 4, 8] {
        let refused = idle_host(workers)?;
        refused.signal();
        refused.join_elsewhere(|_work| Err(std::io::Error::other("no thread for the join")));
        if refused.has_workers() {
            return broke(DropFailed::Unjoined("a refused start"));
        }
        let ran = idle_host(workers)?;
        ran.signal();
        ran.join_elsewhere(|work| {
            work();
            Ok(())
        });
        if ran.has_workers() {
            return broke(DropFailed::Unjoined("a started join"));
        }
    }
    Ok(())
}

#[test]
fn a_poisoned_supervisor_handle_reads_as_poisoned_and_a_drop_still_returns()
-> Result<(), DropFailed> {
    let host = idle_host(2)?;
    let table = Arc::clone(&host.supervisor);
    let poisoner = Builder::new()
        .name("sim-poison".to_owned())
        .spawn(move || {
            let guard = table.lock();
            assert!(guard.is_err(), "the table lock is held until it panics");
        })?;
    if poisoner.join().is_ok() {
        return broke(DropFailed::NotPoisoned);
    }
    if !matches!(held(&host.supervisor), Err(CellError::Poisoned { .. })) || host.has_workers() {
        return broke(DropFailed::NotPoisoned);
    }
    drop(host);
    Ok(())
}
