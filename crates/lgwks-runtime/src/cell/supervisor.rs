//! The host's supervisor: it starts the workers, replaces the dead and joins all
//! (ADR 0053 decision 5).
//!
//! A worker thread owns a [`Seat`], and the seat owns the [`Desk`]. A panic
//! unwinds the thread, which drops the seat, and that drop sends the desk here.
//! The supervisor joins the dead thread and seats a new one at the same desk, so
//! the tenants, the queue and the message in service are never lost. While the
//! host serves, no code of a tenant's runs on this thread, and nothing here
//! catches a panic. That includes the drop of a panic's payload: the next worker
//! at the desk frees it, so a drop that blocks holds up that desk alone. What a drop
//! that panics raises waits for the close, so no chain of them keeps a desk from serving.
//! A close follows a chain for [`LAST_TRIES`] drops, then keeps what is left for good: one
//! more drop would panic in the caller that closes the host.
//!
//! A thread the system refuses comes back the same way, since the refused closure
//! drops its seat. It is tried again after a pause, while its jobs wait and a full
//! mailbox answers `503`; once the host closes, for [`LAST_TRIES`] in a row at most.
//! A seat rests alone: the dead at other desks are replaced meanwhile.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use super::Cell;
use super::mailbox::{Mailbox, PushRefused, Taken};
use super::worker::Desk;

#[cfg(test)]
mod sim_refused;
#[cfg(test)]
mod sim_resting;

/// The pause after the first refused thread. It doubles with each refusal in a
/// row, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(5);

/// The longest pause between two tries at starting a thread; a close waits out at
/// most this much of one.
const LONGEST_PAUSE: Duration = Duration::from_millis(320);

/// Threads in a row that were refused, about 2.5 s of pauses, or that one payload's drop
/// ended, before a close gives up on it.
const LAST_TRIES: u32 = 14;

/// What a panic carried. Its drop may be the tenant's own code.
pub(super) type Payload = Box<dyn Any + Send>;

/// What a seat tells the supervisor as it is dropped.
struct Left<C: Cell> {
    /// Which worker it was.
    worker: usize,
    /// The desk, when it still needs a worker; `None` when it is finished.
    desk: Option<Desk<C>>,
    /// What the seat still had to free, when no thread took it.
    spent: Option<Payload>,
    /// Threads in a row that were refused, or ended by `spent`.
    refused: u32,
}

/// Where seats report. It has room for every seat of the host, and each reports
/// once before it is filled again, so it is never full.
type Reports<C> = Arc<Mailbox<Left<C>>>;

/// A worker's place: its desk, and where the desk goes when the worker dies.
struct Seat<C: Cell> {
    /// Which worker this is.
    worker: usize,
    /// The desk; taken once its mailbox is closed and drained.
    desk: Option<Desk<C>>,
    /// What the last panic here carried, for the next thread to free.
    spent: Option<Payload>,
    /// Threads in a row that were refused, or ended by `spent`; zero once one serves.
    refused: u32,
    /// The supervisor's queue.
    reports: Reports<C>,
}

impl<C: Cell> Seat<C> {
    /// Free what the last panic carried, then serve the desk until its mailbox is
    /// closed and drained. A drop that panics ends this thread, and counts as a refusal:
    /// one that never stops may not hold a close.
    fn serve(mut self) {
        self.spent = None;
        self.refused = 0;
        if let Some(desk) = self.desk.as_mut() {
            desk.serve();
        }
        // Finished, not dead: the tenants go here, with this thread.
        let finished = self.desk.take();
        drop(finished);
    }
}

impl<C: Cell> Drop for Seat<C> {
    /// Hands an unfinished desk back, or says that it is finished.
    fn drop(&mut self) {
        let left = Left {
            worker: self.worker,
            desk: self.desk.take(),
            spent: self.spent.take(),
            refused: self.refused,
        };
        match self.reports.try_push(left) {
            Ok(()) => {}
            Err(
                PushRefused::Closed(orphan)
                | PushRefused::Full(orphan)
                | PushRefused::Poisoned(orphan),
            ) => {
                lgwks_std::trace::warn!(worker = self.worker, "cell: a worker has no supervisor");
                if let Some(desk) = orphan.desk {
                    desk.abandon();
                }
            }
        }
    }
}

