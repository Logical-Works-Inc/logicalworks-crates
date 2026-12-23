//! The observed edge under load and under a bad observer (#1177).
//!
//! Source: #1177 asks for one call per answer the edge writes, with an observer
//! that can neither stall nor take down the edge. The requests go through the
//! edge's one handler, a thousand at once, with no socket between them, so the
//! count of answers is exact. One seed draws every tenant and every kind of
//! request; the model says what each must answer and be heard as, and the same
//! seed gives the same tally.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use lgwks_deps::axum::body::Body;
use lgwks_deps::axum::extract::State;
use lgwks_deps::axum::http::Request;
use lgwks_std::seeded::Seeded;

use super::observe::{OBSERVE_BOUND, Observer, Observing};
use super::serve::{Edge, ingress};
use super::transition::AppCell;
use super::{Answered, App, Effect, Method, Principal, RequestHeaders};
use crate::cell::{CellHost, DynHost};
use crate::clock::Clock;
use crate::rt::sync::CancellationToken;
use crate::rt::task::JoinSet;

/// A test's outcome.
type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Tenants the seeded callers draw from.
const TENANTS: u64 = 64;

/// What each tenant's answers were heard as, and how many times.
type Tally = BTreeMap<String, u64>;

/// A keyed counting app.
fn counting() -> App<u64> {
    App::new("observed")
        .state::<u64>()
        .authenticate(|tenant: &str, headers: &RequestHeaders<'_>| {
            (headers.bearer()? == format!("key-{tenant}"))
                .then(|| Principal::new(tenant))
                .flatten()
        })
        .route_as(
            Method::POST,
            "/add",
            |count: &mut u64, _: &Principal, (): ()| {
                *count = count.saturating_add(1);
                vec![Effect::reply(200, Vec::new())]
            },
        )
}

/// The edge of one serve, with no listener.
struct Rig {
    /// What the handler reads.
    edge: Arc<Edge<u64>>,
    /// The observer thread, joined on drop.
    observing: Observing,
    /// The tenants.
    host: Arc<CellHost<AppCell<u64>>>,
}

impl Rig {
    /// The edge of [`counting`], observed by `observer` with `bound` waiting.
    fn start(observer: Observer, bound: usize) -> Outcome<Self> {
        let app = counting();
        let authenticator = app.authenticator.clone();
        let routes = app.route_table();
        let host = app.start(4, 4_096)?;
        let clock = Clock::virtual_at(Duration::ZERO);
        let observing = Observing::start(Arc::clone(&routes), clock, observer, bound)?;
        let edge = Arc::new(Edge::new(
            &host,
            routes,
            authenticator,
            None,
            CancellationToken::new(),
            Some(observing.recorder()),
        ));
        Ok(Self {
            edge,
            observing,
            host,
        })
    }

    /// Send `calls` at once through the edge's handler; the statuses written, in
    /// call order.
    fn send(&self, calls: Vec<Call>) -> Outcome<Vec<u16>> {
        let mut requests = Vec::with_capacity(calls.len());
        for call in calls {
            requests.push(call.request()?);
        }
        let edge = Arc::clone(&self.edge);
        let driver = crate::rt::runtime::driver()?;
        let mut statuses = driver.block_on(async move {
            let mut flying = JoinSet::new();
            for (at, request) in requests.into_iter().enumerate() {
                let edge = Arc::clone(&edge);
                flying.spawn(async move {
                    let answer = ingress(State(edge), request).await;
                    (at, answer.status().as_u16())
                });
            }
            let mut statuses = Vec::with_capacity(flying.len());
            while let Some(joined) = flying.join_next().await {
                statuses.push(joined?);
            }
            Ok::<_, crate::rt::task::JoinError>(statuses)
        })?;
        statuses.sort_unstable();
        Ok(statuses.into_iter().map(|(_, status)| status).collect())
    }

    /// Hear everything queued, join the observer and close the tenants.
    fn finish(self) {
        drop(self.edge);
        drop(self.observing);
        self.host.close();
    }
}

/// One request and what the model says of it.
#[derive(Clone, Copy)]
struct Call {
    /// Which kind of request, below [`KINDS`].
    kind: u64,
    /// Which tenant.
    tenant: u64,
}

