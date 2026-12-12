//! Seeded audit-outage campaigns (the D18 gap: durable audit storage and sink
//! backpressure; ADR 0114).
//!
//! The sink refuses records at seeded steps. The broker must answer each
//! decision it could not record with `BrokerError::Unaudited` and keep
//! nothing that decision would have granted. It must deliver nothing it did
//! not record, and let every revocation stand. The model is independent of the
//! broker. A run holds only the widgets, subscriptions and taps whose
//! admission came back `Ok`. Every delivery a collector heard must be a route
//! the sink recorded, and the routes recorded are exactly the emits that came
//! back `Ok`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use drishti::canvas_protocol::Capability;
use drishti::native_host::broker::{
    AuditFault, BrokerError, Limit, Reach, RegisteredHandle, SignedMlGrant, TapEvent, TapListener,
};
use drishti::native_host::governance::GovernanceStore;
use drishti::native_host::protocol::{JsonValue, PartialIntent, SignalEnvelope, SignalPattern};
use drishti::native_host::telemetry::TelemetryTap;
use lgwks_std::id::Uuid;

use crate::broker_shared::{
    Harness, SESSION_ONE, collector, lock_recover, lock_vec, register, session, tap_own,
};
use crate::fixtures::ensure;
use crate::rng::{SimRng, TraceHash};

/// What one collector heard.
type Heard = Arc<Mutex<Vec<SignalEnvelope>>>;

/// The one tenant every campaign runs in.
const TENANT: &str = "tenant";

/// The seeds one campaign sweeps; each runs twice for one trace hash.
const SEEDS: u64 = 300;

/// The refusal a record the sink would not keep comes back as.
fn unaudited() -> BrokerError {
    BrokerError::Unaudited(AuditFault::Unavailable(String::from("sim: store down")))
}

/// What a campaign holds: only what the broker admitted with a record, and
/// the listeners whose admission it refused.
#[derive(Default)]
struct Model {
    /// Widgets admitted and not yet revoked.
    widgets: Vec<RegisteredHandle>,
    /// Collectors of admitted subscriptions.
    heard: Vec<Heard>,
    /// Collectors of refused subscriptions: each must stay empty.
    ghosts: Vec<Heard>,
    /// Events heard by taps whose admission was refused: must stay zero.
    ghost_taps: Arc<AtomicUsize>,
    /// Signal ids of the emits that came back `Ok`.
    routed: BTreeSet<String>,
}

impl Model {
    /// Every envelope the admitted collectors heard.
    fn delivered(&self) -> usize {
        self.heard.iter().map(|slot| lock_vec(slot).len()).sum()
    }
}

/// A catch-all pattern.
fn everything() -> SignalPattern {
    SignalPattern::new(String::from("**"), None)
}

/// An outcome as the trace records it.
fn verdict<T>(outcome: &Result<T, BrokerError>) -> String {
    match *outcome {
        Ok(_) => String::from("ok"),
        Err(ref error) => error.to_string(),
    }
}

/// Require `outcome` to be exactly the unaudited refusal when the sink
/// refused. With the sink keeping records, an admission or a policy refusal
/// (a full registry, a rate limit) stands, and `Unaudited` is a fault.
/// `Some` is an admission; `None` is any refusal, which must grant nothing.
fn judged<T>(
    outcome: Result<T, BrokerError>,
    refusing: bool,
    what: &str,
) -> Result<Option<T>, String> {
    match (outcome, refusing) {
        (Ok(value), false) => Ok(Some(value)),
        (Err(error), true) if error == unaudited() => Ok(None),
        (Err(error), false) if !matches!(error, BrokerError::Unaudited(_)) => Ok(None),
        (Ok(_), true) => {
            lgwks_std::trace::debug!(what, "judged: admitted without a record");
            Err(format!("{what} was admitted without a record"))
        }
        (Err(error), _) => {
            lgwks_std::trace::debug!(what, %error, "judged: an unexpected refusal");
            Err(format!("{what} answered {error}"))
        }
    }
}

