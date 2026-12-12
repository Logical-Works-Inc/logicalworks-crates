//! The per-tenant gate on its own, on a virtual clock (#1042, ADR 0107).
//!
//! Source: RFC 6585 section 4 and RFC 9110 section 15.6.4 (`429` and `503` with
//! `Retry-After`), and the token bucket as RFC 2697 defines it (a committed rate
//! refilling a bucket up to its burst). Each verdict is checked against a model
//! built from the same draws, so a drift of one milli-token or one tenant fails.

use std::time::Duration;

use super::{EdgeLimits, Gate, MAX_TENANT_BODY_BYTES, TenantLimits};
use crate::clock::Clock;
use crate::ecs::MAX_TENANTS;
use crate::rt::edge::MAX_BODY_BYTES;
use lgwks_std::seeded::Seeded;

/// A test's outcome: setup failures propagate instead of panicking.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// The status and `Retry-After` seconds of `admitted`, `200` when admitted.
fn verdict(
    admitted: &Result<(super::Permit, usize), Box<lgwks_deps::axum::response::Response>>,
) -> (u16, Option<String>) {
    match *admitted {
        Ok(_) => (200, None),
        Err(ref refused) => {
            let retry = refused
                .headers()
                .get("retry-after")
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
            (refused.status().as_u16(), retry)
        }
    }
}

/// Catches a bucket that refills by the wrong amount, caps at the wrong burst,
/// shares one bucket between tenants or names the wrong wait: 8 seeds of 200
/// moves over three tenants at 3 a second with a burst of 4.
#[test]
fn sim_gate_monkey_buckets_match_the_model_per_tenant() -> Outcome {
    for seed in 0..8_u64 {
        let clock = Clock::virtual_at(Duration::ZERO);
        let gate = Gate::new(EdgeLimits::new().rate(3, 4), None, clock.clone());
        let tenants = ["acme", "globex", "initech"];
        let mut model = [(4_000_u64, 0_u64); 3];
        let mut dice = Seeded::from_seed(seed);
        let mut now = 0_u64;
        for step in 0..200 {
            let wait = dice.below(700)?;
            clock.advance(Duration::from_millis(wait))?;
            now = now.saturating_add(wait);
            let at = usize::try_from(dice.below(3)?)?;
            let bucket = model.get_mut(at).ok_or("three tenants")?;
            bucket.0 = bucket
                .0
                .saturating_add(now.saturating_sub(bucket.1).saturating_mul(3))
                .min(4_000);
            bucket.1 = now;
            let wanted = if bucket.0 >= 1_000 {
                bucket.0 = bucket.0.saturating_sub(1_000);
                (200, None)
            } else {
                let wait_ms = 1_000_u64.saturating_sub(bucket.0).div_ceil(3);
                (429, Some(wait_ms.div_ceil(1_000).max(1).to_string()))
            };
            let tenant = tenants.get(at).ok_or("three tenants")?;
            assert_eq!(
                verdict(&gate.admit(tenant)),
                wanted,
                "seed {seed} step {step} at {now} ms for {tenant}"
            );
        }
    }
    Ok(())
}

/// Catches a bucket that grants a token early: at one a second with a burst of
/// one, the next token lands at exactly 1,000 ms and not a millisecond before.
#[test]
fn sim_gate_boundary_a_token_lands_at_its_millisecond_and_not_before() -> Outcome {
    let clock = Clock::virtual_at(Duration::ZERO);
    let gate = Gate::new(EdgeLimits::new().rate(1, 1), None, clock.clone());
    assert_eq!(verdict(&gate.admit("acme")).0, 200);
    assert_eq!(verdict(&gate.admit("acme")), (429, Some("1".to_owned())));
    clock.advance(Duration::from_millis(999))?;
    assert_eq!(verdict(&gate.admit("acme")).0, 429, "one milli-token short");
    clock.advance(Duration::from_millis(1))?;
    assert_eq!(verdict(&gate.admit("acme")).0, 200, "the token landed");
    Ok(())
}

