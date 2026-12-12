//! `App::observe` hears every answer the edge writes, over a real socket (#1177).
//!
//! Source: the falsifier of #1177: a wrong key (`401`), an unknown path (`404`),
//! another verb (`405`), a body over the ceiling (`413`) and a good request
//! (`200`) are five calls with those statuses, and a virtual clock advanced inside
//! the handler is the time the `200` reports. The rest of the edge's own answers
//! (`400`, `431`, `503`, `504`, the probe) and a handler panic's `500` are held
//! the same way, and no observed field carries a raw path or a key.

use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use lgwks_bot::app::{
    Answered, App, CommandLimits, Effect, Method, Principal, Provider, ReplyTag, RequestHeaders,
};
use lgwks_bot::cap::Cap;
use lgwks_bot::clock::Clock;
use lgwks_bot::rt::edge::MAX_BODY_BYTES;

use super::{Outcome, Shown, bearer, send, served};

/// What one observer call said, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    /// The method.
    method: &'static str,
    /// The route template.
    route: Option<String>,
    /// The status.
    status: u16,
    /// The admitted tenant.
    tenant: Option<String>,
    /// The admitted principal.
    principal: Option<String>,
    /// The body bytes written.
    bytes: u64,
    /// The time the answer took on the app's clock.
    elapsed: Duration,
    /// Answers lost before this one.
    missed: u64,
}

/// Every call, in the order the observer heard them.
type Calls = Arc<Mutex<Vec<Said>>>;

/// An observer that keeps what each call said.
fn keeping(calls: &Calls) -> impl Fn(&Answered<'_>) + Send + Sync + 'static {
    let calls = Arc::clone(calls);
    move |answered: &Answered<'_>| {
        let said = Said {
            method: answered.method(),
            route: answered.route().map(str::to_owned),
            status: answered.status(),
            tenant: answered.tenant().map(str::to_owned),
            principal: answered.principal().map(|who| who.as_str().to_owned()),
            bytes: answered.bytes(),
            elapsed: answered.elapsed(),
            missed: answered.missed(),
        };
        if let Ok(mut held) = calls.lock() {
            held.push(said);
        }
    }
}

/// One expected call, with no time spent and nothing missed.
fn said(
    method: &'static str,
    route: Option<&str>,
    status: u16,
    who: Option<&str>,
    bytes: u64,
) -> Said {
    Said {
        method,
        route: route.map(str::to_owned),
        status,
        tenant: who.map(str::to_owned),
        principal: who.map(str::to_owned),
        bytes,
        elapsed: Duration::ZERO,
        missed: 0,
    }
}

/// The calls kept, once the serve that made them has returned.
fn kept(calls: &Calls) -> Outcome<Vec<Said>> {
    match calls.lock() {
        Ok(held) => Ok(held.clone()),
        Err(_) => {
            lgwks_std::trace::debug!("kept: returns an error");
            Err("the observer's list is poisoned".into())
        }
    }
}

/// One request that must answer `wanted`: the length of its body.
fn heard(
    to: SocketAddr,
    request: &str,
    shown: &[Shown<'_>],
    payload: &[u8],
    wanted: u16,
) -> Outcome<u64> {
    let answer = send(to, request, shown, payload)?;
    assert_eq!(answer.status, wanted, "{request}: {}", answer.head);
    Ok(u64::try_from(answer.body.len())?)
}

/// A keyed app on `clock`: `POST /add` spends a quarter second of it, and
/// `POST /boom` panics.
fn keyed(clock: &Clock) -> App<u64> {
    let ticking = clock.clone();
    App::new("observed")
        .state::<u64>()
        .authenticate(|tenant: &str, headers: &RequestHeaders<'_>| {
            let token = headers.bearer()?;
            (token == format!("key-{tenant}"))
                .then(|| Principal::new(tenant))
                .flatten()
        })
        .route_as(
            Method::POST,
            "/add",
            move |count: &mut u64, _: &Principal, (): ()| {
                *count = count.saturating_add(1);
                match ticking.advance(Duration::from_millis(250)) {
                    Ok(_) => vec![Effect::reply(200, count.to_string().into_bytes())],
                    Err(refusal) => vec![Effect::reply(500, refusal.to_string().into_bytes())],
                }
            },
        )
        .route_as(
            Method::POST,
            "/boom",
            |_: &mut u64, who: &Principal, (): ()| {
                assert!(who.as_str().is_empty(), "the handler fell over");
                Vec::new()
            },
        )
}