/// A seeded ML grant for the campaign tenant.
fn ml_grant(seed: u64) -> SignedMlGrant {
    let id = Uuid::from(u128::from(seed).to_le_bytes());
    let capabilities = vec![Capability::TapeRead];
    SignedMlGrant::new(id, String::from(TENANT), capabilities, 9_999, 1_000, vec![])
}

/// With the sink keeping records, the tenant's whole ML capacity registers and
/// revokes: a refused registration left no peer behind.
fn ml_capacity_is_whole(harness: &Harness, seed: u64) -> Result<(), String> {
    let mut peers = Vec::new();
    for index in 0..Limit::MlPeersPerTenant.cap() {
        let offset = u64::try_from(index).map_err(|error| error.to_string())?;
        let peer = harness
            .broker()
            .register_ml_peer(
                ml_grant(seed.wrapping_add(offset)),
                session(TENANT, SESSION_ONE)?,
            )
            .map_err(|error| format!("ML capacity lost to a refused record: {error}"))?;
        peers.push(peer);
    }
    for peer in &peers {
        harness.broker().unregister_ml_peer(peer);
    }
    Ok(())
}

/// Subscribe a collector; a refused subscription's collector is a ghost.
fn subscribe(
    harness: &Harness,
    model: &mut Model,
    handle: &RegisteredHandle,
    refusing: bool,
) -> Result<String, String> {
    let slot: Heard = Arc::new(Mutex::new(Vec::new()));
    let outcome = harness
        .broker()
        .subscribe(handle, everything(), collector(&slot));
    let trace = verdict(&outcome);
    match judged(outcome, refusing, "a subscription")? {
        Some(_) => model.heard.push(slot),
        None => model.ghosts.push(slot),
    }
    Ok(trace)
}

/// Emit once; an unrecorded emit reaches no collector.
fn emit(
    harness: &Harness,
    model: &mut Model,
    handle: &RegisteredHandle,
    refusing: bool,
) -> Result<String, String> {
    let before = model.delivered();
    let outcome = harness.broker().emit(handle, "sim.tick", JsonValue::Null);
    let trace = verdict(&outcome);
    match judged(outcome, refusing, "an emit")? {
        Some(sent) => {
            let fresh = model.routed.insert(sent.signal_id().to_owned());
            ensure(fresh, || {
                String::from("the broker stamped one signal id twice")
            })?;
        }
        None => ensure(model.delivered() == before, || {
            String::from("an unrecorded route was delivered")
        })?,
    }
    Ok(trace)
}

