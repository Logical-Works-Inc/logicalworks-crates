//! Fools against the order an app's author reads off one message (ADR 0134).
//!
//! Source: the order a handler writes its effects in, which consumers rely on: audit
//! then pay. A gate holds a service or a worker where a sim needs it held. The oracle
//! is what ran, in order, and what an `on` handler heard.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

use super::pool::{Answer, Feedback, Pool, Request, Seat, Work};
use super::sim_command::{Gate, LONG, Outcome, Service, settled};
use super::sim_effects::{
    Heard, Host, SAFETY, Serves, answered, ask, asking, heard, line, post, send, stall, stalling,
    tally,
};
use super::{App, CommandLimits, Effect, Method, OnInput, Principal, Provider, ReplyTag};
use crate::cap::Cap;
use crate::cell::{DynHost, MAX_MESSAGE_BYTES, ReplySlot, Room};

/// What a provider ran, in the order it ended.
type Ran = Arc<Mutex<Vec<String>>>;

/// What `ran` holds.
fn ran(ran: &Ran) -> Outcome<Vec<String>> {
    let held = ran.lock();
    Ok(held
        .map_err(|cause| format!("the list broke: {cause}"))?
        .clone())
}

/// Serves asks and commands, holding each ask at a gate.
struct Till {
    /// Held by every ask.
    gate: Arc<Gate>,
    /// Held by every command `slow`.
    slow: Arc<Gate>,
    /// What ran.
    ran: Ran,
}

impl Till {
    /// Note that `word` ran, and answer it with itself.
    fn note(&self, word: String) -> Option<Vec<u8>> {
        self.ran.lock().ok()?.push(word.clone());
        Some(word.into_bytes())
    }
}

impl Provider for Till {
    fn dispatch(&self, _: &str, effect: &Effect) -> Option<Vec<u8>> {
        let Effect::Ask { ref prompt, .. } = *effect else {
            return None;
        };
        self.gate.hold();
        self.note(prompt.to_string())
    }

    fn command(&self, _: &str, _: Option<&Principal>, body: &[u8]) -> Option<Vec<u8>> {
        let word = String::from_utf8_lossy(body);
        if word == "slow" {
            self.slow.hold();
        }
        self.note(word.into_owned())
    }
}

/// The effect `word` names: `ask:`, `pay:` for a command, or `net:` for a fetch the
/// app was never granted.
fn named(word: &str) -> Option<Effect> {
    let (kind, rest) = word.split_once(':')?;
    match kind {
        "ask" => Some(ask(rest)),
        "pay" => Some(Effect::Command {
            body: rest.as_bytes().into(),
            reply_to: ReplyTag::new("paid"),
        }),
        "net" => Some(Effect::Fetch {
            url: rest.into(),
            reply_to: ReplyTag::new("heard"),
        }),
        _ => None,
    }
}

/// An app over `provider`. `POST /do` returns the effects its body names, and the first
/// command of them holds the request.
fn selling(provider: impl Provider) -> App<Heard> {
    asking(provider)
        .grant(Cap::new("app.command"))
        .route(Method::POST, "/do", |_: &mut Heard, words: String| {
            words.split_whitespace().filter_map(named).collect()
        })
        .on(
            ReplyTag::new("paid"),
            |heard: &mut Heard, input: &OnInput| {
                let said = line(input.result());
                heard.push(said.clone());
                vec![Effect::reply(200, said.into_bytes())]
            },
        )
}

/// A host of [`selling`] over [`Till`], under `limits`.
fn till(limits: CommandLimits) -> Outcome<(Host, Arc<Gate>, Ran)> {
    till_beside(limits, &Arc::default())
}

/// [`till`], where a command `slow` is held at the gate of that name.
fn till_beside(limits: CommandLimits, slow: &Arc<Gate>) -> Outcome<(Host, Arc<Gate>, Ran)> {
    let (gate, ran) = (Arc::new(Gate::default()), Ran::default());
    let provider = Till {
        gate: Arc::clone(&gate),
        slow: Arc::clone(slow),
        ran: Arc::clone(&ran),
    };
    let host = selling(provider).command_limits(limits).start(1, 64)?;
    Ok((host, gate, ran))
}

