//! ADR 0111's descriptor raise against a modelled kernel (#1199): a soft
//! limit, a hard limit (or none), and a per-process ceiling past which
//! `setrlimit` answers `EINVAL`, as macOS's `kern.maxfilesperproc` does.

use super::{MAX_STEPS, Refusal, TARGET_WHEN_UNLIMITED, settle};
use crate::seeded::Seeded;

/// The first point on the gap-halving path from `target` toward `soft` that
/// the ceiling admits, or `soft` when none does within the step budget.
fn model(soft: u64, target: u64, ceiling: u64) -> u64 {
    let mut gap = target.saturating_sub(soft);
    for _ in 0..MAX_STEPS {
        let candidate = soft.saturating_add(gap);
        if candidate <= ceiling {
            return candidate;
        }
        gap /= 2;
    }
    soft
}

#[test]
/// Seeded soft, hard and ceiling: the raise lands where the model says, never
/// above the hard limit or the ceiling, never below the soft limit, and asks
/// the kernel at most `MAX_STEPS` times.
fn sim_open_files_settles_within_the_hard_limit() -> Result<(), Box<dyn std::error::Error>> {
    for seed in 0..4_096_u64 {
        let mut state = Seeded::from_seed(seed);
        let soft = 64_u64.saturating_add(state.below(20_000)?);
        let hard = match state.below(3)? {
            0 => None,
            _ => Some(soft.saturating_add(state.below(2_000_000)?)),
        };
        let ceiling = soft.saturating_add(state.below(3_000_000)?);
        let target = match hard {
            Some(limit) => limit,
            None => TARGET_WHEN_UNLIMITED,
        };
        let mut asked = 0_u32;
        let settled = settle(soft, hard, |candidate| {
            asked = asked.saturating_add(1);
            if hard.is_some_and(|limit| candidate > limit) {
                Err(Refusal::Other(std::io::Error::other(
                    "above the hard limit",
                )))
            } else if candidate > ceiling {
                Err(Refusal::TooHigh)
            } else {
                Ok(())
            }
        })?;
        assert_eq!(settled, model(soft, target, ceiling), "seed {seed}");
        assert!(
            settled >= soft && settled <= ceiling.max(soft),
            "seed {seed}: {settled}"
        );
        assert!(hard.is_none_or(|limit| settled <= limit), "seed {seed}");
        assert!(asked <= MAX_STEPS, "seed {seed}: asked {asked} times");
    }
    Ok(())
}

#[test]
/// A refusal other than `EINVAL` is the caller's to see, and nothing is retried.
fn a_refusal_other_than_too_high_is_returned() {
    let mut asked = 0_u32;
    let settled = settle(256, Some(65_536), |_candidate| {
        asked = asked.saturating_add(1);
        Err(Refusal::Other(std::io::Error::from(
            std::io::ErrorKind::PermissionDenied,
        )))
    });
    assert!(settled.is_err());
    assert_eq!(asked, 1);
}

#[test]
/// A soft limit already at the target asks the kernel nothing.
fn a_limit_already_raised_is_left_alone() -> std::io::Result<()> {
    let mut asked = 0_u32;
    let settled = settle(65_536, Some(65_536), |_candidate| {
        asked = asked.saturating_add(1);
        Ok(())
    })?;
    assert_eq!(settled, 65_536);
    assert_eq!(asked, 0);
    Ok(())
}