/// Tap the caller's scope; a refused tap counts into the ghost counter.
fn tap(
    harness: &Harness,
    model: &Model,
    handle: &RegisteredHandle,
    refusing: bool,
) -> Result<String, String> {
    let counter = if refusing {
        Arc::clone(&model.ghost_taps)
    } else {
        Arc::new(AtomicUsize::new(0))
    };
    let listener: TapListener = Arc::new(move |_: TapEvent| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let outcome = harness.broker().tap(handle, Reach::Own, listener);
    let trace = verdict(&outcome);
    judged(outcome, refusing, "a tap")?;
    Ok(trace)
}

/// Unregister; the revocation stands whether or not its record landed.
fn revoke(
    harness: &Harness,
    model: &mut Model,
    handle: &RegisteredHandle,
    refusing: bool,
) -> Result<String, String> {
    harness.broker().unregister(handle);
    model.widgets.retain(|held| held.nonce() != handle.nonce());
    harness.refuse_audit(false);
    let after = harness.broker().emit(handle, "sim.tick", JsonValue::Null);
    ensure(after == Err(BrokerError::InvalidHandle), || {
        format!("a revocation must stand even when its record is refused: {after:?}")
    })?;
    Ok(format!("revoked:{refusing}"))
}

/// Register the command bar; a refused one leaves the slot free.
fn command_bar(harness: &Harness, refusing: bool) -> Result<String, String> {
    let broker = harness.broker();
    let outcome = broker.register_command_bar(session(TENANT, SESSION_ONE)?);
    let trace = verdict(&outcome);
    if let Some(bar) = judged(outcome, refusing, "a command bar")? {
        broker.unregister_command_bar(&bar);
    }
    harness.refuse_audit(false);
    let bar = broker
        .register_command_bar(session(TENANT, SESSION_ONE)?)
        .map_err(|error| format!("a refused bar kept the slot: {error}"))?;
    broker.unregister_command_bar(&bar);
    Ok(trace)
}

/// Register an ML peer; a refused one leaves the tenant's capacity whole.
fn ml_peer(harness: &Harness, refusing: bool, index: u64) -> Result<String, String> {
    let broker = harness.broker();
    let outcome = broker.register_ml_peer(ml_grant(index), session(TENANT, SESSION_ONE)?);
    let trace = verdict(&outcome);
    if let Some(peer) = judged(outcome, refusing, "an ML peer")? {
        broker.unregister_ml_peer(&peer);
    }
    harness.refuse_audit(false);
    ml_capacity_is_whole(harness, index.wrapping_mul(64))?;
    Ok(trace)
}

/// Register a widget; a refused one leaves its id free to register again.
fn widget(
    harness: &Harness,
    model: &mut Model,
    refusing: bool,
    index: u64,
) -> Result<String, String> {
    let name = format!("widget.{index}");
    match register(harness, &name, TENANT, SESSION_ONE) {
        Ok(_) if refusing => {
            lgwks_std::trace::debug!(index, "widget: admitted without a record");
            Err(String::from("a widget was admitted without a record"))
        }
        Ok(handle) => {
            model.widgets.push(handle);
            Ok(String::from("ok"))
        }
        Err(refusal) if refusing => {
            let expected = format!("register failed: {}", unaudited());
            ensure(refusal == expected, || {
                format!("a widget answered {refusal}")
            })?;
            harness.refuse_audit(false);
            let again = register(harness, &name, TENANT, SESSION_ONE)
                .map_err(|error| format!("{error} after {refusal}: the id stayed reserved"))?;
            model.widgets.push(again);
            Ok(refusal)
        }
        Err(refusal) if refusal.contains("unaudited") => {
            lgwks_std::trace::debug!(index, %refusal, "widget: a kept record still refused");
            Err(format!("a kept record still answered {refusal}"))
        }
        Err(refusal) => Ok(refusal),
    }
}

/// One seeded step: draw an operation, run it with the sink refusing or
/// keeping, and judge the answer against the model.
fn step(
    harness: &Harness,
    model: &mut Model,
    random: &mut SimRng,
    index: u64,
) -> Result<String, String> {
    let refusing = random.below(3) == 0;
    let pick = model
        .widgets
        .get(random.below_len(model.widgets.len()))
        .cloned();
    harness.refuse_audit(refusing);
    let trace = match (random.below(7), pick) {
        (1, Some(handle)) => subscribe(harness, model, &handle, refusing),
        (2, Some(handle)) => emit(harness, model, &handle, refusing),
        (3, Some(handle)) => tap(harness, model, &handle, refusing),
        (4, Some(handle)) => revoke(harness, model, &handle, refusing),
        (5, _) => command_bar(harness, refusing),
        (6, _) => ml_peer(harness, refusing, index),
        _ => widget(harness, model, refusing, index),
    };
    harness.refuse_audit(false);
    trace
}

/// One campaign: 160 seeded steps, then the end-state invariants.
fn run(seed: u64) -> Result<u64, String> {
    let harness = Harness::seeded(seed);
    let mut random = SimRng::seed(seed);
    let mut model = Model::default();
    let mut trace = TraceHash::new();
    trace.mix_u64(seed);
    for index in 0..160_u64 {
        let seen = step(&harness, &mut model, &mut random, index)
            .map_err(|fault| format!("seed {seed} step {index}: {fault}"))?;
        trace.mix_str(&seen);
    }
    let ghosts_heard: usize = model.ghosts.iter().map(|slot| lock_vec(slot).len()).sum();
    ensure(ghosts_heard == 0, || {
        format!("seed {seed}: refused subscriptions heard {ghosts_heard} envelopes")
    })?;
    let ghost_taps = model.ghost_taps.load(Ordering::SeqCst);
    ensure(ghost_taps == 0, || {
        format!("seed {seed}: refused taps heard {ghost_taps} events")
    })?;
    let recorded: BTreeSet<String> = harness.audited().into_iter().collect();
    ensure(recorded == model.routed, || {
        format!("seed {seed}: the route records are not exactly the admitted emits")
    })?;
    let unrecorded = model
        .heard
        .iter()
        .flat_map(|slot| lock_vec(slot).clone())
        .filter(|envelope| !recorded.contains(envelope.signal_id()))
        .count();
    ensure(unrecorded == 0, || {
        format!("seed {seed}: {unrecorded} deliveries have no route record")
    })?;
    trace.mix_len(model.routed.len());
    Ok(trace.finish())
}

/// Every decision the sink could not record is refused and undone, every
/// revocation stands, and nothing is delivered without its record, over
/// 300 seeds, each replayed for one trace hash.
#[test]
fn sim_broker_refuses_every_decision_its_sink_cannot_record() -> Result<(), String> {
    let mut hashes = BTreeSet::new();
    for seed in 0..SEEDS {
        let first = run(seed)?;
        ensure(run(seed)? == first, || {
            format!("seed {seed} diverged on replay")
        })?;
        hashes.insert(first);
    }
    ensure(hashes.len() > 1, || {
        String::from("distinct seeds must diverge")
    })
}

/// A denial is a decision too: an emit from a retired handle whose denial the
/// sink will not record answers `Unaudited`, never a bare `InvalidHandle`
/// (Opus review of #1243, `emit.rs` `audit_denial(..)?`).
#[test]
fn an_unrecorded_denial_answers_unaudited() -> Result<(), String> {
    let harness = Harness::valid();
    let handle = register(&harness, "widget.retired", TENANT, SESSION_ONE)?;
    harness.broker().unregister(&handle);
    harness.refuse_audit(true);
    let emitted = harness.broker().emit(&handle, "a.b", JsonValue::Null);
    harness.refuse_audit(false);
    ensure(emitted.as_ref().err() == Some(&unaudited()), || {
        format!("an unrecorded denial answered {emitted:?}")
    })
}

/// A telemetry start the tap may not make is denied, and a denial the sink
/// will not record answers `Unaudited` (Opus review of #1243, `telemetry.rs`
/// `deny_handle(..)?`).
#[test]
fn an_unrecorded_telemetry_denial_answers_unaudited() -> Result<(), String> {
    let harness = Harness::valid();
    let handle = register(&harness, "widget.telemetry", TENANT, SESSION_ONE)?;
    let store = GovernanceStore::open_in_memory().map_err(|error| format!("store: {error}"))?;
    let tap = TelemetryTap::new(store, vec![], 8).map_err(|error| format!("tap: {error}"))?;
    harness.refuse_audit(true);
    let started = tap.start(harness.broker(), &handle);
    harness.refuse_audit(false);
    ensure(started.as_ref().err() == Some(&unaudited()), || {
        format!("an unrecorded telemetry denial answered {started:?}")
    })
}

/// Flood `send` until its bucket throttles three times, refuse the next
/// route's record, then land one: `watcher`'s own tap must hear the three with
/// the route that landed, since the refused route delivered nothing.
fn refused_route_keeps_three<T>(
    harness: &Harness,
    watcher: &RegisteredHandle,
    mut send: impl FnMut() -> Result<T, BrokerError>,
) -> Result<(), String> {
    let counts = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&counts);
    let listener: TapListener = Arc::new(move |event: TapEvent| {
        lock_recover(&heard).push(event.rate_limited_count());
    });
    tap_own(harness, watcher, listener)?;
    let mut throttled = 0_u64;
    for _ in 0..1_000 {
        match send() {
            Ok(_) => {}
            Err(BrokerError::RateLimited) => throttled = throttled.saturating_add(1),
            Err(other) => {
                lgwks_std::trace::debug!(%other, throttled, "a flood send was refused");
                return Err(format!("a flood answered {other}"));
            }
        }
        if throttled == 3 {
            break;
        }
    }
    ensure(throttled == 3, || {
        String::from("the bucket never throttled")
    })?;
    harness
        .time()
        .set(harness.time().get().saturating_add(1_000));
    harness.refuse_audit(true);
    let refused = send().map(drop);
    harness.refuse_audit(false);
    ensure(refused == Err(unaudited()), || {
        format!("a refused route answered {refused:?}")
    })?;
    send().map_err(|error| format!("the next route failed: {error}"))?;
    let last = lock_recover(&counts).last().copied();
    ensure(last == Some(3), || {
        format!("the landed route carried {last:?} throttled sends, not 3")
    })
}