/// Catches a slot that is not given back when its request ends, or a cap that
/// lets one more in: two held, the third is `503`, one dropped lets one in.
#[test]
fn sim_gate_a_dropped_permit_gives_its_slot_back() {
    let gate = Gate::new(
        EdgeLimits::new().in_flight(2),
        None,
        Clock::virtual_at(Duration::ZERO),
    );
    let first = gate.admit("acme");
    let second = gate.admit("acme");
    assert_eq!((verdict(&first).0, verdict(&second).0), (200, 200));
    assert_eq!(
        verdict(&gate.admit("acme")),
        (503, Some("1".to_owned())),
        "at the cap"
    );
    assert_eq!(
        verdict(&gate.admit("globex")).0,
        200,
        "a neighbour has its own cap"
    );
    drop(first);
    let third = gate.admit("acme");
    assert_eq!(verdict(&third).0, 200, "the slot came back");
    assert_eq!(verdict(&gate.admit("acme")).0, 503, "and only one");
    drop((second, third));
}

/// Catches a hook's limits that admit nothing being served, or a hook's own
/// body ceiling being ignored: the fool's limits fall back to the defaults.
#[test]
fn sim_gate_fool_a_tenants_limits_that_admit_nothing_serve_the_defaults() {
    let hook: TenantLimits = std::sync::Arc::new(|tenant: &str| match tenant {
        "fool" => EdgeLimits::new().in_flight(0),
        "huge" => EdgeLimits::new().body_bytes(MAX_TENANT_BODY_BYTES.saturating_add(1)),
        "small" => EdgeLimits::new().body_bytes(8).in_flight(1),
        _ => EdgeLimits::new(),
    });
    let gate = Gate::new(
        EdgeLimits::new(),
        Some(hook),
        Clock::virtual_at(Duration::ZERO),
    );
    for tenant in ["fool", "huge", "anyone"] {
        let admitted = gate.admit(tenant);
        assert_eq!(
            admitted.as_ref().map(|&(_, body)| body).ok(),
            Some(MAX_BODY_BYTES),
            "{tenant}"
        );
        let again = gate.admit(tenant);
        assert_eq!(verdict(&again).0, 200, "{tenant} has no cap");
        drop((admitted, again));
    }
    let small = gate.admit("small");
    assert_eq!(small.as_ref().map(|&(_, body)| body).ok(), Some(8));
    assert_eq!(verdict(&gate.admit("small")).0, 503, "the hook's cap holds");
    drop(small);
}

/// Catches a tenant table that grows without bound, or evicts a tenant still
/// holding requests: full of busy tenants a new one is `503`, and once they end
/// it is admitted.
#[test]
fn sim_gate_a_full_table_drops_only_idle_tenants() {
    let gate = Gate::new(
        EdgeLimits::new().in_flight(1),
        None,
        Clock::virtual_at(Duration::ZERO),
    );
    let mut held = Vec::with_capacity(MAX_TENANTS);
    for n in 0..MAX_TENANTS {
        let admitted = gate.admit(&format!("t{n}"));
        assert_eq!(verdict(&admitted).0, 200, "tenant {n}");
        held.push(admitted);
    }
    assert_eq!(
        verdict(&gate.admit("late")),
        (503, Some("1".to_owned())),
        "every tenant is busy"
    );
    drop(held);
    assert_eq!(
        verdict(&gate.admit("late")).0,
        200,
        "idle tenants made room"
    );
    assert_eq!(
        verdict(&gate.admit("t0")).0,
        200,
        "an evicted tenant starts afresh"
    );
}