/// Start the supervisor, and through it a worker for each of `desks`. Returns its
/// handle, and the first refusal when a thread under it could not start: the caller then
/// closes the mailboxes and joins.
///
/// # Errors
///
/// The cause when the supervisor itself cannot start; no thread is left running.
pub(super) fn start<C: Cell>(
    desks: Vec<Desk<C>>,
) -> std::io::Result<(JoinHandle<()>, std::io::Result<()>)> {
    let (report, reported) = sync_channel(1);
    let handle = Builder::new()
        .name("lgwks-cell-super".to_owned())
        .spawn(move || supervise(desks, &report))?;
    let started = match reported.recv() {
        Ok(started) => started,
        Err(error) => {
            lgwks_std::trace::warn!(%error, "cell: the supervisor left before it reported");
            Err(std::io::Error::other(error))
        }
    };
    Ok((handle, started))
}

/// Seat a worker at every desk, report, and replace the dead until every desk is
/// finished.
fn supervise<C: Cell>(desks: Vec<Desk<C>>, report: &SyncSender<std::io::Result<()>>) {
    let reports = Arc::new(Mailbox::new(desks.len()));
    let mut threads: Vec<Option<JoinHandle<()>>> = Vec::new();
    let mut started = Ok(());
    for (worker, desk) in desks.into_iter().enumerate() {
        let hired = hire(Seat {
            worker,
            desk: Some(desk),
            spent: None,
            refused: 0,
            reports: Arc::clone(&reports),
        });
        threads.push(match hired {
            Ok(thread) => Some(thread),
            Err(error) => {
                started = started.and(Err(error));
                None
            }
        });
    }
    if report.send(started).is_err() {
        lgwks_std::trace::warn!("cell: nobody waits for the supervisor's report");
    }
    replace_dead(&reports, threads, pause);
}

/// Seats that wait for a thread, each with when it is due; at most one for each worker.
struct Resting<S> {
    /// When each is due, and the seat.
    seats: Vec<(Duration, S)>,
}

impl<S> Resting<S> {
    /// How long after `now` the first is due; `None` while none rests.
    fn patience(&self, now: Duration) -> Option<Duration> {
        let waits = self.seats.iter().map(|&(due, _)| due.saturating_sub(now));
        waits.min()
    }

    /// Take a seat that is due at `now`.
    fn due(&mut self, now: Duration) -> Option<S> {
        let at = self.seats.iter().position(|&(due, _)| due <= now)?;
        Some(self.seats.swap_remove(at).1)
    }
}

/// Payloads that no seat holds.
struct Apart<P> {
    /// Raised by the drop of another, for the seats that finish to free.
    aside: Vec<P>,
    /// Those the close gave up on.
    unfreed: Vec<P>,
}

impl<P> Apart<P> {
    /// What the next thread of a seat frees. `spent` is what the seat came back with after
    /// `tries` in a row, `open` whether its desk still needs a worker, and `ran` whether
    /// its last thread started.
    ///
    /// A desk that serves frees one payload and never what that one raised, so no chain
    /// keeps it from serving. A finished seat takes one after another until none is left.
    fn next(&mut self, mut spent: Option<P>, tries: &mut u32, open: bool, ran: bool) -> Option<P> {
        let raised = open && ran && *tries > 0;
        self.aside.extend(spent.take_if(|_| raised));
        if open || (spent.is_some() && *tries < LAST_TRIES) {
            return spent;
        }
        self.unfreed.extend(spent);
        let started = core::mem::take(tries) < LAST_TRIES || ran;
        started.then(|| self.aside.pop()).flatten()
    }
}

