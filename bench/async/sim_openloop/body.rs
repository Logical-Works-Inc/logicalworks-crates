//! The derived and the explicit body cost: every ceiling the sweep declares lands at its
//! target, and a pinned cost wins outright.

use super::SWEEP_BOUNDS;

#[test]
fn sim_the_derived_body_puts_every_ceiling_at_the_declared_target() -> Result<(), String> {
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
            assert!(
                capacity <= target,
                "bound {bound} derived a {body}us body at a target of {target}/s and declares \
                 {capacity}/s: the rounding went the wrong way, so the ceiling is under more \
                 load than the ladder's middle rung expects"
            );
            assert!(
                capacity * 100 >= target * 90,
                "bound {bound} derived a {body}us body at a target of {target}/s and declares \
                 only {capacity}/s: a tenth of the load is missing, so the ladder's knee rung \
                 is below the ceiling's own knee"
            );
            let ladder = crate::sweep_ladder(bound, body);
            assert!(
                ladder.windows(2).all(|pair| pair[0] < pair[1]),
                "bound {bound} at a {target}/s target produced a non-increasing ladder \
                 {ladder:?} from a derived {body}us body"
            );
            // Four times the capacity is the rung that has to exist for the knee to be
            // inside the ladder rather than at its end. A target above 125,000/s clamps
            // that rung at the generator's own ceiling and still leaves eight times the
            // capacity, which is why the assertion is four and not sixteen.
            assert!(
                ladder
                    .last()
                    .copied()
                    .ok_or_else(|| format!("bound {bound} produced an empty ladder"))?
                    >= capacity.saturating_mul(4),
                "bound {bound} at a {target}/s target produced {ladder:?} against a declared \
                 capacity of {capacity}/s: the ladder does not reach four times the capacity, \
                 so the knee it declares is the end of the ladder"
            );
            // Every ceiling the family derives has to sit below what this generator can
            // actually offer, or the sweep's knee is the generator's. The measured floor on
            // the reference host over four sweep points was 449,482 arrivals a second for
            // the facade; the constant is a round number under it, and the run prints its own
            // `achieved/s` beside every row so a reader sees the margin rather than trusting
            // this line. The second target in this list is the rig's own
            // `DEFAULT_CAPACITY_TARGET`, so the default sweep is inside the assertion.
            assert!(
                capacity <= crate::GENERATOR_PLACEMENT_CEILING,
                "bound {bound} at a {target}/s target declares {capacity}/s, above the measured \
                 generator placement ceiling {}: this sweep's knee would be the generator's",
                crate::GENERATOR_PLACEMENT_CEILING
            );
        }
    }
    Ok(())
}

#[test]
fn sim_an_explicit_body_cost_overrides_the_derived_one() {
    // `--body-micros` pins the cost at every bound, which is the other question a reader
    // may ask ("at a fixed service time, where does each ceiling's knee sit"). The override
    // has to win outright, and the run that uses it has to say on its face that the capacity
    // target does not apply — a silently ignored override would publish a scaled curve under
    // the name of a fixed one.
    for bound in SWEEP_BOUNDS {
        for pinned in [1_u64, 500, 5_000, 50_000] {
            assert_eq!(
                crate::body_for_bound(bound, 20_000, pinned),
                pinned,
                "bound {bound} with an explicit {pinned}us body: the override was not applied, \\
                 so the run measured a derived service time under the name of a pinned one"
            );
        }
        let body = crate::body_for_bound(bound, 20_000, 0);
        let work = crate::widen(bound).saturating_mul(1_000_000);
        assert!(
            body.saturating_mul(20_000) >= work
                && body.saturating_sub(1).saturating_mul(20_000) < work,
            "bound {bound}: a {body}us body is not the least cost at which {bound} permits stay \
             at or under 20,000 per second, so the ceiling would be declared above its target"
        );
    }
}