/// `POST /do` for `tenant`.
fn order(host: &Host, tenant: &str, words: &str) -> Outcome<Arc<ReplySlot>> {
    let body = format!("\"{words}\"");
    send(host, tenant, (Method::POST, "/do"), &body)
}

/// Catches a command that runs, or is heard, before an effect its handler returned in
/// front of it: the payment lands and its audit may not. A later message is not held.
#[test]
fn sim_effects_order_a_command_waits_for_the_effects_in_front_of_it() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(1, 8, 8, LONG))?;
    let paid = order(&host, "a", "ask:audit pay:one ask:notice pay:two")?;
    gate.arrived(1)?;
    // The pool's one thread takes commands in turn, so whatever was queued before
    // these has run once they are answered. The second is of the tenant that waits.
    for tenant in ["b", "a"] {
        let other = order(&host, tenant, "pay:other")?;
        assert_eq!(answered(&other)?.into_body(), b"other");
    }
    let early = ran(&log)?;
    gate.open()?;
    assert_eq!(early, ["other", "other"], "while the audit is still held");
    assert_eq!(answered(&paid)?.into_body(), b"one");
    settled(&*host);
    let log = ran(&log)?;
    let at = |word: &str| log.iter().position(|ran| ran == word);
    assert!(at("audit") < at("one") && at("one") < at("two"), "{log:?}");
    assert!(
        at("audit") < at("notice") && at("notice") < at("two"),
        "{log:?}"
    );
    assert_eq!(log.len(), 6);
    let said = heard(&host, "a")?;
    assert!(said.starts_with("other|audit|"), "{said}");
    assert!(said.ends_with("|two"), "{said}");
    host.close();
    Ok(())
}

/// Catches a command held behind an effect that was refused for want of a cap, which
/// never ran and never will.
#[test]
fn sim_effects_order_an_effect_without_its_cap_holds_no_command() -> Outcome {
    let (host, _, log) = till(CommandLimits::new(1, 8, 1, LONG))?;
    let no_cap = order(&host, "a", "net:example pay:one")?;
    assert_eq!(answered(&no_cap)?.into_body(), b"one");
    settled(&*host);
    assert_eq!(ran(&log)?, ["one"]);
    host.close();
    Ok(())
}

/// Catches a payment that runs although the host had no room for the audit in front of
/// it. Every later command of the message is held to it too, and later requests are not.
#[test]
fn sim_effects_order_a_command_after_an_effect_with_no_room_is_not_run() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(1, 64, 1, LONG))?;
    // Eight places, however small the limits. The reply is an effect of each message too.
    answered(&post(&host, "a", "a b c d e f g")?)?;
    answered(&post(&host, "a", "h")?)?;
    gate.arrived(1)?;
    let crowded = answered(&order(&host, "a", "ask:late net:example pay:one pay:two")?);
    let beside = answered(&order(&host, "a", "pay:alone")?);
    let early = ran(&log)?;
    gate.open()?;
    assert_eq!(crowded?.status(), 503);
    assert_eq!(beside?.into_body(), b"alone");
    assert_eq!(early, ["alone"], "while the asks are still held");
    settled(&*host);
    assert_eq!(ran(&log)?.len(), 9);
    let paid = order(&host, "a", "ask:late pay:one")?;
    assert_eq!(answered(&paid)?.into_body(), b"one", "once there is room");
    host.close();
    Ok(())
}

/// Catches a host with nothing out that refuses part of one message, because its limits
/// are smaller than what a handler may return.
#[test]
fn sim_effects_order_an_idle_host_has_room_for_a_whole_message() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(1, 1, 1, LONG))?;
    gate.open()?;
    let words = ["a", "b", "c", "d", "e", "f", "g"];
    let message = format!("ask:{} pay:one", words.join(" ask:"));
    for _ in 0..10 {
        assert_eq!(answered(&order(&host, "a", &message)?)?.into_body(), b"one");
        settled(&*host);
    }
    let wanted: Vec<&str> = words.into_iter().chain(["one"]).collect();
    assert_eq!(ran(&log)?, wanted.repeat(10));
    host.close();
    Ok(())
}

