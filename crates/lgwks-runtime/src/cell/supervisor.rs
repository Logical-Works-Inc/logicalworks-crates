//! The host's supervisor: it starts the workers, replaces the dead and joins all
//! (ADR 0053 decision 5).
//!
//! A worker thread owns a [`Seat`], and the seat owns the [`Desk`]. A panic
//! unwinds the thread, which drops the seat, and that drop sends the desk here.
//! The supervisor joins the dead thread and seats a new one at the same desk, so
//! the tenants, the queue and the message in service are never lost. While the
//! host serves, no code of a tenant's runs on this thread, and nothing here
//! catches a panic. That includes the drop of a panic's payload: one that is not
//! text is dropped on a thread of its own ([`Reaper`]).
//!
//! A thread the system refuses comes back the same way, since the refused closure
//! drops its seat. It is tried again after a pause until the host closes, while
//! its jobs wait and a full mailbox answers `503`. A seat rests alone: the dead at
//! other desks are replaced meanwhile.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use super::Cell;
use super::mailbox::{Mailbox, PushRefused, Taken};
use super::worker::Desk;

#[cfg(test)]
mod sim_refused;

/// The pause after the first refused thread. It doubles with each refusal in a
/// row, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(5);

/// The longest pause between two tries at starting a thread; a close waits out at
/// most this much of one.
const LONGEST_PAUSE: Duration = Duration::from_millis(320);

/// The most payloads dropped at once. A drop that blocks holds one of these.
const MAX_REAPING: usize = 4;

/// Rounds of dropping at the close. A payload takes one more for each time its
/// drop panics with another, and one that never stops is given up on, as is one the
/// system gives no thread in any round.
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

/// Drops panics' payloads, each on a thread of its own, since the drop is the
/// tenant's code: it may block, or panic with another payload.
#[derive(Default)]
pub(super) struct Reaper {
    /// Payloads with no thread yet.
    waiting: VecDeque<Payload>,
    /// The threads dropping one, at most [`MAX_REAPING`].
    live: Vec<JoinHandle<()>>,
    /// What came out of drops that panicked, tried no further while the host
    /// serves.
    spent: Vec<Payload>,
}

impl Reaper {
    /// Take in `payload`, collect the threads that are done and start others.
    pub(super) fn reap(&mut self, payload: Option<Payload>) {
        self.waiting.extend(payload);
        let (done, live) = core::mem::take(&mut self.live)
            .into_iter()
            .partition(JoinHandle::is_finished);
        self.live = live;
        self.collect(done);
        while self.live.len() < MAX_REAPING {
            let Some(next) = self.waiting.pop_front() else {
                return;
            };
            // Shared, so a refused thread does not drop the payload here.
            let shared = Arc::new(Mutex::new(Some(next)));
            let theirs = Arc::clone(&shared);
            let started = Builder::new()
                .name("lgwks-cell-reap".to_owned())
                .spawn(move || {
                    let payload = take_payload(&theirs);
                    drop(payload);
                });
            match started {
                Ok(thread) => self.live.push(thread),
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "cell: a panic's payload waits for a thread");
                    self.waiting.extend(take_payload(&shared));
                    return;
                }
            }
        }
    }

    /// Join `threads`, keeping what any of them died with.
    fn collect(&mut self, threads: Vec<JoinHandle<()>>) {
        for thread in threads {
            self.spent.extend(join(thread));
        }
    }

    /// Drop everything, once the host has closed, still one payload to a thread:
    /// two drops that panic in one unwind would abort the process. What a drop
    /// panics with is dropped in the next round.
    pub(super) fn finish(mut self) {
        for _ in 0..LAST_ROUNDS {
            self.reap(None);
            while !self.live.is_empty() {
                let live = core::mem::take(&mut self.live);
                self.collect(live);
                self.reap(None);
            }
            self.waiting.extend(self.spent.drain(..));
            if self.waiting.is_empty() {
                return;
            }
        }
        lgwks_std::trace::warn!(
            left = self.waiting.len(),
            "cell: panic payloads could not be dropped on threads of their own"
        );
    }
}

/// Take the payload out of `shared`.
fn take_payload(shared: &Mutex<Option<Payload>>) -> Option<Payload> {
    match shared.lock() {
        Ok(mut payload) => payload.take(),
        Err(poisoned) => {
            lgwks_std::trace::warn!("cell: a payload's lock is poisoned");
            poisoned.into_inner().take()
        }
    }
}

/// Start the supervisor, and through it a worker for each of `desks`. Returns its
/// handle, and the first refusal when a worker could not start: the caller then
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
    replace_dead(&reports, threads).finish();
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
/// until every one is. Returns the reaper of what they died with.
fn replace_dead<C: Cell>(reports: &Reports<C>, mut threads: Vec<Option<JoinHandle<()>>>) -> Reaper {
    let mut reaper = Reaper::default();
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
