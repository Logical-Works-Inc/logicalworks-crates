//! The derived and the explicit body cost: every ceiling the sweep declares lands at its
//! target, and a pinned cost wins outright.

use super::SWEEP_BOUNDS;

/// One way the body-cost derivation misses its target. The test returns it, so a failure
/// prints the case and its numbers.
enum BodyError {
    /// The rounding went the wrong way: the ceiling is under more load than the ladder's
    /// middle rung expects.
    AboveTarget {
        bound: usize,
        body: u64,
        target: u64,
        capacity: u64,
    },
    /// A tenth of the load is missing, so the ladder's knee rung is below the ceiling's knee.
    BelowTarget {
        bound: usize,
        body: u64,
        target: u64,
        capacity: u64,
    },
    /// The ladder does not increase rung by rung.
    LadderNotIncreasing {
        bound: usize,
        target: u64,
        ladder: Vec<u64>,
    },
    /// The ladder has no rung at all.
    LadderEmpty { bound: usize },
    /// The ladder stops below four times the capacity, so its knee is its end.
    LadderShort {
        bound: usize,
        target: u64,
        top: u64,
        capacity: u64,
    },
    /// The declared capacity is above what the generator can offer.
    AboveGenerator {
        bound: usize,
        target: u64,
        capacity: u64,
    },
    /// An explicit `--body-micros` did not win.
    OverrideIgnored {
        bound: usize,
        pinned: u64,
        derived: u64,
    },
    /// The derived body is not the least cost that keeps the ceiling at its target.
    NotLeastCost { bound: usize, body: u64 },
}

impl std::fmt::Debug for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::AboveTarget {
                bound,
                body,
                target,
                capacity,
            } => write!(
                f,
                "bound {bound} derived a {body}us body at a target of {target}/s and declares \
                 {capacity}/s: the rounding went the wrong way"
            ),
            Self::BelowTarget {
                bound,
                body,
                target,
                capacity,
            } => write!(
                f,
                "bound {bound} derived a {body}us body at a target of {target}/s and declares \
                 only {capacity}/s: a tenth of the load is missing"
            ),
            Self::LadderNotIncreasing {
                bound,
                target,
                ref ladder,
            } => write!(
                f,
                "bound {bound} at a {target}/s target produced a non-increasing ladder {ladder:?}"
            ),
            Self::LadderEmpty { bound } => write!(f, "bound {bound} produced an empty ladder"),
            Self::LadderShort {
                bound,
                target,
                top,
                capacity,
            } => write!(
                f,
                "bound {bound} at a {target}/s target tops out at {top}/s against a declared \
                 capacity of {capacity}/s: the ladder does not reach four times the capacity"
            ),
            Self::AboveGenerator {
                bound,
                target,
                capacity,
            } => write!(
                f,
                "bound {bound} at a {target}/s target declares {capacity}/s, above the measured \
                 generator placement ceiling {}",
                crate::GENERATOR_PLACEMENT_CEILING
            ),
            Self::OverrideIgnored {
                bound,
                pinned,
                derived,
            } => write!(
                f,
                "bound {bound} with an explicit {pinned}us body ran {derived}us: the override \
                 was not applied"
            ),
            Self::NotLeastCost { bound, body } => write!(
                f,
                "bound {bound}: a {body}us body is not the least cost at which {bound} permits \
                 stay at or under 20,000 per second"
            ),
        }
    }
}

#[test]
fn sim_the_derived_body_puts_every_ceiling_at_the_declared_target() -> Result<(), BodyError> {
    // The scaling the whole sweep rests on: the body cost is derived per bound so every
    // ceiling's declared capacity lands on the same target, because a constant body cost
    // puts a wide ceiling's capacity above what an in-process generator can offer and every
    // rung above the first then measures the generator instead of the ceiling. Three
    // properties, and the middle one is the one that makes the other two true: the rounding
    // is upwards, so the derived capacity is at or just below the target and never above it.
    for bound in SWEEP_BOUNDS {
        for target in [1_000_u64, 20_000, 250_000] {
            let body = crate::body_for_bound(bound, target, 0);
            let capacity = crate::capacity_per_second(bound, body);
            if capacity > target {
                return Err(BodyError::AboveTarget {
                    bound,
                    body,
                    target,
                    capacity,
                });
            }
            if capacity * 100 < target * 90 {
                return Err(BodyError::BelowTarget {
                    bound,
                    body,
                    target,
                    capacity,
                });
            }
            let ladder = crate::sweep_ladder(bound, body);
            if !ladder.windows(2).all(|pair| pair.first() < pair.last()) {
                return Err(BodyError::LadderNotIncreasing {
                    bound,
                    target,
                    ladder,
                });
            }
            // Four times the capacity is the rung that has to exist for the knee to be
            // inside the ladder rather than at its end. A target above 125,000/s clamps
            // that rung at the generator's own ceiling and still leaves eight times the
            // capacity, which is why the check is four and not sixteen.
            let top = ladder
                .last()
                .copied()
                .ok_or(BodyError::LadderEmpty { bound })?;
            if top < capacity.saturating_mul(4) {
                return Err(BodyError::LadderShort {
                    bound,
                    target,
                    top,
                    capacity,
                });
            }
            // Every ceiling the family derives has to sit below what this generator can
            // actually offer, or the sweep's knee is the generator's. The measured floor on
            // the reference host over four sweep points was 449,482 arrivals a second for
            // the facade; the constant is a round number under it, and the run prints its own
            // `achieved/s` beside every row so a reader sees the margin rather than trusting
            // this line. The second target in this list is the rig's own
            // `DEFAULT_CAPACITY_TARGET`, so the default sweep is inside the check.
            if capacity > crate::GENERATOR_PLACEMENT_CEILING {
                return Err(BodyError::AboveGenerator {
                    bound,
                    target,
                    capacity,
                });
            }
        }
    }
    Ok(())
}

#[test]
fn sim_an_explicit_body_cost_overrides_the_derived_one() -> Result<(), BodyError> {
    // `--body-micros` pins the cost at every bound, which is the other question a reader
    // may ask ("at a fixed service time, where does each ceiling's knee sit"). The override
    // has to win outright, and the run that uses it has to say on its face that the capacity
    // target does not apply — a silently ignored override would publish a scaled curve under
    // the name of a fixed one.
    for bound in SWEEP_BOUNDS {
        for pinned in [1_u64, 500, 5_000, 50_000] {
            let derived = crate::body_for_bound(bound, 20_000, pinned);
            if derived != pinned {
                return Err(BodyError::OverrideIgnored {
                    bound,
                    pinned,
                    derived,
                });
            }
        }
        let body = crate::body_for_bound(bound, 20_000, 0);
        let work = crate::widen(bound).saturating_mul(1_000_000);
        let least = body.saturating_mul(20_000) >= work
            && body.saturating_sub(1).saturating_mul(20_000) < work;
        if !least {
            return Err(BodyError::NotLeastCost { bound, body });
        }
    }
    Ok(())
}