/// Catches commands that wait behind slow effects and take the places of the command
/// pool: every neighbour is refused while its threads are idle.
#[test]
fn sim_effects_neighbour_waiting_commands_leave_room_for_those_that_can_run() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(4, 4, 2, LONG))?;
    let mut behind = Vec::new();
    for tenant in ["a", "b"] {
        // The last command is past the tenant's own two places, and is told at once.
        behind.push(order(&host, tenant, "ask:audit pay:one pay:two pay:over")?);
    }
    gate.arrived(2)?;
    let mut told = Vec::new();
    for _ in 0..8 {
        told.push(answered(&order(&host, "c", "pay:c")?)?.status());
    }
    let early = ran(&log)?;
    gate.open()?;
    assert_eq!(told, [200; 8]);
    assert_eq!(early, ["c"; 8], "while the audits are still held");
    for reply in &behind {
        assert_eq!(answered(reply)?.into_body(), b"one");
    }
    settled(&*host);
    for tenant in ["a", "b"] {
        // The two run beside each other, so either may be heard first.
        let said = heard(&host, tenant)?;
        assert!(
            ["unavailable|audit|one|two", "unavailable|audit|two|one"].contains(&&*said),
            "{said}"
        );
    }
    host.close();
    Ok(())
}

/// Catches a waiting command charged to the effects it waits for, or to the commands
/// that can run: a tenant allowed one of each could then never pay after an audit.
#[test]
fn sim_effects_order_a_tenant_with_one_place_can_pay_after_an_audit() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(1, 1, 1, LONG))?;
    let first = order(&host, "a", "ask:audit pay:one pay:over")?;
    gate.arrived(1)?;
    let beside = answered(&order(&host, "b", "pay:two")?);
    let early = ran(&log)?;
    gate.open()?;
    assert_eq!(beside?.into_body(), b"two");
    assert_eq!(early, ["two"], "while the audit is still held");
    assert_eq!(answered(&first)?.into_body(), b"one");
    settled(&*host);
    assert_eq!(heard(&host, "a")?, "unavailable|audit|one");
    for _ in 0..20 {
        let paid = answered(&order(&host, "a", "ask:audit pay:one")?)?;
        assert_eq!((paid.status(), paid.into_body()), (200, b"one".to_vec()));
        settled(&*host);
    }
    assert_eq!(ran(&log)?.len(), 43);
    host.close();
    Ok(())
}

/// Catches a command whose turn comes at a full pool left unanswered, run past the
/// ceiling, or kept from running once there is room.
#[test]
fn sim_effects_order_a_command_whose_turn_finds_no_place_is_told_so() -> Outcome {
    let slow = Arc::new(Gate::default());
    let (host, gate, log) = till_beside(CommandLimits::new(2, 2, 2, LONG), &slow)?;
    let paid = order(&host, "a", "ask:audit pay:one")?;
    gate.arrived(1)?;
    // Both threads and both places of the command pool.
    let beside = order(&host, "b", "pay:slow pay:slow")?;
    slow.arrived(2)?;
    gate.open()?;
    let told = answered(&paid)?;
    while tally(&host).2 == 0 {
        std::thread::yield_now();
    }
    let (early, said) = (ran(&log)?, heard(&host, "a")?);
    slow.open()?;
    assert_eq!(told.status(), 503);
    assert!(String::from_utf8(told.into_body())?.contains("retry"));
    assert_eq!(
        (&*early, &*said),
        (&["audit".to_owned()][..], "audit|unavailable")
    );
    assert_eq!(answered(&beside)?.into_body(), b"slow");
    settled(&*host);
    let later = order(&host, "a", "ask:again pay:two")?;
    assert_eq!(answered(&later)?.into_body(), b"two");
    host.close();
    Ok(())
}

/// Catches a command run after its client has stopped waiting, because the effect in
/// front of it was slow.
#[test]
fn sim_effects_order_a_command_that_waits_past_its_deadline_is_not_run() -> Outcome {
    let limits = CommandLimits::new(1, 8, 8, std::time::Duration::ZERO);
    let (host, gate, log) = till(limits)?;
    let paid = order(&host, "a", "ask:audit pay:one ask:notice")?;
    gate.arrived(1)?;
    gate.open()?;
    assert_eq!(answered(&paid)?.into_body(), b"unavailable");
    settled(&*host);
    assert_eq!(ran(&log)?, ["audit", "notice"]);
    assert_eq!(heard(&host, "a")?, "audit|unavailable|notice");
    host.close();
    Ok(())
}