/// The kinds of request a seed draws from.
const KINDS: u64 = 6;

impl Call {
    /// The request itself.
    fn request(self) -> Outcome<Request<Body>> {
        let tenant = self.tenant;
        let own = format!("key-t{tenant}");
        let (method, path, key) = match self.kind {
            0 => ("GET", "/healthz".to_owned(), None),
            1 => ("POST", format!("/t/t{tenant}/add"), Some(own)),
            2 => (
                "POST",
                format!("/t/t{tenant}/add"),
                Some("key-no".to_owned()),
            ),
            3 => ("GET", format!("/t/t{tenant}/secret"), Some(own)),
            4 => ("DELETE", format!("/t/t{tenant}/add"), Some(own)),
            _ => ("GET", "/secret".to_owned(), None),
        };
        let mut request = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        Ok(request.body(Body::empty())?)
    }

    /// The status the edge must write.
    fn status(self) -> u16 {
        match self.kind {
            0 | 1 => 200,
            2 => 401,
            3 => 404,
            4 => 405,
            _ => 400,
        }
    }

    /// The line the observer must hear.
    fn heard(self) -> String {
        let admitted = Some(format!("t{}", self.tenant));
        let (method, route, tenant) = match self.kind {
            0 => ("GET", Some("/healthz"), None),
            1 => ("POST", Some("/add"), admitted),
            2 => ("POST", Some("/add"), None),
            3 => ("GET", None, admitted),
            4 => ("DELETE", None, admitted),
            _ => ("GET", None, None),
        };
        line(method, route, self.status(), tenant.as_deref())
    }
}

/// One answer as a tally key.
fn line(method: &str, route: Option<&str>, status: u16, tenant: Option<&str>) -> String {
    format!("{method} {route:?} {status} {tenant:?}")
}

/// A thousand calls drawn from `seed`.
fn drawn(seed: u64) -> Outcome<Vec<Call>> {
    let mut dice = Seeded::from_seed(seed);
    let mut calls = Vec::with_capacity(1_000);
    for _ in 0..1_000 {
        calls.push(Call {
            kind: dice.below(KINDS)?,
            tenant: dice.below(TENANTS)?,
        });
    }
    Ok(calls)
}

/// What a thousand calls of `seed` were heard as, after each answer matched.
fn raced(seed: u64) -> Outcome<(Tally, u64)> {
    let heard = Arc::new(Mutex::new((Tally::new(), 0_u64)));
    let kept = Arc::clone(&heard);
    let observer: Observer = Arc::new(move |answered: &Answered<'_>| {
        if let Ok(mut kept) = kept.lock() {
            let key = line(
                answered.method(),
                answered.route(),
                answered.status(),
                answered.tenant(),
            );
            let count = kept.0.entry(key).or_insert(0);
            *count = count.saturating_add(1);
            kept.1 = kept.1.saturating_add(answered.missed());
        }
    });
    let rig = Rig::start(observer, OBSERVE_BOUND)?;
    let calls = drawn(seed)?;
    let written = rig.send(calls.clone())?;
    rig.finish();
    let wanted: Vec<u16> = calls.iter().map(|call| call.status()).collect();
    assert_eq!(written, wanted, "seed {seed}");
    let mut model = Tally::new();
    for call in calls {
        let count = model.entry(call.heard()).or_insert(0);
        *count = count.saturating_add(1);
    }
    let (tally, missed) = match heard.lock() {
        Ok(heard) => heard.clone(),
        Err(poisoned) => {
            lgwks_std::trace::error!(%poisoned, seed, "sim_observe: the tally is poisoned");
            return Err("the tally is poisoned".into());
        }
    };
    assert_eq!(tally, model, "seed {seed}");
    Ok((tally, missed))
}

