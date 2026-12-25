//! One answer per submission: the slot the worker completes and the future the
//! edge awaits.
//!
//! The slot is plain `std` synchronization — a mutex holding at most one
//! response and a waker for the async waiter, and a condvar for the blocking
//! one — so neither the host nor the edge names a driver. The worker sets the
//! response and wakes outside the lock; waiters never hold the lock across an
//! await. The first answer stands; a later one is dropped and logged.
//!
//! A slot also keeps its tenant's place in its shard until it is completed. An early
//! answer tells the client and leaves the place, for a refusal still on its way.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::CellError;
use crate::ecs::Response;

/// What a waiter left for the completing worker: how to reach it.
#[derive(Debug)]
struct ReplyInner {
    /// The answer, once the worker set it.
    settled: Option<Response>,
    /// Whether the slot was ever answered, so a taken answer is still settled.
    done: bool,
    /// Whether the slot was completed, so it keeps no place for its tenant any more.
    /// An early answer leaves it unset.
    released: bool,
    /// The async waiter to wake, if it polled pending.
    waker: Option<Waker>,
    /// The shard flag a completion no worker applied raises.
    watcher: Option<Arc<AtomicBool>>,
}

/// One answer, awaited by at most one submitter and completed by one worker.
///
/// Liveness rests on two host disciplines, both enforced where the host is
/// built: every submitted job is answered exactly once (the worker drains its
/// mailbox before it exits, and a job dropped unanswered answers `503` from
/// its own drop), and no holder runs user code while holding the slot lock
/// (so the lock cannot be poisoned by a tenant panic; a poison is still
/// typed, never recovered).
#[derive(Debug)]
pub(crate) struct ReplySlot {
    /// The answer and the waiter's waker, behind one lock.
    inner: Mutex<ReplyInner>,
    /// Rung on completion for the blocking waiter. Simulation-gated: the
    /// shipped edge awaits through [`PendingReply`].
    #[cfg(test)]
    bell: Condvar,
}

impl ReplyInner {
    /// Set `response` unless an answer was set before it, and give the waiter to wake.
    fn set(&mut self, response: Response) -> Option<Waker> {
        if self.done {
            lgwks_std::trace::debug!("cell: a second answer for one reply is dropped");
            return None;
        }
        self.settled = Some(response);
        self.done = true;
        self.waker.take()
    }
}

