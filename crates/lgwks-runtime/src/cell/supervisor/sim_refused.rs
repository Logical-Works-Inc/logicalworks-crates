//! Simulations of a system that will not start a thread (#1006).
//!
//! The fool is the thread limit: the start is refused, and the closure with the
//! desk in it is dropped. The oracle is the submitter: each hears one answer, a
//! `200` from the worker that starts in the end, or a `503` once the host closes
//! with nobody to serve it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::{LONGEST_PAUSE, Payload, Reaper, Seat, pause, replace_dead};
use crate::cell::Mailbox;
use crate::cell::host::sim_supervisor::{Act, Bench, SimFailed, broke};

/// A seat whose last thread was refused, with one job waiting, handed back the
/// way the refused closure does it. Returns the status the job hears.
fn refused_once(closed: bool) -> Result<u16, SimFailed> {
    let bench = Bench::new();
    let waiting = bench.post("waits", Act::Bump)?;
    let reports = Arc::new(Mailbox::new(1));
    drop(Seat {
        worker: 0,
        desk: Some(bench.desk()),
        refused: 1,
        reports: Arc::clone(&reports),
    });
    if closed {
        bench.core.closed.store(true, Ordering::Release);
    }
    // A worker that starts leaves once its closed mailbox is drained.
    bench.mailbox.close();
    let reaper = replace_dead(&reports, vec![None], Reaper::new(), pause);
    if !reaper.spent.is_empty()
        || Arc::strong_count(&bench.core) != 1
        || bench.core.panicked.load(Ordering::Relaxed) != 0
    {
        return broke("a desk was left, or a refusal was counted as a crash");
    }
    Ok(waiting.wait_blocking()?.status())
}

/// The later thread serves the queue, and a closed host answers it `503`.
#[test]
fn a_refused_thread_is_tried_again_until_the_host_closes() -> Result<(), SimFailed> {
    for (closed, status) in [(false, 200), (true, 503)] {
        assert_eq!(refused_once(closed)?, status, "closed: {closed}");
    }
    Ok(())
}

#[test]
fn the_pause_grows_and_stays_bounded() {
    let pauses: Vec<Duration> = (1..=8).map(pause).collect();
    assert!(pauses.is_sorted(), "a pause shrank: {pauses:?}");
    assert_eq!(pause(1), Duration::from_millis(5));
    assert_eq!(pause(u32::MAX), LONGEST_PAUSE);
}

/// A payload whose drop always panics, even while another panic unwinds.
struct Loud(Arc<AtomicU64>);

impl Drop for Loud {
    fn drop(&mut self) {
        let before = self.0.fetch_add(1, Ordering::Relaxed);
        assert_eq!(before, u64::MAX, "a payload's drop panics");
    }
}

/// Catches a payload that needs a new thread, which the system may refuse: each is freed
/// on the one that started before it.
#[test]
fn a_payload_is_freed_by_the_thread_that_is_there() -> std::io::Result<()> {
    let (told, freed) = std::sync::mpsc::sync_channel(3);
    let mut reaper = Reaper::new();
    reaper.hire()?;
    let there = reaper.thread.as_ref().map(|thread| thread.thread().id());
    for _ in 0..3 {
        reaper.reap(Some(Box::new(Told(told.clone()))));
    }
    reaper.finish();
    let by: Vec<_> = freed.try_iter().map(Some).collect();
    assert_eq!(
        by, [there; 3],
        "a payload was freed elsewhere, or not at all"
    );
    Ok(())
}

/// A payload that says which thread freed it.
struct Told(std::sync::mpsc::SyncSender<std::thread::ThreadId>);

impl Drop for Told {
    fn drop(&mut self) {
        if self.0.try_send(std::thread::current().id()).is_err() {
            lgwks_std::trace::warn!("sim_refused: the test left");
        }
    }
}

/// Payloads still queued as the host closes are dropped one to a thread, so two
/// that panic are two dead threads and not an aborted process.
#[test]
fn payloads_left_at_the_close_never_share_an_unwind() {
    let dropped = Arc::new(AtomicU64::new(0));
    let mut reaper = Reaper::new();
    for _ in 0..12 {
        let payload: Payload = Box::new(Loud(Arc::clone(&dropped)));
        reaper.queue(payload);
        let spent: Payload = Box::new(Loud(Arc::clone(&dropped)));
        reaper.spent.push(spent);
    }
    reaper.finish();
    assert_eq!(dropped.load(Ordering::Relaxed), 24, "a payload was missed");
}