/// The emits a token bucket throttled reach a tap with the next route that
/// lands. A route the sink refuses delivers nothing, so it must hand the count
/// on rather than spend it (Opus review of #1243, `emit.rs` `*slot = 0`).
#[test]
fn a_refused_route_keeps_the_throttled_count() -> Result<(), String> {
    let harness = Harness::valid();
    let handle = register(&harness, "widget.flood", TENANT, SESSION_ONE)?;
    let broker = harness.broker();
    refused_route_keeps_three(&harness, &handle, || {
        broker.emit(&handle, "a.b", JsonValue::Null)
    })
}

/// A refused revocation changed nothing, so it is a denial like any other: an
/// `untap` or `unsubscribe` of an id the caller does not hold, whose denial the
/// sink will not record, answers `Unaudited`, never a bare `InvalidHandle`
/// (Opus review of #1243, `inspect.rs` and `emit.rs` `record_revocation`).
#[test]
fn an_unrecorded_refused_revocation_answers_unaudited() -> Result<(), String> {
    let harness = Harness::valid();
    let handle = register(&harness, "widget.revoker", TENANT, SESSION_ONE)?;
    let broker = harness.broker();
    let listener: TapListener = Arc::new(|event: TapEvent| drop(event));
    let tapped = broker
        .tap(&handle, Reach::Own, listener)
        .map_err(|error| format!("tap: {error}"))?;
    broker
        .untap(&handle, &tapped)
        .map_err(|error| format!("untap: {error}"))?;
    let slot: Heard = Arc::new(Mutex::new(Vec::new()));
    let held = broker
        .subscribe(&handle, everything(), collector(&slot))
        .map_err(|error| format!("subscribe: {error}"))?;
    broker
        .unsubscribe(&handle, &held)
        .map_err(|error| format!("unsubscribe: {error}"))?;
    harness.refuse_audit(true);
    let untapped = broker.untap(&handle, &tapped);
    let unsubscribed = broker.unsubscribe(&handle, &held);
    harness.refuse_audit(false);
    ensure(
        untapped == Err(unaudited()) && unsubscribed == Err(unaudited()),
        || format!("unrecorded refused revocations answered {untapped:?} and {unsubscribed:?}"),
    )
}

/// The intent path keeps its throttled count through a refused route, as the
/// widget path does (Opus review of #1243, `emit.rs` intent restore untested).
#[test]
fn a_refused_intent_route_keeps_the_throttled_count() -> Result<(), String> {
    let harness = Harness::valid();
    let watcher = register(&harness, "widget.watcher", TENANT, SESSION_ONE)?;
    let broker = harness.broker();
    let bar = broker
        .register_command_bar(session(TENANT, SESSION_ONE)?)
        .map_err(|error| format!("command bar: {error}"))?;
    refused_route_keeps_three(&harness, &watcher, || {
        let find = String::from("intent.find");
        broker.emit_intent(
            &bar,
            PartialIntent::new(find, JsonValue::Null, String::from("/find")),
        )
    })
}