/// Catches an edge answer the observer never heard, heard twice, or heard with a
/// path, a key or a time of its own invention.
#[test]
fn sim_app_observe_every_edge_status_is_heard_once() -> Outcome {
    let clock = Clock::virtual_at(Duration::ZERO);
    let calls = Calls::default();
    let app = keyed(&clock)
        .observe_clock(clock.clone())
        .observe(keeping(&calls));
    let (good, wrong) = (bearer("key-acme"), bearer("key-globex"));
    let lengths = served(app, |to| {
        let mine: &[Shown<'_>] = &[("authorization", &good)];
        let theirs: &[Shown<'_>] = &[("authorization", &wrong)];
        let names: Vec<String> = (0..70).map(|number| format!("x-{number}")).collect();
        let crowded: Vec<Shown<'_>> = names
            .iter()
            .map(|name| (name.as_str(), b"1".as_slice()))
            .collect();
        let over = vec![b' '; MAX_BODY_BYTES.saturating_add(1)];
        Ok(vec![
            heard(to, "GET /healthz", &[], b"", 200)?,
            heard(to, "HEAD /healthz", &[], b"", 200)?,
            heard(to, "GET /secret-path", &[], b"", 400)?,
            heard(to, "POST /t/bad%20name/add", mine, b"", 400)?,
            heard(to, "POST /t/acme/add", &crowded, b"", 431)?,
            heard(to, "POST /t/acme/add", theirs, b"", 401)?,
            heard(to, "DELETE /t/acme/add", mine, b"", 405)?,
            heard(to, "POST /t/acme/add", mine, &over, 413)?,
            heard(to, "GET /t/acme/secret-path", mine, b"", 404)?,
            heard(to, "POST /t/acme/boom", mine, b"", 500)?,
            heard(to, "POST /t/acme/add", mine, b"", 200)?,
        ])
    })?;
    let body = |at: usize| -> Outcome<u64> { Ok(*crate::sim::nth(&lengths, at)?) };
    let acme = Some("acme");
    let mut wanted = vec![
        said("GET", Some("/healthz"), 200, None, body(0)?),
        said("HEAD", Some("/healthz"), 200, None, 0),
        said("GET", None, 400, None, body(2)?),
        said("POST", Some("/add"), 400, None, body(3)?),
        said("POST", Some("/add"), 431, None, body(4)?),
        said("POST", Some("/add"), 401, None, body(5)?),
        said("DELETE", None, 405, acme, body(6)?),
        said("POST", Some("/add"), 413, acme, body(7)?),
        said("GET", None, 404, acme, body(8)?),
        said("POST", Some("/boom"), 500, acme, body(9)?),
        said("POST", Some("/add"), 200, acme, body(10)?),
    ];
    if let Some(last) = wanted.last_mut() {
        last.elapsed = Duration::from_millis(250);
    }
    let found = kept(&calls)?;
    assert_eq!(found, wanted);
    let rendered = format!("{found:?}");
    assert!(
        !rendered.contains("secret") && !rendered.contains("key-"),
        "{rendered}"
    );
    Ok(())
}

/// A gate a command waits at, and the count of commands that reached it.
#[derive(Debug, Default)]
struct Gate {
    /// Commands inside, and whether the gate is open.
    state: Mutex<(u32, bool)>,
    /// Rung on every change.
    bell: Condvar,
}

impl Gate {
    /// Change the state under the lock and ring.
    fn change(&self, change: impl FnOnce(&mut (u32, bool))) {
        if let Ok(mut state) = self.state.lock() {
            change(&mut state);
        }
        self.bell.notify_all();
    }

    /// Wait until `ready` holds. A poisoned gate waits for nothing, and the
    /// statuses the test then compares show it.
    fn wait(&self, ready: impl Fn(&(u32, bool)) -> bool) {
        match self.state.lock() {
            Ok(entered) => {
                if let Err(poisoned) = self.bell.wait_while(entered, |state| !ready(state)) {
                    lgwks_std::trace::error!(%poisoned, "sim_app_observe: the wait is poisoned");
                }
            }
            Err(poisoned) => {
                lgwks_std::trace::error!(%poisoned, "sim_app_observe: the gate is poisoned");
            }
        }
    }
}

/// A command service that waits at the gate.
struct Stuck(Arc<Gate>);

impl Provider for Stuck {
    fn dispatch(&self, _: &str, _: &Effect) -> Option<Vec<u8>> {
        None
    }

    fn command(&self, _: &str, _: Option<&Principal>, _: &[u8]) -> Option<Vec<u8>> {
        self.0.change(|state| state.0 = state.0.saturating_add(1));
        self.0.wait(|state| state.1);
        Some(Vec::new())
    }
}

/// Catches the edge's own `503` for a full command queue, or its `504` for a held
/// request that ran out of time, going unheard.
#[test]
fn sim_app_observe_saboteur_a_stuck_command_is_heard_as_refused_and_timed_out() -> Outcome {
    let gate = Arc::new(Gate::default());
    let calls = Calls::default();
    let app = App::new("slow")
        .state::<u64>()
        .grant(Cap::new("app.command"))
        .command_limits(CommandLimits::new(1, 1, 1, Duration::from_secs(2)))
        .provider(Stuck(Arc::clone(&gate)))
        .route(Method::POST, "/slow", |_: &mut u64, (): ()| {
            vec![Effect::Command {
                body: Box::from(b"go".as_slice()),
                reply_to: ReplyTag::new("done"),
            }]
        })
        .on(ReplyTag::new("done"), |_: &mut u64, _| {
            vec![Effect::reply(200, Vec::new())]
        })
        .observe_clock(Clock::virtual_at(Duration::ZERO))
        .observe(keeping(&calls));
    let (first, second) = served(app, |to| {
        std::thread::scope(|threads| {
            let first = threads.spawn(|| {
                heard(to, "POST /t/acme/slow", &[], b"", 504).map_err(|cause| cause.to_string())
            });
            gate.wait(|state| state.0 == 1);
            let second = heard(to, "POST /t/acme/slow", &[], b"", 503);
            let first = match first.join() {
                Ok(done) => done,
                Err(_panicked) => Err("the first caller panicked".to_owned()),
            };
            gate.change(|state| state.1 = true);
            Ok((first?, second?))
        })
    })?;
    let tenant_only = |status: u16, bytes: u64| Said {
        principal: None,
        ..said("POST", Some("/slow"), status, Some("acme"), bytes)
    };
    assert_eq!(
        kept(&calls)?,
        vec![tenant_only(503, second), tenant_only(504, first)]
    );
    Ok(())
}
