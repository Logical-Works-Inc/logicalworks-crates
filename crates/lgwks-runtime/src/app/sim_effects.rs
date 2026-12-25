//! Fools against the pool that serves an app's effects (#816, ADR 0134).
//!
//! Source: #816's three defects (a slow service stalls every tenant of its worker, a
//! full mailbox loses an answer, an oversized answer is lost) and its acceptance. A
//! gate holds a service or a worker where a sim needs it held. The oracle is what an
//! `on` handler heard: each effect is heard of once, as an answer or as a refusal
//! that says why.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::pool::{Answer, Feedback, Pool};
use super::sim_command::{Gate, LONG, Outcome, settled};
use super::transition::{AppCell, AppMessage};
use super::{
    App, BudgetLimits, CommandLimits, Effect, EffectResult, Method, OnInput, Provider, ReplyTag,
};
use crate::cap::Cap;
use crate::cell::{CellHost, DynHost, MAX_MESSAGE_BYTES, MAX_OWED, ReplySlot, Room};
use crate::clock::Clock;
use crate::ecs::Response;

/// How long a sim waits for what must happen. One that passes never waits so long.
pub(super) const SAFETY: Duration = Duration::from_secs(60);

/// What one tenant's handler heard, in order.
pub(super) type Heard = Vec<String>;

/// A host over [`Heard`].
pub(super) type Host = Arc<CellHost<AppCell<Heard>>>;

/// A provider that is one function.
pub(super) struct Serves<F>(pub(super) F);

impl<F> Provider for Serves<F>
where
    F: Fn(&str, &str) -> Option<Vec<u8>> + Send + Sync + 'static,
{
    fn dispatch(&self, tenant: &str, effect: &Effect) -> Option<Vec<u8>> {
        match *effect {
            Effect::Ask { ref prompt, .. } => (self.0)(tenant, prompt),
            Effect::AwaitApproval { ref what, .. } => (self.0)(tenant, what),
            Effect::Fetch { .. }
            | Effect::Send { .. }
            | Effect::After { .. }
            | Effect::Command { .. }
            | Effect::Reply(_) => None,
        }
    }
}

/// An ask of `prompt`, heard at `heard`.
pub(super) fn ask(prompt: &str) -> Effect {
    Effect::Ask {
        prompt: prompt.into(),
        reply_to: ReplyTag::new("heard"),
    }
}

/// `result` as a line of [`Heard`].
pub(super) fn line(result: &EffectResult) -> String {
    match *result {
        EffectResult::Value(ref bytes) => String::from_utf8_lossy(bytes).into_owned(),
        EffectResult::Refused(ref cap) => format!("refused {}", cap.as_str()),
        EffectResult::Unavailable => String::from("unavailable"),
    }
}

/// The app under simulation: `POST /ask` asks each word of its body and answers at
/// once, and `GET /heard` reads what the handler heard.
pub(super) fn asking(provider: impl Provider) -> App<Heard> {
    App::new("sim-effects")
        .state::<Heard>()
        .grant(Cap::new("app.ask"))
        .provider(provider)
        .route(Method::POST, "/ask", |_: &mut Heard, words: String| {
            let mut effects = vec![Effect::reply(200, b"sent".to_vec())];
            effects.extend(words.split_whitespace().map(ask));
            effects
        })
        .route(Method::GET, "/heard", |heard: &mut Heard, (): ()| {
            vec![Effect::reply(200, heard.join("|").into_bytes())]
        })
        .on(
            ReplyTag::new("heard"),
            |heard: &mut Heard, input: &OnInput| {
                heard.push(line(input.result()));
                Vec::new()
            },
        )
}

/// Queue one request and hand back what it will answer into.
pub(super) fn send<S>(
    host: &CellHost<AppCell<S>>,
    tenant: &str,
    (method, path): (Method, &str),
    body: &str,
) -> Outcome<Arc<ReplySlot>>
where
    S: Clone + Default + PartialEq + Send + 'static,
{
    let message = AppMessage::Route {
        tenant: tenant.into(),
        method,
        path: path.into(),
        body: body.as_bytes().into(),
        principal: None,
    };
    let reply = Arc::new(ReplySlot::new());
    host.submit_wait(tenant, message, Arc::clone(&reply))?;
    Ok(reply)
}