/// Catches a rated tenant evicted while its bucket refills, which would hand it
/// a fresh burst, or never evicted once full: a table of drained tenants is full
/// until a second passes and each bucket is whole again.
#[test]
fn sim_gate_a_full_table_drops_a_rated_tenant_only_once_its_bucket_is_whole() -> Outcome {
    let clock = Clock::virtual_at(Duration::ZERO);
    let gate = Gate::new(EdgeLimits::new().rate(1, 1), None, clock.clone());
    for n in 0..MAX_TENANTS {
        assert_eq!(verdict(&gate.admit(&format!("t{n}"))).0, 200, "tenant {n}");
    }
    clock.advance(Duration::from_millis(999))?;
    assert_eq!(
        verdict(&gate.admit("late")),
        (503, Some("1".to_owned())),
        "every bucket is still refilling"
    );
    clock.advance(Duration::from_millis(1))?;
    assert_eq!(
        verdict(&gate.admit("late")).0,
        200,
        "whole buckets made room"
    );
    Ok(())
}

/// Catches a full table that trusts a fruitless sweep past the release or the
/// refill that frees a slot: newcomers are refused while every tenant is busy,
/// a released tenant still refilling frees nothing until its bucket is whole,
/// and it frees its slot on that millisecond and not the one before. Verdicts
/// only: a gate that walks every tenant on each newcomer passes it too.
#[test]
fn sim_gate_a_full_table_frees_a_slot_on_the_release_and_refill_that_earn_it() -> Outcome {
    let clock = Clock::virtual_at(Duration::ZERO);
    let gate = Gate::new(
        EdgeLimits::new().rate(1, 1).in_flight(1),
        None,
        clock.clone(),
    );
    let mut held = Vec::with_capacity(MAX_TENANTS);
    for n in 0..MAX_TENANTS {
        let admitted = gate.admit(&format!("t{n}"));
        assert_eq!(verdict(&admitted).0, 200, "tenant {n}");
        held.push(admitted);
    }
    for late in ["a", "b", "c"] {
        assert_eq!(
            verdict(&gate.admit(late)).0,
            503,
            "{late}: every tenant is busy"
        );
    }
    {
        // The last admitted tenant finishes: its admission leaves this block,
        // which is the release that frees its in-flight slot.
        let released = held.pop().ok_or("every tenant was admitted above")?;
        assert_eq!(
            verdict(&released).0,
            200,
            "the released tenant was admitted"
        );
    }
    assert_eq!(
        verdict(&gate.admit("d")).0,
        503,
        "the released tenant's bucket is still refilling"
    );
    clock.advance(Duration::from_millis(999))?;
    assert_eq!(
        verdict(&gate.admit("e")).0,
        503,
        "a millisecond short of a whole bucket"
    );
    clock.advance(Duration::from_millis(1))?;
    assert_eq!(
        verdict(&gate.admit("f")).0,
        200,
        "the whole bucket made room"
    );
    assert_eq!(verdict(&gate.admit("g")).0, 503, "the table is full again");
    // Every held admission ends here: each one's end is a release.
    held.clear();
    assert_eq!(
        verdict(&gate.admit("g")).0,
        200,
        "the releases made room with every bucket whole"
    );
    Ok(())
}

/// Catches defaults that keep state: with no rate and no cap every request is
/// admitted under the default body ceiling, however many arrive.
#[test]
fn sim_gate_defaults_admit_everything_and_track_nothing() {
    let gate = Gate::new(EdgeLimits::new(), None, Clock::virtual_at(Duration::ZERO));
    let held: Vec<_> = (0..1_000).map(|_| gate.admit("acme")).collect();
    assert!(
        held.iter()
            .all(|admitted| matches!(*admitted, Ok((_, MAX_BODY_BYTES))))
    );
    assert!(EdgeLimits::new().usable() && !EdgeLimits::new().tracked());
    assert!(!EdgeLimits::new().rate(0, 1).usable() && !EdgeLimits::new().rate(1, 0).usable());
    assert!(EdgeLimits::new().body_bytes(MAX_TENANT_BODY_BYTES).usable());
}
