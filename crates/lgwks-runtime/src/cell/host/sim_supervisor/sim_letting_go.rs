//! Simulations of what a supervised host lets go of: a panic's payload, whose own
//! drop may panic, and the host itself, whose last handle one of its workers holds.

use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Act, Counter, Msg, SimFailed, agree, broke};
use crate::cell::host::CellHost;
use crate::cell::supervisor::Reaper;
use crate::cell::{Delivery, DynHost, EffectRunner, Outbox, ReplySlot};

/// How long a simulation waits for something that must happen. One that passes
/// never waits this long.
const SAFETY: Duration = Duration::from_secs(20);

/// Tell the test that something happened.
fn tell(test: &SyncSender<()>) {
    if test.try_send(()).is_err() {
        lgwks_std::trace::warn!("sim_supervisor: the test left");
    }
}

/// A panic's payload: it tells the test as it is freed, and then its drop may panic.
struct Freed {
    /// Told of the drop.
    test: SyncSender<()>,
    /// Whether the drop panics.
    panics: bool,
}

impl Drop for Freed {
    fn drop(&mut self) {
        tell(&self.test);
        assert!(!self.panics, "a payload's drop panics");
    }
}

/// Every payload that is not text is freed while the host serves, each on a thread of its
/// own, so one whose drop panics does not reach the supervisor or keep another waiting.
#[test]
fn a_payload_is_freed_while_the_host_serves() -> Result<(), SimFailed> {
    let (test, freed) = sync_channel(50);
    let mut reaper = Reaper::default();
    for at in 0..50_u8 {
        let test = test.clone();
        let panics = at.is_multiple_of(5);
        reaper.reap(Some(Box::new(Freed { test, panics })));
    }
    let (turn, mut left, mut turns) = (Duration::from_millis(1), 50_u8, 0_u16);
    while left > 0 {
        reaper.reap(None);
        match freed.recv_timeout(turn) {
            Ok(()) => left = left.saturating_sub(1),
            Err(kept) if turns == 20_000 => return Err(SimFailed::Waited(kept)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                turns = turns.saturating_add(1);
            }
        }
    }
    reaper.finish();
    Ok(())
}

/// A runner that takes the host's last handle and drops it on the worker.
struct LastHandle {
    /// The handle, put here once the host has started.
    host: Mutex<Option<CellHost<Counter>>>,
    /// Told once the drop has returned.
    left: SyncSender<()>,
    /// Told once the runner is closed.
    closed: SyncSender<()>,
}

impl EffectRunner for LastHandle {
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        while outbox.next().is_some() {}
        let last = match self.host.lock() {
            Ok(mut host) => host.take(),
            Err(broken) => broken.into_inner().take(),
        };
        drop(last);
        tell(&self.left);
        outbox.delivery()
    }

    fn close(&self) {
        tell(&self.closed);
    }
}

/// A worker that drops the last handle of its own host does not wait on itself.
#[test]
fn a_host_dropped_on_its_own_worker_returns_and_still_closes() -> Result<(), SimFailed> {
    let (left, gone) = sync_channel(1);
    let (closed, closing) = sync_channel(1);
    let runner = Arc::new(LastHandle {
        host: Mutex::new(None),
        left,
        closed,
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
    closing.recv_timeout(SAFETY).map_err(SimFailed::Waited)
}