/// `POST /ask` for `tenant`.
pub(super) fn post(host: &Host, tenant: &str, words: &str) -> Outcome<Arc<ReplySlot>> {
    let body = format!("\"{words}\"");
    send(host, tenant, (Method::POST, "/ask"), &body)
}

/// The answer `reply` gets, or a failure when none comes.
pub(super) fn answered(reply: &Arc<ReplySlot>) -> Outcome<Response> {
    let answer = reply.wait_within(SAFETY)?;
    Ok(answer.ok_or("no answer came")?)
}

/// What `tenant`'s handler has heard.
pub(super) fn heard(host: &Host, tenant: &str) -> Outcome<String> {
    let reply = send(host, tenant, (Method::GET, "/heard"), "")?;
    Ok(String::from_utf8(answered(&reply)?.into_body())?)
}

/// The host's effect counts: dispatched, answered, refused.
pub(super) fn tally(host: &Host) -> (u64, u64, u64) {
    let effects = host.counts().effects;
    (effects.dispatched, effects.answered, effects.refused)
}

/// Catches one tenant's slow service holding the worker another tenant shares.
#[test]
fn sim_effects_neighbour_a_blocked_service_never_holds_another_tenant() -> Outcome {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    let host = asking(Serves(move |tenant: &str, word: &str| {
        if tenant == "slow" {
            held.hold();
        }
        Some(word.into())
    }))
    .start(1, 64)?;
    let slow = post(&host, "slow", "late")?;
    gate.arrived(1)?;
    let quick = post(&host, "quick", "now")?;
    let served = answered(&quick).and_then(|_| answered(&slow));
    gate.open()?;
    assert_eq!(served?.status(), 200, "the slow tenant's own reply is out");
    settled(&*host);
    assert_eq!(heard(&host, "quick")?, "now");
    assert_eq!(heard(&host, "slow")?, "late");
    host.close();
    Ok(())
}

/// Catches an answer lost because the one message being served fills the mailbox.
#[test]
fn sim_effects_pulled_plug_a_mailbox_of_one_still_hears_its_answer() -> Outcome {
    let seen = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&seen);
    let host = asking(Serves(move |_: &str, word: &str| {
        counted.fetch_add(1, Ordering::AcqRel);
        Some(word.into())
    }))
    .start(1, 1)?;
    answered(&post(&host, "one", "word")?)?;
    let mut said = String::new();
    while said.is_empty() {
        said = heard(&host, "one")?;
    }
    assert_eq!(seen.load(Ordering::Acquire), 1, "served once");
    assert_eq!(said, "word");
    host.close();
    Ok(())
}

/// Catches an oversized answer dropped, and the handler left waiting for ever.
#[test]
fn sim_effects_giant_an_oversized_answer_is_heard_as_a_refusal() -> Outcome {
    let host = asking(Serves(|_: &str, _: &str| {
        Some(vec![b'x'; MAX_MESSAGE_BYTES.saturating_add(1)])
    }))
    .start(1, 64)?;
    answered(&post(&host, "giant", "word")?)?;
    settled(&*host);
    assert_eq!(heard(&host, "giant")?, "refused app.answer");
    assert_eq!(tally(&host), (1, 0, 1));
    host.close();
    Ok(())
}

/// The app with one more route, whose handler holds its worker at `gate`.
pub(super) fn stalling(app: App<Heard>, gate: &Arc<Gate>) -> App<Heard> {
    let gate = Arc::clone(gate);
    app.route(
        Method::POST,
        "/stall",
        move |_: &mut Heard, word: String| {
            // The check at start probes this handler with an empty body.
            if word == "stall" {
                gate.hold();
            }
            vec![Effect::reply(200, Vec::new())]
        },
    )
}

/// Hold the one worker of `host` at the gate of [`stalling`].
pub(super) fn stall(host: &Host, gate: &Gate) -> Outcome<Arc<ReplySlot>> {
    let reply = send(host, "staller", (Method::POST, "/stall"), "\"stall\"")?;
    gate.arrived(1)?;
    Ok(reply)
}