impl ReplySlot {
    /// An empty slot, awaiting its answer.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(ReplyInner {
                settled: None,
                done: false,
                released: false,
                waker: None,
                watcher: None,
            }),
            #[cfg(test)]
            bell: Condvar::new(),
        }
    }

    /// Lock the slot, mapping a poison to its typed refusal.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] when a previous holder panicked while holding
    /// the slot. No holder runs user code under the lock, so this names a
    /// bug in the host rather than a tenant.
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ReplyInner>, CellError> {
        match self.inner.lock() {
            Ok(guard) => Ok(guard),
            Err(_) => {
                lgwks_std::trace::debug!("cell: the reply slot lock is poisoned");
                Err(CellError::Poisoned { what: "reply slot" })
            }
        }
    }

    /// Whether the slot has its answer, an early one included.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        self.reads(|inner| inner.done)
    }

    /// Whether the slot was completed. Until then its tenant keeps its place.
    #[must_use]
    pub(crate) fn is_released(&self) -> bool {
        self.reads(|inner| inner.released)
    }

    /// What `flag` reads, or `false` when the slot cannot be read.
    fn reads(&self, flag: impl FnOnce(&ReplyInner) -> bool) -> bool {
        match self.lock() {
            Ok(guard) => flag(&guard),
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cell: an unreadable reply slot reads as unsettled");
                false
            }
        }
    }

    /// Raise `flag` when this slot is released by any completion but
    /// [`ReplySlot::complete_applied`], or at once when it already was.
    pub(crate) fn watch(&self, flag: &Arc<AtomicBool>) {
        match self.lock() {
            Ok(mut guard) if !guard.released => guard.watcher = Some(Arc::clone(flag)),
            Ok(_) => flag.store(true, Ordering::Release),
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cell: an unreadable reply slot raises its watcher");
                flag.store(true, Ordering::Release);
            }
        }
    }

    /// Set the answer and wake the waiter, unless one is already set, and keep the
    /// tenant's place: its handler has still to hear why. The message that tells it
    /// carries this slot, and completes it.
    pub(crate) fn answer_early(&self, response: Response) {
        let waker = match self.lock() {
            Ok(mut guard) => guard.set(response),
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cell: an early answer for an unreadable reply slot is dropped");
                return;
            }
        };
        self.wake(waker);
    }

    /// Set the answer and wake the waiter, unless one is already set. The
    /// slot's watcher, if any, is raised: no worker applied this answer.
    pub(crate) fn complete(&self, response: Response) {
        self.finish(response, true);
    }

    /// Set the answer a worker applied to the slot's own tenant, which the
    /// worker files itself, so the watcher is not raised.
    pub(crate) fn complete_applied(&self, response: Response) {
        self.finish(response, false);
    }

    /// Set the answer, wake the waiter and, when `raise`, the watcher.
    fn finish(&self, response: Response, raise: bool) {
        let (waker, watcher) = match self.lock() {
            Ok(mut guard) => {
                guard.released = true;
                (guard.set(response), guard.watcher.take())
            }
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cell: a completion for an unreadable reply slot is dropped");
                return;
            }
        };
        if let Some(flag) = watcher.filter(|_| raise) {
            flag.store(true, Ordering::Release);
        }
        self.wake(waker);
    }

    /// Wake whoever waits, outside the lock.
    fn wake(&self, waker: Option<Waker>) {
        if let Some(waker) = waker {
            waker.wake();
        }
        #[cfg(test)]
        self.bell.notify_all();
    }

    /// Take the answer if it arrived, leaving the slot empty.
    fn take(&self) -> Result<Option<Response>, CellError> {
        Ok(self.lock()?.settled.take())
    }

    /// Block until the answer arrives. Simulation-gated: the only waiter is
    /// the blocking answer.
    ///
    /// Waits on the completion itself; every submitted job is answered
    /// exactly once, so the wait ends on the answer.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] when the slot lock is poisoned.
    #[cfg(test)]
    pub(crate) fn wait_blocking(&self) -> Result<Response, CellError> {
        let mut guard = self.lock()?;
        loop {
            if let Some(response) = guard.settled.take() {
                return Ok(response);
            }
            guard = match self.bell.wait(guard) {
                Ok(woke) => woke,
                Err(_) => {
                    lgwks_std::trace::warn!("cell: the reply slot broke under a blocking waiter");
                    return Err(CellError::Poisoned { what: "reply slot" });
                }
            };
        }
    }

    /// [`ReplySlot::wait_blocking`], giving up after `limit` with `None`.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] when the slot lock is poisoned.
    #[cfg(test)]
    pub(crate) fn wait_within(
        &self,
        limit: std::time::Duration,
    ) -> Result<Option<Response>, CellError> {
        let guard = self.lock()?;
        match self
            .bell
            .wait_timeout_while(guard, limit, |inner| inner.settled.is_none())
        {
            Ok((mut guard, _timed_out)) => Ok(guard.settled.take()),
            Err(_) => {
                lgwks_std::trace::warn!("cell: the reply slot broke under a bounded waiter");
                Err(CellError::Poisoned { what: "reply slot" })
            }
        }
    }
}

impl fmt::Display for ReplySlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.is_settled() {
            true => f.write_str("a settled reply slot"),
            false => f.write_str("a reply slot awaiting its answer"),
        }
    }
}

/// The future the edge awaits for one submission's answer.
///
/// Dropping it cancels the wait; the worker still answers into the slot,
/// where a taken answer is simply never read.
#[derive(Debug)]
pub(crate) struct PendingReply {
    /// The slot the worker completes.
    slot: std::sync::Arc<ReplySlot>,
}

impl PendingReply {
    /// Await the answer held by `slot`.
    #[must_use]
    pub(crate) fn new(slot: std::sync::Arc<ReplySlot>) -> Self {
        Self { slot }
    }
}

impl Future for PendingReply {
    type Output = Result<Response, CellError>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        match self.slot.take() {
            Ok(Some(response)) => Poll::Ready(Ok(response)),
            Ok(None) => match self.slot.lock() {
                Ok(mut guard) => {
                    guard.waker = Some(context.waker().clone());
                    // A completion between the take and this store wakes the
                    // stored waker only if the worker saw it; re-check under
                    // the same lock so a completion cannot slip between.
                    match guard.settled.take() {
                        Some(response) => {
                            guard.waker = None;
                            Poll::Ready(Ok(response))
                        }
                        None => Poll::Pending,
                    }
                }
                Err(error) => Poll::Ready(Err(error)),
            },
            Err(error) => Poll::Ready(Err(error)),
        }
    }
}