/// Join each worker that leaves and seat another at a desk not yet finished,
/// until every one is; `pause` says how long a refused seat rests. Returns the payloads
/// that no thread could free, which are never dropped.
fn replace_dead<C: Cell>(
    reports: &Reports<C>,
    mut threads: Vec<Option<JoinHandle<()>>>,
    pause: fn(u32) -> Duration,
) -> core::mem::ManuallyDrop<Apart<Payload>> {
    let mut open = threads.len();
    let (aside, unfreed) = (Vec::new(), Vec::new());
    let mut apart = core::mem::ManuallyDrop::new(Apart { aside, unfreed });
    let began = Instant::now();
    let mut resting: Resting<Seat<C>> = Resting { seats: Vec::new() };
    while open > 0 {
        while let Some(seat) = resting.due(began.elapsed()) {
            let place = threads.get_mut(seat.worker);
            if let (Ok(thread), Some(place)) = (hire(seat), place) {
                *place = Some(thread);
            }
        }
        let mut left = match reports.take_within(resting.patience(began.elapsed())) {
            Ok(Taken::Job(left, _full)) => left,
            Ok(Taken::Late) => continue,
            Ok(Taken::Drained) => break,
            Err(error) => {
                lgwks_std::trace::warn!(%error, "cell: the supervisor stops on a broken queue");
                break;
            }
        };
        let thread = threads.get_mut(left.worker).and_then(Option::take);
        let ran = thread.is_some();
        let spent = thread.and_then(join).or(left.spent);
        if left.refused == 0
            && let Some(desk) = left.desk.as_ref()
        {
            desk.core.panicked.fetch_add(1, Ordering::Relaxed);
        }
        let closed = |desk: &mut Desk<C>| desk.core.closed.load(Ordering::Acquire);
        if left.refused >= LAST_TRIES
            && let Some(desk) = left.desk.take_if(closed)
        {
            desk.abandon();
        }
        let spent = apart.next(spent, &mut left.refused, left.desk.is_some(), ran);
        if left.desk.is_none() && spent.is_none() {
            open = open.saturating_sub(1);
            continue;
        }
        let rest = if ran || left.refused == 0 {
            Duration::ZERO
        } else {
            pause(left.refused)
        };
        let seat = Seat {
            worker: left.worker,
            desk: left.desk,
            spent,
            refused: left.refused,
            reports: Arc::clone(reports),
        };
        let due = began.elapsed().saturating_add(rest);
        resting.seats.push((due, seat));
    }
    lgwks_std::trace::debug!(kept = apart.unfreed.len(), "cell: every desk is done");
    apart
}

/// The pause after `refused` refusals in a row.
fn pause(refused: u32) -> Duration {
    FIRST_PAUSE
        .saturating_mul(2_u32.saturating_pow(refused.saturating_sub(1)))
        .min(LONGEST_PAUSE)
}

/// Start a thread for `seat`. A refusal sends the desk back to the supervisor's
/// own queue, through the seat's drop.
fn hire<C: Cell>(mut seat: Seat<C>) -> std::io::Result<JoinHandle<()>> {
    let worker = seat.worker;
    seat.refused = seat.refused.saturating_add(1);
    Builder::new()
        .name(format!("lgwks-cell-{worker:02}"))
        .spawn(move || seat.serve())
        .inspect_err(|error| {
            lgwks_std::trace::warn!(%error, worker, "cell: a worker thread could not start");
        })
}

/// Join `thread`, logging the panic that ended it. A payload that is not text is
/// handed back, because its drop is the tenant's own code.
fn join(thread: JoinHandle<()>) -> Option<Payload> {
    let payload = thread.join().err()?;
    if let Some(text) = payload.downcast_ref::<String>() {
        lgwks_std::trace::warn!(panic = text.as_str(), "cell: a worker died");
        return None;
    }
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        lgwks_std::trace::warn!(panic = *text, "cell: a worker died");
        return None;
    }
    lgwks_std::trace::warn!("cell: a worker died of a panic with no text");
    Some(payload)
}
