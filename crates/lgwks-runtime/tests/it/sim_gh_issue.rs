//! Simulation family: `act gh::issue` under seeded receivers, reruns and
//! tenants.
//!
//! Each receiver has a test: one answers, one loses the answer after holding the
//! issue, one is killed between the POST and its reply, one rejects the create, and
//! the others answer or lose the answer while their listing lags. A seed draws how
//! many times each of two tenants reruns its open and the order they take turns.
//! Both tenants open on one repository under their own keys, so each tenant's scan
//! reads past the other's unlisted issues. The model is the rule the action
//! promises: one key, at most one held issue, whatever the reruns and however long
//! the listing lags; a rejected create holds nothing, so a rerun may try again.
//!
//! The seeds are swept twice through `sim::assert_replays`; each pass opens on
//! fresh owners, so the second pass replays the first rather than finding its
//! issues.
//!
//! # A lagging listing, one lag per seed
//!
//! Each seed takes one listing lag of `LAGS`, 0 to 10 reads, and every open runs on
//! a flow clock the scenario advances, so the read-back's settle costs no real time.
//! The receiver hides each created issue from that many listing reads (`lag-N`,
//! `droplag-N`, `kill-N`). No lag changes an outcome: the scan reads every number
//! past the listing, so what the listing hides it still sees.
//!
//! The scripted receiver forks a shell per call, and a new key's open makes seven
//! calls when nothing is lost (two finds around the in-flight fence, which the
//! scenario's clock spends, and the create), so the family pays in process
//! starts rather than in seconds. Each tenant opens at most twice, which is the fewest that still
//! holds a duplicate to its own key, and the host caps this family by process
//! starts rather than by the tiers the action itself would serve.

#![cfg(all(unix, feature = "script", feature = "process", feature = "ephemeral"))]

use std::error::Error;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lgwks_runtime::domain::gh::{IssueDraft, Settlement};
use lgwks_runtime::ecs::EcsError;
use lgwks_runtime::error::KernelError;
use lgwks_runtime::rt::clock::Clock;

use crate::gh_issue::{failed, full_grant, open_on_clock, opened, scripted_host_with_clock};
use crate::scripted_gh_issues::{creates_on, held_on};
use crate::sim::{self, Band, Sim};

/// A family's result: an error fails it with the seed's text.
type SimResult = Result<(), Box<dyn Error>>;

/// Distinct owners for every pass, so no pass reads another's store.
static PASS: AtomicU64 = AtomicU64::new(0);

/// The listing lags a receiver is run at, in reads, one a seed: none, the first few,
/// and the most the script hides.
const LAGS: [u32; 6] = [0, 1, 2, 5, 9, 10];

/// What the model says the `run`th open (from zero) of one key settles as.
///
/// The listing lag is not an input: the scan reads past whatever the listing
/// hides, so a lag of 0 and a lag of 10 settle alike, and a lost answer is
/// reconciled at the first read-back however far behind the listing is.
fn expected(receiver: &str, run: u32) -> &'static str {
    match (receiver, run) {
        ("accept" | "lag", 0) => "created",
        ("drop" | "droplag" | "kill", 0) => "reconciled",
        ("refuse", _) => "rejected",
        _ => "found",
    }
}

/// One run's settlement as the model spells it.
fn settled(
    report: &lgwks_runtime::task::Report<lgwks_runtime::domain::gh::OpenedIssue>,
) -> Result<&'static str, String> {
    if let Ok(issue) = opened(report) {
        return Ok(match issue.settlement() {
            Settlement::Created => "created",
            Settlement::Found => "found",
            Settlement::Reconciled => "reconciled",
            other => {
                lgwks_std::trace::debug!(settlement = ?other, "sim_gh_issue: an unmodelled settlement");
                return Err(format!("an unmodelled settlement {other:?}"));
            }
        });
    }
    let error = failed(report)?;
    if let EcsError::Kernel(KernelError::EffectIndeterminate { ref domain, .. }) = *error
        && domain == "gh::issue"
    {
        return Ok("indeterminate");
    }
    if let EcsError::Kernel(KernelError::DomainError {
        ref domain,
        ref cause,
        ..
    }) = *error
        && domain == "gh::issue"
        && cause.contains("rejected by GitHub")
    {
        return Ok("rejected");
    }
    Err(format!("an unmodelled failure {error:?}"))
}

