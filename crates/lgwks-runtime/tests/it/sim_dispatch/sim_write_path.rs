//! What the dispatch writes, and when: write-ahead, outcome, ladder, isolation
//! and crash-loop families.

use std::cell::RefCell;
use std::rc::Rc;

use lgwks_runtime::journal::EventKind;

use crate::band_family::band_family;
use crate::sim::{self, Band};

use super::{Run, TestResult, answered};

/// The intent and the prepared dispatch are committed before the effect body
/// runs.
///
/// Asserted from inside the action, because that is the only vantage point
/// from which "before the handoff" means anything: a journal written after the
/// effect returned would satisfy an after-the-tick assertion just as well, and
/// would be no record of the crash this exists to survive.
fn write_ahead(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let seen = Rc::new(RefCell::new(None));

        let fired = run.notes(&seen)?.tick()?;
        assert_eq!(fired, 1, "the one chain must dispatch its one action");

        let at_handoff = seen
            .borrow()
            .clone()
            .ok_or("the action never ran, so the write-ahead claim was never measured")?;
        assert_eq!(
            at_handoff.as_slice(),
            [EventKind::IntentAdmitted, EventKind::DispatchPrepared],
            "at the instant the effect ran the journal must already hold the intent and \
             the prepared dispatch, and nothing else"
        );
        // The observation is the proof the body ran, so no counter is needed:
        // the rig's snapshotting action has no entry counter to read, and
        // inventing one here would be a second instrument measuring the same
        // fact with its own failure mode.
        sim.record("write-ahead-holds");
        sim.trace
            .record_number("write-ahead-kinds", at_handoff.len());
        Ok(())
    })
}

/// The outcome is committed after the effect, and only once.
fn outcome_after(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        run.lands()?.tick()?;

        assert_eq!(
            run.kinds()?.last(),
            Some(&EventKind::OutcomeObserved),
            "a settled dispatch must end on its recorded outcome"
        );
        assert_eq!(
            run.count(EventKind::OutcomeObserved)?,
            1,
            "one attempt settles once"
        );
        sim.record("outcome-recorded-last");
        sim.trace
            .record_number("outcome-events", run.recorded()?.len());
        Ok(())
    })
}

/// Every prepared dispatch is closed by a recorded outcome.
fn ladder_once(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.lands()?;
        let ticks = run
            .churn(sim, 4)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..ticks {
            answered(sim, &bot.tick());
        }

        let prepared = run.count(EventKind::DispatchPrepared)?;
        let outcomes = run.count(EventKind::OutcomeObserved)?;
        assert_eq!(
            prepared, outcomes,
            "a prepared dispatch with no recorded outcome is a ladder that stopped halfway"
        );
        sim.record("ladder-closed");
        sim.trace.record_number("ladder-prepared", prepared);
        sim.trace.record_number("ladder-outcomes", outcomes);
        sim.trace.record_number("ladder-ticks", ticks);
        Ok(())
    })
}

/// A fresh store starts empty and records only its own attempt.
fn store_isolation(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let first = Run::new();
        let second = Run::new();
        first.lands()?.tick()?;
        let first_events = first.recorded()?.len();
        assert_eq!(
            second.recorded()?.len(),
            0,
            "a fresh store must start empty: it inherited another controller's record"
        );

        second.lands()?.tick()?;
        assert_eq!(
            second.recorded()?.len(),
            first_events,
            "the second store did not record its own attempt"
        );
        assert_eq!(
            first.recorded()?.len(),
            first_events,
            "the second controller disturbed the first store's record"
        );
        sim.record("stores-isolated");
        sim.trace.record_number("isolation-first", first_events);
        sim.trace
            .record_number("isolation-second", second.recorded()?.len());
        Ok(())
    })
}

/// Many restarts of a landed effect converge on one outcome.
fn crash_loop(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let cycles = run
            .churn(sim, 8)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..cycles {
            answered(sim, &run.lands()?.tick());
        }
        let outcomes = run.count(EventKind::OutcomeObserved)?;
        assert_eq!(
            outcomes, 1,
            "{cycles} restarts of a landed effect produced {outcomes} outcomes; a retry \
             loop that re-sends what already landed is the duplicate this is about"
        );
        sim.record("crash-loop-converges");
        sim.trace.record_number("crash-cycles", cycles);
        Ok(())
    })
}

// ── The sweep ─────────────────────────────────────────────────────────────

band_family!(
    write_ahead_swept => write_ahead, 0..16;
    outcome_after_swept => outcome_after, 0..16;
    ladder_once_swept => ladder_once, 0..16;
    store_isolation_swept => store_isolation, 0..16;
    crash_loop_swept => crash_loop, 0..16;
);