/// Catches an answer heard twice, not at all, or under another tenant, with a
/// thousand callers of sixty-four tenants in flight at once.
#[test]
fn sim_observe_a_thousand_racing_callers_of_many_tenants_are_each_heard_once() -> Outcome {
    let mut tallies = Vec::new();
    for seed in [1, 7] {
        let (first, missed) = raced(seed)?;
        assert_eq!(missed, 0, "seed {seed}");
        assert_eq!(first.values().sum::<u64>(), 1_000, "seed {seed}");
        assert_eq!(raced(seed)?.0, first, "seed {seed} did not replay");
        tallies.push(first);
    }
    assert_ne!(tallies.first(), tallies.last(), "the seeds drew alike");
    Ok(())
}

/// Calls of one tenant's good request.
fn good(count: usize) -> Vec<Call> {
    vec![Call { kind: 1, tenant: 0 }; count]
}

/// Catches a panic in the observer taking an answer, or observing, down with it.
#[test]
fn sim_observe_a_panicking_observer_loses_no_answer_and_hears_the_next() -> Outcome {
    let calls = Arc::new(Mutex::new(0_u64));
    let counted = Arc::clone(&calls);
    let observer: Observer = Arc::new(move |answered: &Answered<'_>| {
        let at = match counted.lock() {
            Ok(mut count) => {
                *count = count.saturating_add(1);
                *count
            }
            Err(poisoned) => {
                lgwks_std::trace::warn!(%poisoned, "sim_observe: the count is poisoned");
                return;
            }
        };
        assert!(
            !at.is_multiple_of(5) || answered.status() == 0,
            "the observer fell over"
        );
    });
    let rig = Rig::start(observer, OBSERVE_BOUND)?;
    assert_eq!(rig.send(good(200))?, vec![200; 200]);
    rig.finish();
    let heard = match calls.lock() {
        Ok(count) => *count,
        Err(poisoned) => {
            lgwks_std::trace::error!(%poisoned, "sim_observe: the count is poisoned");
            return Err("the count is poisoned".into());
        }
    };
    assert_eq!(
        heard, 200,
        "forty panics, and every answer still heard once"
    );
    Ok(())
}

/// What a stuck observer and its caller share.
#[derive(Default)]
struct Held {
    /// Whether a call is inside, whether it may leave, calls made, answers missed.
    state: Mutex<(bool, bool, u64, u64)>,
    /// Rung on every change.
    bell: Condvar,
}

impl Held {
    /// Change the state under the lock and ring.
    fn change(&self, change: impl FnOnce(&mut (bool, bool, u64, u64))) {
        if let Ok(mut state) = self.state.lock() {
            change(&mut state);
        }
        self.bell.notify_all();
    }

    /// Wait until `ready` holds, and read the counts. A poisoned lock still
    /// holds them, and the test's own assertions judge them.
    fn wait(&self, ready: impl Fn(&(bool, bool, u64, u64)) -> bool) -> (bool, bool, u64, u64) {
        let waited = self
            .state
            .lock()
            .map(|locked| self.bell.wait_while(locked, |state| !ready(state)));
        match waited {
            Ok(Ok(state)) => *state,
            Ok(Err(poisoned)) => **poisoned.get_ref(),
            Err(poisoned) => **poisoned.get_ref(),
        }
    }
}

/// Catches a slow observer holding an answer back, or dropping one without
/// counting it: the queue's bound is exact.
#[test]
fn sim_observe_a_stuck_observer_stalls_no_answer_and_counts_what_it_missed() -> Outcome {
    let held = Arc::new(Held::default());
    let shared = Arc::clone(&held);
    let observer: Observer = Arc::new(move |answered: &Answered<'_>| {
        let missed = answered.missed();
        shared.change(|state| {
            state.0 = true;
            state.2 = state.2.saturating_add(1);
            state.3 = state.3.saturating_add(missed);
        });
        shared.wait(|state| state.1);
    });
    let rig = Rig::start(observer, 8)?;
    assert_eq!(rig.send(good(1))?, vec![200]);
    held.wait(|state| state.0);
    assert_eq!(rig.send(good(200))?, vec![200; 200], "the edge stalled");
    held.change(|state| state.1 = true);
    rig.finish();
    let (_, _, heard, missed) = held.wait(|_| true);
    assert_eq!(
        (heard, missed),
        (9, 192),
        "one in the call, eight waiting, the rest counted"
    );
    Ok(())
}