/// The repository name a seed opens on: the lag is part of it for the
/// receivers whose listing lags, so the script reads the lag from the name.
fn target(receiver: &str, lag: u32) -> String {
    match receiver {
        "lag" => format!("lag-{lag}"),
        "droplag" => format!("droplag-{lag}"),
        "kill" => format!("kill-{lag}"),
        other => other.to_owned(),
    }
}

/// One seed on `receiver`: two tenants, one repository, each rerunning its
/// own key in a seeded order.
fn seed_on(sim: &mut Sim, receiver: &str) -> SimResult {
    let pass = PASS.fetch_add(1, Ordering::Relaxed);
    let owner = format!("sim{pass}");
    let lag = *sim::nth(&LAGS, usize::try_from(sim.seed)?)?;
    let repo_part = target(receiver, lag);
    let repo = format!("{owner}/{repo_part}");
    // One clock for every receiver: the settle has no real schedule to wait
    // for, and the scenario owns every wait on it.
    let clock = Clock::virtual_at(Duration::ZERO);
    let tenants = [
        scripted_host_with_clock("acme", full_grant(), clock.clone())?,
        scripted_host_with_clock("zenith", full_grant(), clock.clone())?,
    ];
    let drafts = [
        IssueDraft::new("acme-key", "Opened by acme", "")?,
        IssueDraft::new("zenith-key", "Opened by zenith", "")?,
    ];
    let mut left = [
        sim.rng().below(2).saturating_add(1),
        sim.rng().below(2).saturating_add(1),
    ];
    let mut done = [0_u32; 2];
    let runs = left
        .iter()
        .fold(0_u32, |sum, &each| sum.saturating_add(each));
    let mut trace = Vec::new();
    while left.iter().any(|&remaining| remaining > 0) {
        let mut turn = usize::try_from(sim.rng().below(2))?;
        if left.get(turn).copied() == Some(0) {
            turn ^= 1;
        }
        let host = tenants.get(turn).ok_or("two tenants")?;
        let draft = drafts.get(turn).ok_or("two drafts")?;
        let report = open_on_clock(host, &clock, &repo, draft)?;
        let run = done.get(turn).copied().ok_or("two counts")?;
        let got = settled(&report)?;
        assert_eq!(
            got,
            expected(receiver, run),
            "seed {}: tenant {turn}'s run {run} on {receiver} lagging {lag}",
            sim.seed
        );
        trace.push(format!("{turn}{got}"));
        if let (Some(remaining), Some(count)) = (left.get_mut(turn), done.get_mut(turn)) {
            *remaining = remaining.saturating_sub(1);
            *count = count.saturating_add(1);
        }
    }
    let creates = creates_on(&owner)?;
    // One create per key, whatever the reruns. A rejected create holds
    // nothing, so the rejections are the one family where the count is the run
    // count.
    let model = if receiver == "refuse" {
        usize::try_from(runs)?
    } else {
        2
    };
    assert_eq!(
        creates, model,
        "seed {}: one create per key on {receiver} lagging {lag}",
        sim.seed
    );
    // The count says how many POSTs were issued; the store says how many
    // issues exist, which is the fact a rerun lives with.
    let held = held_on(&owner, &repo_part)?;
    let held_model = if receiver == "refuse" { 0 } else { 2 };
    assert_eq!(
        held, held_model,
        "seed {}: one held issue per key on {receiver} lagging {lag}",
        sim.seed
    );
    sim.record(&format!(
        "{receiver}:{lag}:{creates}:{held}:{}",
        trace.join(",")
    ));
    Ok(())
}

/// Every lag of [`LAGS`] once on `receiver`, swept twice for one trace hash.
fn swept(receiver: &str) -> SimResult {
    let seeds = u64::try_from(LAGS.len())?;
    sim::assert_replays(Band::new(0, seeds), |sim| seed_on(sim, receiver))
}

#[test]
fn an_answering_receiver_holds_one_issue_per_key() -> SimResult {
    swept("accept")
}

#[test]
fn a_lost_answer_is_reconciled_never_reposted() -> SimResult {
    swept("drop")
}

#[test]
fn a_refused_create_holds_nothing_and_may_be_retried() -> SimResult {
    swept("refuse")
}

#[test]
fn a_lagging_listing_never_doubles_a_key() -> SimResult {
    swept("lag")
}

#[test]
fn a_lost_answer_under_a_lagging_listing_never_doubles_a_key() -> SimResult {
    swept("droplag")
}

#[test]
fn a_killed_create_under_a_lagging_listing_never_doubles_a_key() -> SimResult {
    swept("kill")
}