/// Counts the answers a pool feeds back and drops them; the first may bring its
/// thread down.
struct Counts {
    /// Whether the next answer panics.
    breaks: AtomicBool,
    /// Told of every other answer.
    fed: SyncSender<bool>,
}

impl Counts {
    /// A feedback that tells `fed`, and whose first answer panics when `breaks`.
    fn new(fed: SyncSender<bool>, breaks: bool) -> Arc<Self> {
        let breaks = AtomicBool::new(breaks);
        Arc::new(Self { breaks, fed })
    }

    /// Note an answer, or an effect dropped unrun.
    fn note(&self, fed: bool) {
        if self.fed.try_send(fed).is_err() {
            lgwks_std::trace::debug!(fed, "sim: nobody counts");
        }
    }
}

impl Feedback for Counts {
    fn feed(&self, _answer: Answer, _room: Room) {
        if self.breaks.swap(false, Ordering::AcqRel) {
            std::panic::resume_unwind(Box::new("the thread ends here"));
        }
        self.note(true);
    }

    fn refuse(&self, answer: Answer, room: Room) {
        self.feed(answer, room);
    }

    fn unfed(&self) {
        self.note(false);
    }
}

/// `work` for tenant `a`, settling `slot`.
fn handed(work: Work, slot: &Arc<ReplySlot>) -> Request<'static> {
    Request {
        tenant: "a",
        asker: None,
        work,
        reply_to: ReplyTag::new("done"),
        seat: Seat {
            slot: Arc::clone(slot),
            client: true,
        },
    }
}

/// Catches a close that leaves a command waiting behind an effect: it is told `503`
/// once that effect ends, and is never run.
#[test]
fn sim_effects_order_a_close_answers_a_command_that_still_waits() -> Outcome {
    let (gate, log) = (Arc::new(Gate::default()), Ran::default());
    let provider = Arc::new(Till {
        gate: Arc::clone(&gate),
        slow: Arc::default(),
        ran: Arc::clone(&log),
    });
    let (fed, hears) = sync_channel(16);
    let counts = Counts::new(fed, false);
    let limits = CommandLimits::new(1, 8, 8, LONG);
    let commands = Pool::start(
        "command",
        &limits,
        Arc::<Till>::clone(&provider),
        Arc::<Counts>::clone(&counts),
    )?;
    let effects = Pool::start("effect", &limits, provider, counts)?;
    let slots: Vec<Arc<ReplySlot>> = (0..3).map(|_| Arc::new(ReplySlot::new())).collect();
    for (at, slot) in slots.iter().enumerate() {
        let sent = if at == 0 {
            effects.hand(handed(Work::Effect(ask("audit")), slot))
        } else {
            commands.hand_after(handed(Work::Command(Box::default()), slot), &effects)
        };
        assert!(sent.is_ok(), "within the ceilings");
    }
    gate.arrived(1)?;
    commands.close();
    gate.open()?;
    effects.close();
    for slot in slots.iter().skip(1) {
        assert_eq!(answered(slot)?.status(), 503);
    }
    assert_eq!(ran(&log)?, ["audit"]);
    let mut heard: Vec<bool> = hears.try_iter().collect();
    heard.sort_unstable();
    assert_eq!(heard, [false, false, true], "each is counted once");
    Ok(())
}

/// Catches a tenant whose later effects never run because the thread that served the
/// one before them ended without passing its turn on.
#[test]
fn sim_effects_pulled_plug_a_dying_thread_passes_its_tenants_turn_on() -> Outcome {
    let (gate, log) = (Arc::new(Gate::default()), Ran::default());
    let provider = Till {
        gate: Arc::clone(&gate),
        slow: Arc::default(),
        ran: Arc::clone(&log),
    };
    let (fed, hears) = sync_channel(16);
    let counts = Counts::new(fed, true);
    let limits = CommandLimits::new(2, 8, 8, LONG);
    let pool = Pool::start("effect", &limits, Arc::new(provider), counts)?;
    for word in ["one", "two", "three"] {
        let slot = Arc::new(ReplySlot::new());
        assert!(pool.hand(handed(Work::Effect(ask(word)), &slot)).is_ok());
    }
    gate.arrived(1)?;
    gate.open()?;
    for _ in 0..2 {
        assert!(hears.recv_timeout(SAFETY)?, "it ran and was fed back");
    }
    assert_eq!(ran(&log)?, ["one", "two", "three"]);
    pool.close();
    Ok(())
}