/// A provider held at `gate`, which answers each word with itself and counts it.
fn held_at(gate: &Arc<Gate>, seen: &Arc<AtomicU64>) -> impl Provider + use<> {
    let (gate, seen) = (Arc::clone(gate), Arc::clone(seen));
    Serves(move |_: &str, word: &str| {
        gate.hold();
        seen.fetch_add(1, Ordering::AcqRel);
        Some(word.into())
    })
}

/// #816's second acceptance: the mailbox stays full past the wait, and the handler
/// hears why it has no answer, from a call that was made once.
#[test]
fn sim_effects_pulled_plug_a_mailbox_that_stays_full_is_heard_as_a_refusal() -> Outcome {
    let (service, worker) = (Arc::new(Gate::default()), Arc::new(Gate::default()));
    let seen = Arc::new(AtomicU64::new(0));
    let host = stalling(asking(held_at(&service, &seen)), &worker)
        .patience(Duration::ZERO)
        .start(1, 1)?;
    answered(&post(&host, "unlucky", "word")?)?;
    service.arrived(1)?;
    let stalled = stall(&host, &worker)?;
    service.open()?;
    settled(&*host);
    assert_eq!(tally(&host), (1, 0, 1), "counted while the mailbox is full");
    worker.open()?;
    answered(&stalled)?;
    assert_eq!(heard(&host, "unlucky")?, "refused app.mailbox");
    assert_eq!(seen.load(Ordering::Acquire), 1, "never tried again");
    host.close();
    Ok(())
}

/// #816's backpressure: an answer that finds the mailbox full waits, and is heard
/// whole once there is room.
#[test]
fn sim_effects_queue_jumper_an_answer_waits_for_room_and_is_heard_whole() -> Outcome {
    let (service, worker) = (Arc::new(Gate::default()), Arc::new(Gate::default()));
    let host = stalling(asking(held_at(&service, &Arc::default())), &worker)
        .patience(LONG)
        .start(1, 1)?;
    answered(&post(&host, "patient", "word")?)?;
    service.arrived(1)?;
    let stalled = stall(&host, &worker)?;
    service.open()?;
    while !host.is_awaited("patient") {
        std::thread::yield_now();
    }
    worker.open()?;
    answered(&stalled)?;
    settled(&*host);
    assert_eq!(heard(&host, "patient")?, "word");
    assert_eq!(tally(&host), (1, 1, 0));
    host.close();
    Ok(())
}

/// Catches a close that waits on a pool thread, which waits for room on a worker,
/// which the close joins first.
#[test]
fn sim_effects_pulled_plug_a_close_ends_while_answers_wait_for_room() -> Outcome {
    let (service, worker) = (Arc::new(Gate::default()), Arc::new(Gate::default()));
    let host = stalling(asking(held_at(&service, &Arc::default())), &worker)
        .patience(LONG)
        .start(1, 4)?;
    for tenant in ["a", "b", "c"] {
        answered(&post(&host, tenant, "word")?)?;
    }
    service.arrived(3)?;
    let stalled = stall(&host, &worker)?;
    let mut queued = Vec::new();
    for _ in 0..3 {
        queued.push(send(&host, "a", (Method::GET, "/heard"), "")?);
    }
    service.open()?;
    while !host.is_awaited("a") {
        std::thread::yield_now();
    }
    std::thread::scope(|scope| -> Outcome {
        scope.spawn(|| host.close());
        // The close wakes the three while the worker it joins is still held.
        settled(&*host);
        worker.open()
    })?;
    assert_eq!(tally(&host), (3, 0, 3), "a closed host has nobody to tell");
    assert_eq!(answered(&stalled)?.status(), 200);
    for reply in queued {
        assert_eq!(answered(&reply)?.status(), 200, "what was queued is served");
    }
    Ok(())
}

