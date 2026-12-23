//! What settling and ticking again may change: pending reports, journaled
//! settlements, idempotence, and surviving unknowns.

use lgwks_runtime::journal::EventKind;
use lgwks_runtime::spec::EffectEvidence;

use crate::band_family::band_family;
use crate::sim::{self, Band};

use super::{Run, TestResult, answered};

/// A pending report names the key the caller settles by.
fn pending_names_key(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.never()?;
        answered(sim, &bot.tick());
        let action = format!("{:?}", run.first_key()?.action());

        let pending = bot.pending();
        if pending.is_empty() {
            sim.record("nothing-outstanding");
            sim.trace.record_number("pending-none", 0);
            return Ok(());
        }
        for work in &pending {
            let named = format!("{work:?}");
            assert!(
                named.contains(&action) || named.contains("UnsettledByRecovery"),
                "a pending report must name the key the caller settles by: {named}"
            );
        }
        sim.record("pending-names-key");
        sim.trace.record_number("pending", pending.len());
        Ok(())
    })
}

/// Settling writes the fact down before acknowledging it.
fn settlement_journaled(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.never()?;
        answered(sim, &bot.tick());
        let before = run.recorded()?.len();

        bot.resolve_effect(&run.first_key()?, EffectEvidence::NotApplied)?;
        let after = run.recorded()?.len();
        assert!(
            after > before,
            "settling acknowledged a fact it never wrote down, so a restart would come \
             back with the same unknown it just cleared"
        );
        sim.record("settlement-journaled");
        sim.trace.record_number("settle-before", before);
        sim.trace.record_number("settle-after", after);
        Ok(())
    })
}

/// Settling again does not append again.
fn settle_is_idempotent(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.never()?;
        answered(sim, &bot.tick());
        let key = run.first_key()?;

        bot.resolve_effect(&key, EffectEvidence::NotApplied)?;
        let after_first = run.recorded()?.len();
        let repeats = run
            .churn(sim, 4)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..repeats {
            answered(sim, &bot.resolve_effect(&key, EffectEvidence::NotApplied));
        }
        assert_eq!(
            run.recorded()?.len(),
            after_first,
            "settling the same key again appended another outcome"
        );
        sim.record("settle-idempotent");
        sim.trace.record_number("idempotent-events", after_first);
        sim.trace.record_number("idempotent-repeats", repeats);
        Ok(())
    })
}

/// Further ticks do not resolve a recovered unknown by omission.
fn unknown_survives(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.never()?;
        answered(sim, &bot.tick());
        let key = run.first_key()?;
        let before = run.recorded()?.len();
        let later = run
            .churn(sim, 4)
            .ok_or("a churn count this host cannot address")?;

        for _ in 0..later {
            answered(sim, &bot.tick());
        }
        assert_eq!(
            run.recorded()?.len(),
            before,
            "ticking a bot with an unresolved effect appended to the record"
        );
        assert!(
            bot.resolve_effect(&key, EffectEvidence::Applied).is_ok(),
            "a recovered unknown must still be settleable after further ticks"
        );
        sim.record("unknown-survives-ticks");
        sim.trace
            .record_number("survive-events", run.recorded()?.len());
        sim.trace.record_number("survive-ticks", later);
        Ok(())
    })
}

/// Repeated ticks and settles never duplicate an outcome.
fn repeat_settle_safe(band: Band) -> TestResult {
    sim::assert_replays(band, |sim| {
        let run = Run::new();
        let mut bot = run.never()?;
        answered(sim, &bot.tick());
        let key = run.first_key()?;
        let evidence = if sim.rng().chance(500) {
            EffectEvidence::NotApplied
        } else {
            EffectEvidence::Applied
        };
        bot.resolve_effect(&key, evidence)?;
        let settled = run.count(EventKind::OutcomeObserved)?;

        let churn = run
            .churn(sim, 8)
            .ok_or("a churn count this host cannot address")?;
        for _ in 0..churn {
            answered(sim, &bot.tick());
            answered(sim, &bot.resolve_effect(&key, evidence));
        }
        assert_eq!(
            run.count(EventKind::OutcomeObserved)?,
            settled,
            "churning ticks and settles after a settlement duplicated the outcome"
        );
        sim.record("repeat-churn-safe");
        sim.trace.record_number("churn-rounds", churn);
        sim.trace.record_number("churn-outcomes", settled);
        Ok(())
    })
}

// ── The sweep ─────────────────────────────────────────────────────────────

band_family!(
    pending_names_key_swept => pending_names_key, 0..16;
    settlement_journaled_swept => settlement_journaled, 0..16;
    settle_idempotent => settle_is_idempotent, 0..16;
    unknown_survives_swept => unknown_survives, 0..16;
    repeat_settle => repeat_settle_safe, 0..16;
);
