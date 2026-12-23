//! What a restart does with what it finds: hold, retire, retry, continue.

use lgwks_runtime::ecs::EcsError;
use lgwks_runtime::error::KernelError;
use lgwks_runtime::journal::EventKind;
use lgwks_runtime::spec::{Bot, EffectEvidence};

use crate::band_family::band_family;
use crate::sim::{self, Band, Sim};

use super::{Run, TestResult, answered};

/// A recovered unknown is held, not resent.
fn restart_holds(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        answered(sim, &run.never()?.tick());

        let mut second = run.never()?;
        match second.tick() {
            Err(EcsError::PendingTransition { .. }) => {}
            other => {
                let refusal = Err(format!(
                    "the first tick of a restart must hold the recovered attempt and say \
                 so; it returned {other:?}"
                )
                .into());
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "restart_holds: returning an error to the caller");
                return refusal;
            }
        }
        assert_eq!(
            run.entered(),
            1,
            "the restart held the attempt, so the body must not have run again"
        );
        sim.record("recovered-unknown-held");
        sim.trace
            .record_number("restart-entered", u64::from(run.entered()));
        sim.trace
            .record_number("restart-pending", second.pending().len());
        Ok(())
    })
}

/// A recovered attempt the journal says landed is retired, not resent.
fn restart_lands(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        run.lands()?.tick()?;
        assert_eq!(run.entered(), 1, "the first effect must have run once");

        let refused = run.lands()?.tick();
        assert!(
            !matches!(
                refused,
                Err(EcsError::Kernel(KernelError::EffectRefused { .. }))
            ),
            "a crash after the record of an effect landed must not make the run unable \
             to continue past that entry: {refused:?}"
        );
        assert_eq!(
            run.entered(),
            1,
            "the journal records the effect as landed, so nothing may send it again"
        );
        let mut second = run.lands()?;
        answered(sim, &second.tick());
        assert!(
            second.pending().is_empty(),
            "the entry is done for the generation its effect landed in: {:?}",
            second.pending()
        );
        sim.record("landed-attempt-retired");
        sim.trace
            .record_number("land-entered", u64::from(run.entered()));
        Ok(())
    })
}

/// Leave one attempt unknown, restart, and settle the recovered attempt with
/// `evidence` on the restarted bot, which is returned.
///
/// The common opening of both settlement families: they differ only in what the
/// evidence says and in what they then require of the restarted bot.
fn restart_and_settle(
    sim: &mut Sim,
    run: &Run,
    evidence: EffectEvidence,
) -> Result<Bot, Box<dyn std::error::Error>> {
    answered(sim, &run.never()?.tick());
    let key = run.first_key()?;

    let mut second = run.never()?;
    answered(sim, &second.tick());
    second.resolve_effect(&key, evidence)?;
    Ok(second)
}

/// Evidence that nothing landed makes the entry eligible again.
fn not_applied_retries(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut second = restart_and_settle(sim, &run, EffectEvidence::NotApplied)?;
        assert_eq!(
            run.kinds()?.last(),
            Some(&EventKind::OutcomeObserved),
            "settling a recovered attempt must write the fact down; a bot that only \
             dropped the key from its own list would come back with the same unknown"
        );

        let retried = second.tick();
        assert!(
            !matches!(
                retried,
                Err(EcsError::Kernel(KernelError::EffectRefused { .. }))
            ),
            "evidence that nothing was delivered makes the entry eligible again, and the \
             next attempt must not be refused as a repeat: {retried:?}"
        );
        assert_eq!(
            run.entered(),
            2,
            "the repaired attempt has to reach the effect, not stop at the record"
        );
        sim.record("not-applied-reopens");
        sim.trace
            .record_number("retry-events", run.recorded()?.len());
        Ok(())
    })
}

/// Evidence that it landed never re-opens the entry.
fn applied_never_retries(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut second = restart_and_settle(sim, &run, EffectEvidence::Applied)?;
        let after_settle = run.entered();

        let later = run
            .churn(sim, 4)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..later {
            answered(sim, &second.tick());
        }
        assert_eq!(run.entered(), after_settle, "a settled attempt ran again");
        sim.record("applied-never-reopens");
        sim.trace
            .record_number("applied-entered", u64::from(run.entered()));
        Ok(())
    })
}

/// A restart keeps the original key first, so recovery stays valid.
fn attempt_continues(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        answered(sim, &run.never()?.tick());
        let original = run.first_key()?;

        let mut second = run.never()?;
        answered(sim, &second.tick());
        second.resolve_effect(&original, EffectEvidence::NotApplied)?;
        answered(sim, &second.tick());

        let keys = run.distinct_keys()?;
        assert_eq!(
            keys.first().copied(),
            Some(original),
            "the first key must remain the first: a restart that renumbered history would \
             make every recovered key foreign"
        );
        sim.record("attempt-sequence-continues");
        sim.trace.record_number("attempt-keys", keys.len());
        Ok(())
    })
}

/// A held attempt does not re-enter the body on a later tick.
fn held_not_exhausted(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        answered(sim, &run.never()?.tick());

        let mut second = run.never()?;
        let held = second.tick();
        let before = run.entered();
        let later = run
            .churn(sim, 4)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..later {
            answered(sim, &second.tick());
        }
        assert_eq!(
            run.entered(),
            before,
            "a held attempt re-entered the body on a later tick, so it was not held"
        );
        sim.record("held-not-retried");
        sim.trace.record_number("held-entered", u64::from(before));
        sim.trace
            .record_number("held-tick-refused", u64::from(held.is_err()));
        sim.trace.record_number("held-later-ticks", later);
        Ok(())
    })
}

// ── The sweep ─────────────────────────────────────────────────────────────

band_family!(
    restart_holds_swept => restart_holds, 0..16;
    restart_lands_swept => restart_lands, 0..16;
    not_applied => not_applied_retries, 0..16;
    applied_never => applied_never_retries, 0..16;
    attempt_continues_swept => attempt_continues, 0..16;
    held_not_exhausted_swept => held_not_exhausted, 0..16;
);