/// Catches a pool thread that drops the last handle on its host and then joins
/// itself, or leaves the other threads behind.
#[test]
fn sim_effects_pulled_plug_a_pool_thread_with_the_last_handle_ends_the_host() -> Outcome {
    let (service, worker) = (Arc::new(Gate::default()), Arc::new(Gate::default()));
    let (alive, ended) = sync_channel::<()>(1);
    let held = Arc::clone(&service);
    let provider = Serves(move |_: &str, word: &str| {
        // Dropped with the provider, which the last thread of the pool drops.
        let _alive = &alive;
        held.hold();
        Some(word.into())
    });
    let host = stalling(asking(provider), &worker)
        .patience(LONG)
        .start(1, 1)?;
    answered(&post(&host, "last", "word")?)?;
    service.arrived(1)?;
    let stalled = stall(&host, &worker)?;
    service.open()?;
    while !host.is_awaited("last") {
        std::thread::yield_now();
    }
    drop(host);
    worker.open()?;
    answered(&stalled)?;
    assert_eq!(
        ended.recv_timeout(SAFETY),
        Err(RecvTimeoutError::Disconnected),
        "every thread of the host has gone"
    );
    Ok(())
}

/// Catches an effect of an answered request lost because its host closed first:
/// nobody would be told that it never ran.
#[test]
fn sim_effects_pulled_plug_a_close_still_runs_what_was_queued() -> Outcome {
    let gate = Arc::new(Gate::default());
    let seen = Arc::new(AtomicU64::new(0));
    let host = asking(held_at(&gate, &seen))
        .command_limits(CommandLimits::new(1, 8, 8, LONG))
        .start(1, 64)?;
    answered(&post(&host, "a", "one two three")?)?;
    answered(&post(&host, "b", "four")?)?;
    gate.arrived(1)?;
    std::thread::scope(|scope| -> Outcome {
        scope.spawn(|| host.close());
        // An answer that comes before its mailbox closes would still be heard.
        while !host.is_closed("a") {
            std::thread::yield_now();
        }
        gate.open()
    })?;
    assert_eq!(seen.load(Ordering::Acquire), 4);
    assert_eq!(tally(&host), (4, 0, 4));
    Ok(())
}

/// Catches a tenant's effects overtaking each other, within a message or across
/// messages, and one tenant taking more than a thread.
#[test]
fn sim_effects_wrong_order_one_tenants_effects_run_one_at_a_time_in_order() -> Outcome {
    let running = Arc::new(Mutex::new(BTreeMap::<String, u64>::new()));
    let seen = Arc::clone(&running);
    let count = move |tenant: &str, more: bool| -> Option<u64> {
        let mut running = seen.lock().ok()?;
        let now = running.entry(tenant.to_owned()).or_default();
        *now = if more {
            now.saturating_add(1)
        } else {
            now.saturating_sub(1)
        };
        Some(*now)
    };
    let host = asking(Serves(move |tenant: &str, word: &str| {
        let beside = count(tenant, true)?;
        std::thread::yield_now();
        count(tenant, false)?;
        Some(format!("{word}{}", if beside == 1 { "" } else { "!" }).into_bytes())
    }))
    .start(2, 256)?;
    for round in 0..20 {
        for tenant in ["a", "b", "c", "d"] {
            let words = format!("{round}x {round}y {round}z");
            answered(&post(&host, tenant, &words)?)?;
        }
    }
    settled(&*host);
    let wanted: Vec<String> = (0..20)
        .flat_map(|round| ["x", "y", "z"].map(|part| format!("{round}{part}")))
        .collect();
    for tenant in ["a", "b", "c", "d"] {
        assert_eq!(heard(&host, tenant)?, wanted.join("|"), "{tenant}");
    }
    host.close();
    Ok(())
}

/// Catches a worker that waits for a full pool, a refusal that reads as a parked
/// approval would, and a place that never comes back.
#[test]
fn sim_effects_neighbour_a_full_pool_refuses_at_once_and_recovers() -> Outcome {
    let gate = Arc::new(Gate::default());
    let host = asking(held_at(&gate, &Arc::default()))
        .command_limits(CommandLimits::new(1, 12, 8, LONG))
        .start(1, 64)?;
    // A message has at most eight effects, and here its reply is one of them.
    answered(&post(&host, "noisy", "a b c d e f g")?)?;
    answered(&post(&host, "noisy", "h")?)?;
    assert_eq!(heard(&host, "noisy")?, "", "eight places");
    answered(&post(&host, "noisy", "over")?)?;
    assert_eq!(
        heard(&host, "noisy")?,
        "refused app.pool",
        "its own ceiling"
    );
    answered(&post(&host, "quiet", "i j k l")?)?;
    answered(&post(&host, "third", "five")?)?;
    assert_eq!(heard(&host, "third")?, "refused app.pool", "the host's");
    gate.open()?;
    settled(&*host);
    assert_eq!(heard(&host, "noisy")?, "refused app.pool|a|b|c|d|e|f|g|h");
    assert_eq!(heard(&host, "quiet")?, "i|j|k|l");
    answered(&post(&host, "third", "six")?)?;
    settled(&*host);
    assert_eq!(heard(&host, "third")?, "refused app.pool|six");
    assert_eq!(tally(&host), (15, 13, 2));
    host.close();
    Ok(())
}

