//! The host's supervisor: it starts the workers, replaces the dead and joins all
//! (ADR 0053 decision 5).
//!
//! A worker thread owns a [`Seat`], and the seat owns the [`Desk`]. A panic
//! unwinds the thread, which drops the seat, and that drop sends the desk here.
//! The supervisor joins the dead thread and seats a new one at the same desk, so
//! the tenants, the queue and the message in service are never lost. While the
//! host serves, no code of a tenant's runs on this thread, and nothing here
//! catches a panic.
//!
//! A thread the system refuses comes back the same way, since the refused closure
//! drops its seat. It is tried again after a pause until the host closes, while
//! its jobs wait and a full mailbox answers `503`.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use super::Cell;
use super::mailbox::{Mailbox, PushRefused};
use super::worker::Desk;

#[cfg(test)]
mod sim_refused;

/// The pause after the first refused thread. It doubles with each refusal in a
/// row, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(5);

/// The longest pause between two tries at starting a thread; a close waits out at
/// most this much of one.
const LONGEST_PAUSE: Duration = Duration::from_millis(320);

/// What a panic carried. Its drop may be the tenant's own code.
type Payload = Box<dyn Any + Send>;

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
    /// What the last worker's panic carried, for this one to drop.
    remains: Option<Payload>,
}

impl<C: Cell> Seat<C> {
    /// Serve the desk until its mailbox is closed and drained.
    fn serve(mut self) {
        self.refused = 0;
        // First, and here: if this drop panics, it ends a worker like any other.
        drop(self.remains.take());
        if let Some(desk) = self.desk.as_mut() {
            desk.serve();
        }
        // Finished, not dead: the tenants go here, with this thread.
        drop(self.desk.take());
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
            remains: None,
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
    let remains = replace_dead(&reports, threads);
    // Last, with every thread joined: a drop here may panic.
    drop(remains);
}

/// Join each worker that leaves and seat another at a desk not yet finished,
/// until every one is. Returns what the workers that died while finishing
/// carried.
fn replace_dead<C: Cell>(
    reports: &Reports<C>,
    mut threads: Vec<Option<JoinHandle<()>>>,
) -> Vec<Payload> {
    let mut unclaimed = Vec::new();
    let mut open = threads.len();
    while open > 0 {
        let left = match reports.take_one() {
            Ok(Some(left)) => left,
            Ok(None) => return unclaimed,
            Err(error) => {
                lgwks_std::trace::warn!(%error, "cell: the supervisor stops on a broken queue");
                return unclaimed;
            }
        };
        let place = threads.get_mut(left.worker);
        let remains = place.and_then(Option::take).and_then(join);
        let Some(desk) = left.desk else {
            open = open.saturating_sub(1);
            unclaimed.extend(remains);
            continue;
        };
        if left.refused == 0 {
            desk.core.panicked.fetch_add(1, Ordering::Relaxed);
        } else if desk.core.closed.load(Ordering::Acquire) {
            open = open.saturating_sub(1);
            desk.abandon();
            continue;
        } else {
            // Woken early, it only tries early.
            std::thread::park_timeout(pause(left.refused));
        }
        let hired = hire(Seat {
            worker: left.worker,
            desk: Some(desk),
            refused: left.refused,
            reports: Arc::clone(reports),
            remains,
        });
        if let (Ok(thread), Some(place)) = (hired, threads.get_mut(left.worker)) {
            *place = Some(thread);
        }
    }
    unclaimed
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

/// Join `thread`; what its panic carried, logged, when one ended it.
fn join(thread: JoinHandle<()>) -> Option<Payload> {
    let payload = thread.join().err()?;
    let text = match payload.downcast_ref::<String>() {
        Some(text) => text.as_str(),
        None => match payload.downcast_ref::<&'static str>() {
            Some(text) => text,
            None => "a panic with no text",
        },
    };
    lgwks_std::trace::warn!(panic = text, "cell: a worker died");
    Some(payload)
}
