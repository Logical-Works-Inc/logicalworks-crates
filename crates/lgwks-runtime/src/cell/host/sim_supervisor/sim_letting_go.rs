//! Simulations of a supervised host let go of by one of its own workers, which holds
//! its last handle.

use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Act, Counter, Msg, SimFailed, agree, broke};
use crate::cell::host::CellHost;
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