/// A panic's payload whose drop panics with another, a few times.
struct Grenade(u8);

impl Drop for Grenade {
    fn drop(&mut self) {
        if self.0 > 0 && !std::thread::panicking() {
            std::panic::resume_unwind(Box::new(Self(self.0.saturating_sub(1))));
        }
    }
}

/// Catches a panic, or the drop of what it carried, that ends the pool's one thread.
#[test]
fn sim_effects_liar_upstream_a_panic_costs_its_effect_and_no_thread() -> Outcome {
    let host = asking(Serves(|_: &str, word: &str| {
        if word == "boom" {
            std::panic::resume_unwind(Box::new(Grenade(3)));
        }
        Some(word.into())
    }))
    .command_limits(CommandLimits::new(1, 8, 8, LONG))
    .start(1, 64)?;
    answered(&post(&host, "liar", "boom fine boom fine")?)?;
    settled(&*host);
    assert_eq!(heard(&host, "liar")?, "unavailable|fine|unavailable|fine");
    assert_eq!(host.counts().panicked, 0, "no worker ended");
    host.close();
    Ok(())
}

/// Drops every answer.
struct Deaf;

impl Feedback for Deaf {
    fn feed(&self, _answer: Answer, _room: Room) {}

    fn refuse(&self, _answer: Answer, _room: Room) {}
}

/// Catches the threads of one pool left behind when the app's next step at start
/// fails: nobody closes a host that never was.
#[test]
fn sim_effects_pulled_plug_a_pool_dropped_unclosed_ends_its_threads() -> Outcome {
    let (alive, ended) = sync_channel::<()>(1);
    let provider = Serves(move |_: &str, _: &str| {
        let _alive = &alive;
        None
    });
    let limits = CommandLimits::new(4, 8, 8, LONG);
    drop(Pool::start(
        "orphan",
        &limits,
        Arc::new(provider),
        Arc::new(Deaf),
    )?);
    assert_eq!(ended.try_recv(), Err(TryRecvError::Disconnected));
    Ok(())
}

/// Catches an effect of an app with no provider left unheard.
#[test]
fn sim_effects_fat_finger_an_app_with_no_provider_hears_unavailable() -> Outcome {
    let app: App<Heard> = App {
        provider: None,
        ..asking(Serves(|_: &str, _: &str| None))
    };
    let host = app.start(1, 64)?;
    answered(&post(&host, "bare", "word")?)?;
    assert_eq!(heard(&host, "bare")?, "unavailable");
    host.close();
    Ok(())
}

/// Catches a handler that answers each refusal with two more effects: it must not
/// grow the host without end, hold its neighbour, or keep a close waiting.
#[test]
fn sim_effects_runaway_refusals_that_breed_are_bounded_and_hold_nobody() -> Outcome {
    let host = App::new("sim-runaway")
        .state::<Heard>()
        .grant(Cap::new("app.ask"))
        .provider(Serves(|_: &str, word: &str| Some(word.into())))
        .budget(
            BudgetLimits::new(0, LONG, 8),
            Clock::virtual_at(Duration::ZERO),
        )
        .route(Method::POST, "/ask", |_: &mut Heard, _: String| {
            vec![Effect::reply(200, Vec::new()), ask("a"), ask("b")]
        })
        .route(Method::GET, "/heard", |_: &mut Heard, (): ()| {
            vec![Effect::reply(200, Vec::new())]
        })
        .on(ReplyTag::new("heard"), |_: &mut Heard, _: &OnInput| {
            vec![ask("a"), ask("b")]
        })
        .start(1, 64)?;
    assert_eq!(answered(&post(&host, "runaway", "go")?)?.status(), 200);
    // Each refusal heard breeds two, so the tenant's count climbs to its ceiling.
    loop {
        let reply = send(&host, "runaway", (Method::GET, "/heard"), "")?;
        if answered(&reply)?.status() == 503 {
            break;
        }
    }
    let bred = u64::try_from(MAX_OWED)?.saturating_mul(4);
    while host.counts().effects.refused < bred {
        let reply = send(&host, "neighbour", (Method::GET, "/heard"), "")?;
        assert_eq!(answered(&reply)?.status(), 200, "the neighbour is served");
    }
    host.close();
    Ok(())
}