/// Catches a tenant whose later effects never run, or a pool that loses its thread,
/// because telling of a command that came too late went wrong.
#[test]
fn sim_effects_pulled_plug_a_fault_as_a_command_starts_costs_no_turn_and_no_thread() -> Outcome {
    let (gate, log) = (Arc::new(Gate::default()), Ran::default());
    let provider = Arc::new(Till {
        gate: Arc::clone(&gate),
        slow: Arc::default(),
        ran: Arc::clone(&log),
    });
    let (fed, hears) = sync_channel(16);
    // One thread, and a deadline that any command which waited is past.
    let limits = CommandLimits::new(1, 8, 8, std::time::Duration::ZERO);
    let served: Arc<dyn Provider> = Arc::<Till>::clone(&provider);
    let commands = Pool::start("command", &limits, served, Counts::new(fed.clone(), true))?;
    let effects = Pool::start("effect", &limits, provider, Counts::new(fed, false))?;
    let slots = [(); 3].map(|()| Arc::new(ReplySlot::new()));
    let [ref first, ref late, ref second] = slots;
    assert!(
        effects
            .hand(handed(Work::Effect(ask("one")), first))
            .is_ok()
    );
    let waits = handed(Work::Command(Box::default()), late);
    assert!(commands.hand_after(waits, &effects).is_ok());
    assert!(
        effects
            .hand(handed(Work::Effect(ask("two")), second))
            .is_ok()
    );
    gate.arrived(1)?;
    gate.open()?;
    for _ in 0..2 {
        assert!(hears.recv_timeout(SAFETY)?, "it ran and was fed back");
    }
    assert_eq!(ran(&log)?, ["one", "two"]);
    commands.close();
    effects.close();
    Ok(())
}

/// Pins the order a request's reply has with its own effects: the client can hear it
/// before any of them has started. A command in place of the reply waits.
#[test]
fn sim_effects_order_a_reply_is_heard_before_its_own_effects_run() -> Outcome {
    let (host, gate, log) = till(CommandLimits::new(1, 8, 8, LONG))?;
    answered(&post(&host, "a", "first")?)?;
    gate.arrived(1)?;
    // The pool's one thread is held, so this ask cannot have started.
    let told = answered(&post(&host, "b", "second")?);
    let early = ran(&log)?;
    let paid = order(&host, "b", "ask:third pay:done")?;
    gate.open()?;
    assert_eq!(told?.status(), 200);
    assert!(early.is_empty(), "{early:?}");
    assert_eq!(answered(&paid)?.into_body(), b"done");
    assert!(ran(&log)?.iter().any(|word| word == "third"));
    settled(&*host);
    assert_eq!(heard(&host, "b")?, "second|third|done");
    host.close();
    Ok(())
}

/// Catches an answer that overtakes the refusal its tenant was owed for the effect
/// before it: a handler that pairs answers with asks by order names both wrongly.
#[test]
fn sim_effects_order_an_answer_stays_behind_the_refusal_before_it() -> Outcome {
    /// Tenants whose refusals come first: more than a worker hears of at a time.
    const OTHERS: u64 = 60;
    let [mine, others, worker] = [(); 3].map(|()| Arc::new(Gate::default()));
    let (held_mine, held_others) = (Arc::clone(&mine), Arc::clone(&others));
    let provider = Serves(move |tenant: &str, word: &str| {
        match tenant {
            "ordered" => held_mine.hold(),
            _ => held_others.hold(),
        }
        match word {
            "giant" => Some(vec![b'x'; MAX_MESSAGE_BYTES.saturating_add(1)]),
            _ => Some(word.into()),
        }
    });
    let host = stalling(asking(provider), &worker)
        .patience(LONG)
        .start(1, 1)?;
    answered(&post(&host, "ordered", "giant two")?)?;
    for other in 0..OTHERS {
        answered(&post(&host, &format!("other-{other}"), "giant")?)?;
    }
    let stalled = stall(&host, &worker)?;
    others.open()?;
    while tally(&host).2 < OTHERS {
        std::thread::yield_now();
    }
    mine.open()?;
    while !host.is_awaited("ordered") {
        std::thread::yield_now();
    }
    // Every refusal is out and the worker is held, so this shows where they went. What
    // is heard below would not: the worker may empty the lane before "two" is queued.
    let aside = host.is_owing("ordered");
    worker.open()?;
    answered(&stalled)?;
    assert!(
        !aside,
        "a lost answer's refusal left its place in the mailbox"
    );
    settled(&*host);
    assert_eq!(heard(&host, "ordered")?, "refused app.answer|two");
    host.close();
    Ok(())
}

