//! Per-tenant edge limits through the shipped serve: rate, in-flight and body (#1042).
//!
//! Source: larry#210 (one bursting tenant must not take the whole edge), RFC 6585
//! section 4 (`429 Too Many Requests` with `Retry-After`), RFC 9110 section 15.6.4
//! (`503` with `Retry-After`) and section 15.5.14 (`413 Content Too Large`). Every
//! limit is per tenant, so each test also checks a neighbour is untouched, and the
//! defaults are today's: a 1 MiB body, no rate and no in-flight cap.

use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use lgwks_runtime::app::{App, AppError, EdgeLimits, Effect, Method, Principal};
use lgwks_runtime::clock::Clock;
use lgwks_std::seeded::Seeded;

use super::{Outcome, Shown, ask, bearer, keyed, send, served};

/// The `Retry-After` header an answer carried, in whole seconds.
fn retry_after(head: &str) -> Option<u64> {
    head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("retry-after")
            .then(|| value.trim().parse().ok())?
    })
}

/// Catches a rate that is not per tenant, refills wrong, or answers without a
/// retry hint: a burst of two at one a second, on a virtual clock.
#[test]
fn sim_limits_a_tenant_past_its_rate_is_answered_429_and_others_are_not() -> Outcome {
    let clock = Clock::virtual_at(Duration::ZERO);
    let app = keyed().limits(EdgeLimits::new().rate(1, 2), clock.clone());
    served(app, |to| {
        let (acme, globex) = (bearer("key-acme"), bearer("key-globex"));
        let mine: &[Shown<'_>] = &[("authorization", &acme)];
        assert_eq!(ask(to, "POST /t/acme/add", mine)?.status, 200);
        assert_eq!(ask(to, "POST /t/acme/add", mine)?.status, 200);
        let limited = ask(to, "POST /t/acme/add", mine)?;
        assert_eq!(limited.status, 429, "past the burst");
        assert_eq!(retry_after(&limited.head), Some(1), "one token a second");
        let theirs: &[Shown<'_>] = &[("authorization", &globex)];
        assert_eq!(
            ask(to, "POST /t/globex/add", theirs)?.status,
            200,
            "a neighbour"
        );
        clock.advance(Duration::from_secs(1))?;
        assert_eq!(
            ask(to, "GET /t/acme/count", mine)?.body,
            "acme:2",
            "the 429 queued nothing"
        );
        assert_eq!(
            ask(to, "POST /t/acme/add", mine)?.status,
            429,
            "one token, spent"
        );
        assert_eq!(
            ask(to, "GET /t/acme/count", &[])?.status,
            401,
            "no key spends nothing"
        );
        Ok(())
    })
}

/// Catches a body ceiling that is not per tenant, or a default that moved.
#[test]
fn sim_limits_a_body_past_a_tenants_ceiling_is_413_and_its_neighbours_holds() -> Outcome {
    let app = keyed().tenant_limits(|tenant: &str| match tenant {
        "acme" => EdgeLimits::new().body_bytes(8),
        _ => EdgeLimits::new(),
    });
    served(app, |to| {
        let (acme, globex) = (bearer("key-acme"), bearer("key-globex"));
        let mine: &[Shown<'_>] = &[("authorization", &acme)];
        let theirs: &[Shown<'_>] = &[("authorization", &globex)];
        assert_eq!(send(to, "POST /t/acme/add", mine, b"null    ")?.status, 200);
        assert_eq!(
            send(to, "POST /t/acme/add", mine, b"null     ")?.status,
            413
        );
        // `null` padded with spaces: JSON the route reads, at the size the case needs.
        let padded = |len: usize| {
            let mut body = b"null".to_vec();
            body.resize(len, b' ');
            body
        };
        assert_eq!(
            send(to, "POST /t/globex/add", theirs, &padded(4_096))?.status,
            200
        );
        let past = padded(1_024 * 1_024 + 1);
        assert_eq!(
            send(to, "POST /t/globex/add", theirs, &past)?.status,
            413,
            "1 MiB"
        );
        assert_eq!(ask(to, "GET /t/acme/count", mine)?.body, "acme:1");
        Ok(())
    })
}

/// Catches a second request of one tenant past its in-flight cap being queued, and
/// a released slot not being given back. The handler parks on a one-slot channel
/// until the test opens it; a test that fails first drops the opener, and the
/// handler answers 500 instead of parking for ever.
#[test]
fn sim_limits_a_tenant_at_its_in_flight_cap_is_answered_503_until_one_ends() -> Outcome {
    let (entered_tx, entered) = mpsc::sync_channel(1);
    let (opener, open_rx) = mpsc::sync_channel(1);
    let open = Mutex::new(open_rx);
    let app = keyed()
        .route_as(
            Method::POST,
            "/hold",
            move |_: &mut u64, who: &Principal, (): ()| {
                // `App::check` calls each handler with a probe principal; only a
                // tenant's own request parks.
                if who.as_str() != "acme" {
                    return vec![Effect::reply(200, b"probed".to_vec())];
                }
                let told = entered_tx.send(()).is_ok();
                let opened = open.lock().map(|parked| parked.recv().is_ok());
                match (told, opened) {
                    (true, Ok(true)) => vec![Effect::reply(200, b"released".to_vec())],
                    _ => vec![Effect::reply(500, b"the hold was not kept".to_vec())],
                }
            },
        )
        .limits(
            EdgeLimits::new().in_flight(1),
            Clock::virtual_at(Duration::ZERO),
        );
    // Moved in: a receiver is sent to the journey's thread, never shared.
    served(app, move |to| {
        let acme = bearer("key-acme");
        let mine: &[Shown<'_>] = &[("authorization", &acme)];
        std::thread::scope(|threads| {
            let held = threads
                .spawn(|| ask(to, "POST /t/acme/hold", mine).map_err(|cause| cause.to_string()));
            entered.recv()?;
            let busy = ask(to, "GET /t/acme/count", mine)?;
            assert_eq!(busy.status, 503, "one in flight already");
            assert!(retry_after(&busy.head).is_some(), "a retry hint");
            opener.send(())?;
            let released = match held.join() {
                Ok(heard) => heard?,
                Err(panic) => return Err(format!("the held caller panicked: {panic:?}").into()),
            };
            assert_eq!(released.body, "released");
            assert_eq!(
                ask(to, "GET /t/acme/count", mine)?.status,
                200,
                "the slot came back"
            );
            Ok(())
        })
    })
}

/// Catches limits that would refuse every request being served at all.
#[test]
fn sim_limits_wrong_order_limits_that_admit_nothing_are_refused_before_serving() {
    let clock = Clock::virtual_at(Duration::ZERO);
    for limits in [
        EdgeLimits::new().in_flight(0),
        EdgeLimits::new().rate(0, 1),
        EdgeLimits::new().rate(1, 0),
    ] {
        let checked = App::new("bad").limits(limits, clock.clone()).check();
        assert!(matches!(checked, Err(AppError::BadLimits)), "{limits:?}");
    }
    assert!(
        App::new("good")
            .limits(EdgeLimits::default(), clock)
            .check()
            .is_ok()
    );
    assert_eq!(EdgeLimits::default(), EdgeLimits::new(), "today's defaults");
}

/// One seed's calls against a token-bucket model, as a trace of statuses.
fn bucket_monkey(seed: u64) -> Outcome<Vec<u16>> {
    let mut dice = Seeded::from_seed(seed);
    let mut moves = Vec::with_capacity(40);
    for _ in 0..40 {
        moves.push((dice.below(2)?, dice.below(1_500)?));
    }
    let clock = Clock::virtual_at(Duration::ZERO);
    let app = keyed().limits(EdgeLimits::new().rate(2, 3), clock.clone());
    served(app, move |to| {
        let tenants = ["acme", "globex"];
        // Milli-tokens per tenant, and the instant each was last refilled.
        let mut model = [(3_000_u64, 0_u64); 2];
        let mut now = 0_u64;
        let mut trace = Vec::with_capacity(moves.len());
        for (which, wait_ms) in moves {
            clock.advance(Duration::from_millis(wait_ms))?;
            now = now.saturating_add(wait_ms);
            let at = usize::try_from(which)?;
            let tenant = *crate::sim::nth(&tenants, at)?;
            let bucket = model.get_mut(at).ok_or("two tenants")?;
            bucket.0 = bucket
                .0
                .saturating_add(now.saturating_sub(bucket.1).saturating_mul(2))
                .min(3_000);
            bucket.1 = now;
            let wanted = if bucket.0 >= 1_000 {
                bucket.0 = bucket.0.saturating_sub(1_000);
                200
            } else {
                429
            };
            let key = bearer(&format!("key-{tenant}"));
            let heard = ask(
                to,
                &format!("POST /t/{tenant}/add"),
                &[("authorization", &key)],
            )?;
            assert_eq!(heard.status, wanted, "seed {seed} at {now} ms for {tenant}");
            trace.push(heard.status);
        }
        Ok(trace)
    })
}

/// Catches any drift of the rate from an exact token bucket, and any verdict a
/// scheduler could change: each seed matches the model and replays.
#[test]
fn sim_limits_monkey_rates_match_a_token_bucket_and_replay_exactly() -> Outcome {
    for seed in 0..6 {
        assert_eq!(
            bucket_monkey(seed)?,
            bucket_monkey(seed)?,
            "seed {seed} did not replay"
        );
    }
    Ok(())
}
