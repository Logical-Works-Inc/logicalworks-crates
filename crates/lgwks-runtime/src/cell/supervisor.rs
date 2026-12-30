//! The host's supervisor: it starts the workers, replaces the dead and joins all
//! (ADR 0053 decision 5).
//!
//! A worker thread owns a [`Seat`], and the seat owns the [`Desk`]. A panic
//! unwinds the thread, which drops the seat, and that drop sends the desk here.
//! The supervisor joins the dead thread and seats a new one at the same desk, so
//! the tenants, the queue and the message in service are never lost. While the
//! host serves, no code of a tenant's runs on this thread, and nothing here
//! catches a panic. That includes the drop of a panic's payload: one that is not
//! text is dropped on the thread of the [`Reaper`].
//!
//! A thread the system refuses comes back the same way, since the refused closure
//! drops its seat. It is tried again after a pause until the host closes, while
//! its jobs wait and a full mailbox answers `503`. A seat rests alone: the dead at
//! other desks are replaced meanwhile.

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

/// Rounds in a row that leave no fewer payloads before the close gives up: a drop that
/// never stops panicking with another, or a dead thread the system will not replace.
const LAST_ROUNDS: u32 = 8;

/// What a panic carried. Its drop may be the tenant's own code.
pub(super) type Payload = Box<dyn Any + Send>;

/// What a seat tells the supervisor as it is dropped.
struct Left<C: Cell> {
    /// Which worker it was.
    worker: usize,
    /// The desk, when it still needs a worker; `None` when it is finished.
    desk: Option<Desk<C>>,
    /// Threads refused in a row for it.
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
    /// Threads refused in a row for this seat; zero once one has started.
    refused: u32,
    /// The supervisor's queue.
    reports: Reports<C>,
}

impl<C: Cell> Seat<C> {
    /// Serve the desk until its mailbox is closed and drained.
    fn serve(mut self) {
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

/// Frees panics' payloads on a thread of its own, since a drop is the tenant's code: it
/// may block, or panic with another payload.
///
/// The thread starts before the workers and the payloads queue for it, so freeing one
/// asks the system for nothing. A drop that panics ends the thread, and another starts in
/// the place it left.
pub(super) struct Reaper {
    /// Payloads to free.
    waiting: Arc<Mailbox<Payload>>,
    /// The thread that frees them; `None` before it starts and after a refusal.
    thread: Option<JoinHandle<()>>,
    /// What came out of drops that panicked, tried no further while the host
    /// serves.
    spent: Vec<Payload>,
}

impl Reaper {
    /// One with no thread yet.
    pub(super) fn new() -> Self {
        Self {
            waiting: Arc::new(Mailbox::new(1)),
            thread: None,
            spent: Vec::new(),
        }
    }

    /// Start the thread. It leaves once the queue is closed and empty.
    fn hire(&mut self) -> std::io::Result<()> {
        let theirs = Arc::clone(&self.waiting);
        let thread = Builder::new()
            .name("lgwks-cell-reap".to_owned())
            .spawn(move || {
                while let Ok(Some(payload)) = theirs.take_one() {
                    drop(payload);
                }
            })?;
        self.thread = Some(thread);
        Ok(())
    }

    /// Queue `payload`, and start the thread again if a drop ended it.
    pub(super) fn reap(&mut self, payload: Option<Payload>) {
        if let Some(payload) = payload {
            self.queue(payload);
        }
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            self.replace();
        }
    }

    /// Queue `payload`; one that a broken queue refuses is kept for the close.
    fn queue(&mut self, payload: Payload) {
        if let Err(
            PushRefused::Closed(kept) | PushRefused::Full(kept) | PushRefused::Poisoned(kept),
        ) = self.waiting.push_over(payload)
        {
            self.spent.push(kept);
        }
    }

    /// Join the thread, keeping what it died with, and start another.
    fn replace(&mut self) {
        self.spent.extend(self.thread.take().and_then(join));
        if let Err(error) = self.hire() {
            lgwks_std::trace::warn!(%error, "cell: panics' payloads wait for a thread");
        }
    }

    /// Free everything, once the host has closed. No two drops share an unwind, which
    /// would abort the process: a drop that panics ends its thread, and what is left goes
    /// on in the next.
    pub(super) fn finish(mut self) {
        let (mut owed, mut stuck) = (usize::MAX, 0_u32);
        while stuck < LAST_ROUNDS {
            self.waiting.close();
            self.spent.extend(self.thread.take().and_then(join));
            while let Ok(Taken::Job(left, _full)) = self.waiting.take_within(Some(Duration::ZERO)) {
                self.spent.push(left);
            }
            let left = core::mem::take(&mut self.spent);
            if left.is_empty() {
                return;
            }
            stuck = if left.len() < owed {
                0
            } else {
                stuck.saturating_add(1)
            };
            owed = left.len();
            self.waiting = Arc::new(Mailbox::new(1));
            for payload in left {
                self.queue(payload);
            }
            self.replace();
        }
        lgwks_std::trace::warn!(left = owed, "cell: panic payloads could not be freed");
    }
}

impl Drop for Reaper {
    /// Lets the thread leave, also when the supervisor ends early.
    fn drop(&mut self) {
        self.waiting.close();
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
    let mut reaper = Reaper::new();
    let mut started = reaper.hire();
    for (worker, desk) in desks.into_iter().enumerate() {
        let hired = hire(Seat {
            worker,
            desk: Some(desk),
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
    replace_dead(&reports, threads, reaper, pause).finish();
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

/// Join each worker that leaves and seat another at a desk not yet finished,
/// until every one is; `pause` says how long a refused seat rests. Returns the reaper
/// of what they died with.
fn replace_dead<C: Cell>(
    reports: &Reports<C>,
    mut threads: Vec<Option<JoinHandle<()>>>,
    mut reaper: Reaper,
    pause: fn(u32) -> Duration,
) -> Reaper {
    let mut open = threads.len();
    let began = Instant::now();
    let mut resting: Resting<Seat<C>> = Resting { seats: Vec::new() };
    while open > 0 {
        while let Some(seat) = resting.due(began.elapsed()) {
            let place = threads.get_mut(seat.worker);
            if let (Ok(thread), Some(place)) = (hire(seat), place) {
                *place = Some(thread);
            }
        }
        let left = match reports.take_within(resting.patience(began.elapsed())) {
            Ok(Taken::Job(left, _full)) => left,
            Ok(Taken::Late) => continue,
            Ok(Taken::Drained) => return reaper,
            Err(error) => {
                lgwks_std::trace::warn!(%error, "cell: the supervisor stops on a broken queue");
                return reaper;
            }
        };
        let place = threads.get_mut(left.worker);
        reaper.reap(place.and_then(Option::take).and_then(join));
        let Some(desk) = left.desk else {
            open = open.saturating_sub(1);
            continue;
        };
        let rest = if left.refused == 0 {
            desk.core.panicked.fetch_add(1, Ordering::Relaxed);
            Duration::ZERO
        } else if desk.core.closed.load(Ordering::Acquire) {
            open = open.saturating_sub(1);
            desk.abandon();
            continue;
        } else {
            pause(left.refused)
        };
        let seat = Seat {
            worker: left.worker,
            desk: Some(desk),
            refused: left.refused,
            reports: Arc::clone(reports),
        };
        let due = began.elapsed().saturating_add(rest);
        resting.seats.push((due, seat));
    }
    reaper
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