/// Catches a tenant dropped for a newcomer while the refusal of its lost answer is on
/// its way: the refusal would find a full host, and no handler would hear it.
#[test]
fn sim_effects_neighbour_a_lost_answer_keeps_its_tenants_place_until_it_is_heard() -> Outcome {
    let [service, worker] = [(); 2].map(|()| Arc::new(Gate::default()));
    let held = Arc::clone(&service);
    let provider = Service(move |_: &str, _: Option<&Principal>, _: &[u8]| {
        held.hold();
        Some(vec![b'x'; MAX_MESSAGE_BYTES.saturating_add(1)])
    });
    let host = stalling(selling(provider), &worker)
        .route(Method::POST, "/keep", |heard: &mut Heard, word: String| {
            heard.push(word);
            vec![Effect::reply(200, Vec::new())]
        })
        .tenants(1)
        .start(1, 64)?;
    let paid = order(&host, "asker", "pay:giant")?;
    service.arrived(1)?;
    let stalled = send(&host, "asker", (Method::POST, "/stall"), "\"stall\"")?;
    worker.arrived(1)?;
    let newcomer = send(&host, "newcomer", (Method::POST, "/keep"), "\"mine\"")?;
    service.open()?;
    settled(&*host);
    let told = answered(&paid);
    worker.open()?;
    assert_eq!(told?.status(), 502, "told while the worker is still held");
    answered(&stalled)?;
    assert_eq!(answered(&newcomer)?.status(), 503, "the one place is taken");
    assert_eq!(heard(&host, "asker")?, "refused app.answer");
    host.close();
    Ok(())
}

/// Catches an answer thrown away beside a worker that makes progress: the messages of
/// a batch it has served must not keep their places until the whole batch is done.
#[test]
fn sim_effects_queue_jumper_a_worker_in_a_full_batch_makes_room_as_it_goes() -> Outcome {
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    let (arrives, arrived) = sync_channel::<()>(8);
    let (go, goes) = sync_channel::<()>(8);
    let goes = Mutex::new(goes);
    let app: App<Heard> = asking(Serves(move |_: &str, word: &str| {
        held.hold();
        Some(word.into())
    }))
    .route(Method::POST, "/step", move |_: &mut Heard, word: String| {
        // The check at start probes this handler with an empty body.
        if word == "step"
            && arrives.try_send(()).is_ok()
            && let Ok(goes) = goes.lock()
            && goes.recv().is_err()
        {
            lgwks_std::trace::debug!("sim: the steps ended early");
        }
        vec![Effect::reply(200, Vec::new())]
    })
    .patience(SAFETY);
    let host = app.start(1, 3)?;
    let step = || send(&host, "walker", (Method::POST, "/step"), "\"step\"");
    answered(&post(&host, "patient", "word")?)?;
    gate.arrived(1)?;
    let mut steps = vec![step()?];
    arrived.recv_timeout(SAFETY)?;
    steps.extend([step()?, step()?]);
    go.send(())?;
    // The worker now has a batch of two, and one more message fills the mailbox.
    arrived.recv_timeout(SAFETY)?;
    steps.push(step()?);
    gate.open()?;
    while !host.is_awaited("patient") {
        std::thread::yield_now();
    }
    go.send(())?;
    // One of the batch is served and the other is held.
    arrived.recv_timeout(SAFETY)?;
    settled(&*host);
    let early = tally(&host);
    for _ in 0..2 {
        go.send(())?;
    }
    assert_eq!(early, (1, 1, 0), "the answer took the place it freed");
    for reply in steps {
        assert_eq!(answered(&reply)?.status(), 200);
    }
    assert_eq!(heard(&host, "patient")?, "word");
    host.close();
    Ok(())
}
