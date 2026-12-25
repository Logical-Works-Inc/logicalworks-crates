//! An app's approval, parked in a store and decided through a host (#791, ADR 0134).
//!
//! Source: `App::approvals`: a wait the provider leaves open is decidable through
//! `Host::decide` over the same store. A gate holds the provider, so nothing races.

use std::sync::Mutex;
use std::sync::mpsc::{SyncSender, sync_channel};

use lgwks_runtime::app::{App, Effect, EffectResult, Method, OnInput, Provider, ReplyTag};
use lgwks_runtime::cap::Cap;
use lgwks_runtime::script::{ApprovalDecision, DecisionError};
use lgwks_runtime::task::Host;

use crate::app::{JourneyFailed, serve_app};
use crate::scratch::Scratch;

/// An approver that has not decided: it answers nothing, once it is let go.
struct Undecided<F>(F);

impl<F: Fn() + Send + Sync + 'static> Provider for Undecided<F> {
    fn dispatch(&self, _: &str, _: &Effect) -> Option<Vec<u8>> {
        (self.0)();
        None
    }
}

/// `POST /ship` answers `202` and awaits an approval; `GET /told` counts the answers
/// that left it open.
fn shipping(host: &Host) -> Result<App<u64>, JourneyFailed> {
    let store = host
        .run_store()
        .cloned()
        .ok_or_else(|| broke("no run store"))?;
    Ok(App::new("shipping")
        .state::<u64>()
        .grant(Cap::new("app.approval"))
        .approvals(store)
        .route(Method::POST, "/ship", |_: &mut u64, what: String| {
            vec![
                Effect::reply(202, b"asked".to_vec()),
                Effect::AwaitApproval {
                    what: what.into(),
                    reply_to: ReplyTag::new("decided"),
                },
            ]
        })
        .route(Method::GET, "/told", |told: &mut u64, (): ()| {
            vec![Effect::reply(200, told.to_string().into_bytes())]
        })
        .on(
            ReplyTag::new("decided"),
            |told: &mut u64, input: &OnInput| {
                *told = told.saturating_add(u64::from(matches!(
                    *input.result(),
                    EffectResult::Unavailable
                )));
                Vec::new()
            },
        ))
}

/// `what` went wrong, said before the journey fails on it.
fn broke(what: impl std::fmt::Display) -> JourneyFailed {
    lgwks_std::trace::warn!(%what, "app_approvals: the journey broke");
    JourneyFailed::Verdict(what.to_string())
}

/// [`broke`] as the journey's end.
fn refuse<T>(what: impl std::fmt::Display) -> Result<T, JourneyFailed> {
    lgwks_std::trace::warn!(%what, "app_approvals: the host answered otherwise");
    Err(JourneyFailed::Verdict(what.to_string()))
}

/// The names of the approvals `host` has pending.
fn pending(host: &Host) -> Result<Vec<String>, JourneyFailed> {
    let listed = host.pending(10).map_err(broke)?;
    Ok(listed.iter().map(|park| park.name().to_owned()).collect())
}

/// Approve the one approval pending on `host`, which nobody has decided before.
fn approve(host: &Host) -> Result<(), JourneyFailed> {
    let listed = host.pending(10).map_err(broke)?;
    let [ref park] = *listed else {
        return refuse(format!("{} approvals are pending", listed.len()));
    };
    let decide = || {
        host.decide(
            park.id(),
            ApprovalDecision::approve("operator", *park.digest()),
        )
    };
    decide().map_err(broke)?;
    match decide() {
        Err(DecisionError::AlreadyDecided { .. }) => Ok(()),
        other => refuse(format!("a second decision was {other:?}")),
    }
}

/// Catches an app with a store and no provider whose approvals are never parked.
#[test]
fn an_approval_with_no_provider_is_parked_for_a_host_to_decide()
-> Result<(), Box<dyn std::error::Error>> {
    let scratch = Scratch::new("app-approval-bare")?;
    let host = Host::builder("acme")?.run_store(scratch.path())?.build()?;
    serve_app(shipping(&host)?, |client| {
        client.answers("POST", "/t/acme/ship", b"\"v1\"", 202, "asked")?;
        client.comes_to("/t/acme/told", "1")?;
        assert_eq!(pending(&host)?, ["v1"]);
        approve(&host)
    })
}

/// Pins that the client's answer does not say the approval is parked: it is there once
/// the provider has left it open, and the handler hears after that.
#[test]
fn an_approval_is_findable_once_its_handler_hears_and_not_with_the_reply()
-> Result<(), Box<dyn std::error::Error>> {
    let scratch = Scratch::new("app-approval-held")?;
    let host = Host::builder("acme")?.run_store(scratch.path())?.build()?;
    let (go, held): (SyncSender<()>, _) = sync_channel(1);
    let held = Mutex::new(held);
    let provider = Undecided(move || {
        if held.lock().is_ok_and(|held| held.recv().is_err()) {
            lgwks_std::trace::debug!("app_approvals: nobody lets the approver go");
        }
    });
    serve_app(shipping(&host)?.provider(provider), |client| {
        client.answers("POST", "/t/acme/ship", b"\"v2\"", 202, "asked")?;
        let early = pending(&host)?;
        go.send(()).map_err(broke)?;
        assert!(early.is_empty(), "{early:?}");
        client.comes_to("/t/acme/told", "1")?;
        assert_eq!(pending(&host)?, ["v2"]);
        approve(&host)
    })
}