/// Clients of the load run.
const CLIENTS: usize = 64;

/// Requests of the load run.
const REQUESTS: u64 = 2_000;

/// The load run's app: a request asks, the answer asks for an approval, and the
/// decision tells the client whose number both carried. A refusal asks again.
fn load_app(provider: impl Provider, told: Vec<SyncSender<()>>) -> App<u64> {
    let approve = |who: &str| Effect::AwaitApproval {
        what: who.into(),
        reply_to: ReplyTag::new("approved"),
    };
    let told = Mutex::new(told);
    App::new("sim-load")
        .state::<u64>()
        .grant(Cap::new("app.ask"))
        .grant(Cap::new("app.approval"))
        .provider(provider)
        .route(Method::POST, "/run", |_: &mut u64, who: String| {
            vec![Effect::reply(202, Vec::new()), ask(&who)]
        })
        .on(
            ReplyTag::new("heard"),
            move |_: &mut u64, input: &OnInput| vec![approve(&line(input.result()))],
        )
        .on(
            ReplyTag::new("approved"),
            move |done: &mut u64, input: &OnInput| {
                *done = done.saturating_add(1);
                let who = line(input.result()).parse::<usize>();
                if let (Ok(who), Ok(told)) = (who, told.lock())
                    && let Some(client) = told.get(who)
                    && client.try_send(()).is_err()
                {
                    lgwks_std::trace::warn!(who, "sim_effects: a client was told twice");
                }
                Vec::new()
            },
        )
}

/// #816's acceptance load: 2,000 requests from 64 clients, each an ask and an
/// approval, over a mailbox smaller than the clients. The bench #789 names is not in
/// this tree, so the run is here, with a gate in place of its delays: every client
/// is answered while the first asks are still held.
#[test]
fn sim_effects_load_two_thousand_requests_from_sixty_four_clients_complete() -> Outcome {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    let provider = Serves(move |_: &str, who: &str| {
        held.hold();
        Some(who.into())
    });
    let (told, hears): (Vec<_>, Vec<_>) = (0..CLIENTS).map(|_| sync_channel::<()>(1)).unzip();
    let host = load_app(provider, told).start(2, 8)?;
    let next = AtomicU64::new(0);
    std::thread::scope(|scope| -> Outcome {
        let mut clients = Vec::new();
        for (who, hears) in hears.into_iter().enumerate() {
            let (host, next, gate) = (&host, &next, &gate);
            clients.push(scope.spawn(move || -> Result<u64, String> {
                let mut done = 0_u64;
                while next.fetch_add(1, Ordering::AcqRel) < REQUESTS {
                    let run = || -> Outcome {
                        let body = format!("\"{who}\"");
                        let path = (Method::POST, "/run");
                        let reply = send(host, &format!("t{who}"), path, &body)?;
                        let status = answered(&reply)?.status();
                        if status != 202 {
                            return Err(format!("client {who} heard {status}").into());
                        }
                        // The asks of the first round are held until one is out.
                        gate.open()?;
                        Ok(hears.recv_timeout(SAFETY)?)
                    };
                    run().map_err(|error| error.to_string())?;
                    done = done.saturating_add(1);
                }
                Ok(done)
            }));
        }
        let mut done = 0_u64;
        for client in clients {
            let ran = client.join().map_err(|_panic| "a client panicked")??;
            done = done.saturating_add(ran);
        }
        assert_eq!(done, REQUESTS);
        Ok(())
    })?;
    host.close();
    Ok(())
}
