//! Simulations of a system that will not start a thread (#1006).
//!
//! The fool is the thread limit: the start is refused, and the closure with the
//! desk in it is dropped. The oracle is the submitter: each hears one answer, a
//! `200` from the worker that starts in the end, or a `503` once the host closes
//! with nobody to serve it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::{LONGEST_PAUSE, Payload, Reaper, Resting, Seat, pause, replace_dead};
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
    let reaper = replace_dead(&reports, vec![None]);
    if !(reaper.waiting.is_empty() && reaper.spent.is_empty())
        || Arc::strong_count(&bench.core) != 1
        || bench.core.panicked.load(Ordering::Relaxed) != 0
    {
        return broke("a desk was left, or a refusal was counted as a crash");
    }
    Ok(waiting.wait_blocking()?.status())
}

#[test]
fn a_refused_thread_is_tried_again_and_its_queue_is_served() -> Result<(), SimFailed> {
    match refused_once(false)? {
        200 => Ok(()),
        _ => broke("the queued job was not served by the later thread"),
    }
}

#[test]
fn a_refused_thread_on_a_closed_host_answers_its_queue_503() -> Result<(), SimFailed> {
    match refused_once(true)? {
        503 => Ok(()),
        _ => broke("the queued job of a closed host was not answered 503"),
    }
}

#[test]
fn the_pause_grows_and_stays_bounded() {
    let pauses: Vec<Duration> = (1..=8).map(pause).collect();
    assert!(pauses.is_sorted(), "a pause shrank: {pauses:?}");
    assert_eq!(pause(1), Duration::from_millis(5));
    assert_eq!(pause(u32::MAX), LONGEST_PAUSE);
}

/// Catches a refused seat that holds up the replacement of another desk's dead worker:
/// the dead one's seat is due at once, whichever came first.
#[test]
fn a_seat_that_rests_holds_up_no_other() {
    let at = Duration::from_millis;
    let mut resting = Resting { seats: Vec::new() };
    assert_eq!(resting.patience(at(0)), None, "nothing rests");
    resting
        .seats
        .extend([(at(320), "refused"), (at(10), "dead"), (at(15), "tried")]);
    assert_eq!(resting.patience(at(4)), Some(at(6)));
    assert_eq!(resting.due(at(9)), None, "none before its time");
    assert_eq!(resting.due(at(10)), Some("dead"));
    assert_eq!(
        (resting.due(at(10)), resting.patience(at(10))),
        (None, Some(at(5)))
    );
    assert_eq!(resting.due(at(900)), Some("refused"));
    assert_eq!(
        resting.patience(at(900)),
        Some(Duration::ZERO),
        "one is overdue"
    );
    assert_eq!(
        (resting.due(at(900)), resting.due(at(900))),
        (Some("tried"), None)
    );
}

/// A payload whose drop always panics, even while another panic unwinds.
struct Loud(Arc<AtomicU64>);

impl Drop for Loud {
    fn drop(&mut self) {
        let before = self.0.fetch_add(1, Ordering::Relaxed);
        assert_eq!(before, u64::MAX, "a payload's drop panics");
    }
}

/// Payloads still queued as the host closes are dropped one to a thread, so two
/// that panic are two dead threads and not an aborted process.
#[test]
fn payloads_left_at_the_close_never_share_an_unwind() {
    let dropped = Arc::new(AtomicU64::new(0));
    let mut reaper = Reaper::default();
    for _ in 0..12 {
        let payload: Payload = Box::new(Loud(Arc::clone(&dropped)));
        reaper.waiting.push_back(payload);
        let spent: Payload = Box::new(Loud(Arc::clone(&dropped)));
        reaper.spent.push(spent);
    }
    reaper.finish();
    assert_eq!(dropped.load(Ordering::Relaxed), 24, "a payload was missed");
}
