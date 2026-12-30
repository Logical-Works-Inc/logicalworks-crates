//! Simulations of a system that will not start a thread (#1006).
//!
//! The fool is the thread limit: the start is refused, and the closure with the
//! desk in it is dropped. The oracle is the submitter: each hears one answer, a
//! `200` from the worker that starts in the end, or a `503` once the host closes
//! with nobody to serve it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

use super::{LAST_TRIES, LONGEST_PAUSE, Payload, Seat, pause, replace_dead};
use crate::cell::Mailbox;
use crate::cell::host::sim_supervisor::{Act, Bench, Counter, SimFailed, broke};
use crate::cell::mailbox::Taken;

/// A seat refused `refused` threads in a row, with one job waiting, handed back the
/// way the refused closure does it. Returns the status the job hears.
fn refused_for(refused: u32, closed: bool) -> Result<u16, SimFailed> {
    let bench = Bench::new();
    let waiting = bench.post("waits", Act::Bump)?;
    let reports = Arc::new(Mailbox::new(1));
    drop(Seat {
        worker: 0,
        desk: Some(bench.desk()),
        spent: None,
        refused,
        reports: Arc::clone(&reports),
    });
    if closed {
        bench.core.closed.store(true, Ordering::Release);
    }
    // A worker that starts leaves once its closed mailbox is drained.
    bench.mailbox.close();
    let unfreed = replace_dead(&reports, vec![None], pause);
    if !unfreed.is_empty()
        || Arc::strong_count(&bench.core) != 1
        || bench.core.panicked.load(Ordering::Relaxed) != 0
    {
        return broke("a desk was left, or a refusal was counted as a crash");
    }
    Ok(waiting.wait_blocking()?.status())
}

/// The later thread serves the queue. A closed host tries as well, and answers `503` once
/// the last try is spent.
#[test]
fn a_refused_thread_is_tried_again_and_a_close_gives_up_in_the_end() -> Result<(), SimFailed> {
    for (refused, closed, status) in [
        (LAST_TRIES, false, 200),
        (1, true, 200),
        (LAST_TRIES, true, 503),
    ] {
        let heard = refused_for(refused, closed)?;
        assert_eq!(heard, status, "refused: {refused}, closed: {closed}");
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

/// Catches a payload freed late, twice, never, or two in one unwind, which would abort:
/// at desks that serve on, at desks of a closed host, and at finished ones. Every drop
/// panics, so each costs the thread that ran it, no job, and no second crash.
#[test]
fn every_seat_frees_what_its_last_panic_carried() -> Result<(), SimFailed> {
    for (refused, closed, crashes) in [(0, false, 1), (0, true, 1), (1, true, 0)] {
        let dropped = Arc::new(AtomicU64::new(0));
        let reports = Arc::new(Mailbox::new(12));
        let mut desks = Vec::new();
        for worker in 0..12_usize {
            let bench = Bench::new();
            let finished = worker.is_multiple_of(3);
            let mut waiting = None;
            if !finished {
                waiting = Some(bench.post("waits", Act::Bump)?);
            }
            bench.core.closed.store(closed, Ordering::Release);
            bench.mailbox.close();
            drop(Seat {
                worker,
                desk: (!finished).then(|| bench.desk()),
                spent: Some(Box::new(Loud(Arc::clone(&dropped)))),
                refused,
                reports: Arc::clone(&reports),
            });
            desks.push((bench, waiting));
        }
        let threads = (0..12).map(|_| None).collect();
        let unfreed = replace_dead(&reports, threads, pause);
        if !unfreed.is_empty() || dropped.load(Ordering::Relaxed) != 12 {
            return broke("a payload was kept, or freed twice");
        }
        for (bench, waiting) in desks {
            let Some(job) = waiting else { continue };
            if job.wait_blocking()?.status() != 200
                || bench.core.panicked.load(Ordering::Relaxed) != crashes
            {
                return broke("a job lost its answer to a payload, or a crash was miscounted");
            }
        }
    }
    Ok(())
}

/// Catches a close that tries for ever: once the system has refused its last thread, the
/// payload goes back to the caller unfreed.
#[test]
fn a_close_gives_up_on_a_payload_no_thread_will_free() {
    let dropped = Arc::new(AtomicU64::new(0));
    let reports = Arc::new(Mailbox::new(1));
    let spent: Payload = Box::new(Loud(Arc::clone(&dropped)));
    drop(Seat::<Counter> {
        worker: 0,
        desk: None,
        spent: Some(spent),
        refused: LAST_TRIES,
        reports: Arc::clone(&reports),
    });
    let unfreed = replace_dead(&reports, vec![None], pause);
    assert_eq!((unfreed.len(), dropped.load(Ordering::Relaxed)), (1, 0));
    // Freed as text is: its own drop would panic here.
    dropped.store(u64::MAX, Ordering::Relaxed);
}

/// A payload that waits for its neighbour's before its drop returns.
struct Slow {
    /// Told once the neighbour's payload is freed.
    neighbour: Arc<Mailbox<()>>,
    /// Told whether that came while this one was still being freed.
    test: SyncSender<bool>,
}

impl Drop for Slow {
    fn drop(&mut self) {
        let heard = self.neighbour.take_within(Some(Duration::from_secs(20)));
        let met = matches!(heard, Ok(Taken::Job((), _full)));
        if self.test.try_send(met).is_err() {
            lgwks_std::trace::warn!("sim_refused: the test left");
        }
    }
}

/// Catches a payload that waits behind another desk's: while the host serves, one whose
/// drop blocks holds up no neighbour's.
#[test]
fn a_payload_whose_drop_blocks_holds_up_no_other_desk() -> Result<(), SimFailed> {
    let neighbour = Arc::new(Mailbox::new(1));
    let free = Arc::clone(&neighbour);
    let (test, met) = sync_channel(1);
    let payloads: [Payload; 2] = [Box::new(Slow { neighbour, test }), Box::new(Told(free))];
    let benches = [Bench::new(), Bench::new()];
    let reports = Arc::new(Mailbox::new(2));
    for ((worker, bench), spent) in benches.iter().enumerate().zip(payloads) {
        drop(Seat {
            worker,
            desk: Some(bench.desk()),
            spent: Some(spent),
            refused: 0,
            reports: Arc::clone(&reports),
        });
    }
    std::thread::scope(|scope| {
        scope.spawn(|| replace_dead(&reports, vec![None, None], pause));
        let met = met.recv();
        for bench in &benches {
            bench.mailbox.close();
        }
        match met {
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => broke("a blocked payload held up its neighbour's"),
        }
    })
}

/// A payload that tells as it is freed.
struct Told(Arc<Mailbox<()>>);

impl Drop for Told {
    fn drop(&mut self) {
        if self.0.try_push(()).is_err() {
            lgwks_std::trace::warn!("sim_refused: nobody waits for this payload");
        }
    }
}
