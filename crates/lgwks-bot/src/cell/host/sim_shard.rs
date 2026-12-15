//! Simulations of one shard's admission and eviction (issue #1270).
//!
//! The fools are the newcomer that only reads, the flood of newcomers at a
//! full shard, the tenant with a command out, the state whose comparison
//! panics, and the tenant with more commands out than the host will count. The
//! oracle is exact: the host's own counters, and the number of state
//! comparisons a message costs, against the shard's contract (a newcomer to a
//! full shard replaces the oldest tenant that holds nothing and has no command
//! out, and is refused only when there is none).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::CellHost;
use crate::app::Principal;
use crate::cell::{
    Cell, CellError, CellRefused, Delivery, DynHost, Effect, EffectRunner, HostCounts, ReplyRunner,
    ReplySlot, Steps, SubmitRefused,
};
use crate::ecs::{MAX_TENANTS, Response};

/// Comparisons made on counted states since the process began.
static COMPARES: AtomicU64 = AtomicU64::new(0);

/// A tenant's state: a count, a flag that makes its comparison a counted
/// event, and a flag that makes its comparison panic.
#[derive(Clone, Default)]
pub(super) struct Count {
    /// Messages that bumped it.
    n: u64,
    /// Whether comparing this state is counted in [`COMPARES`].
    counted: bool,
    /// Whether comparing this state panics.
    bomb: bool,
}

impl PartialEq for Count {
    fn eq(&self, other: &Self) -> bool {
        if self.counted {
            COMPARES.fetch_add(1, Ordering::Relaxed);
        }
        assert!(!(self.bomb || other.bomb), "a bomb state was compared");
        self.n == other.n
    }
}

/// What a message asks of its tenant.
#[derive(Clone, Copy)]
enum Kind {
    /// Read the count.
    Touch,
    /// Add one to the count.
    Bump,
    /// Make the state panic when compared, and add seven.
    Bomb,
    /// Read the count, from a state whose comparisons are counted.
    Probe,
    /// Hold the count at one, from a state whose comparisons are counted.
    Hot,
    /// Send a command out: the cell returns no effect and the runner holds the
    /// reply.
    Hold,
    /// The command's answer: reply `done`.
    Answer,
}

/// One message: a tenant and what it asks.
#[derive(Clone)]
pub(super) struct Msg {
    /// The tenant it is for.
    tenant: String,
    /// What it asks.
    kind: Kind,
}

/// The cell of these simulations.
pub(super) struct HeldCell;

impl Cell for HeldCell {
    type State = Count;
    type Message = Msg;

    fn tenant(message: &Msg) -> &str {
        &message.tenant
    }

    fn weight(message: &Msg) -> usize {
        message.tenant.len()
    }

    fn apply(
        &self,
        state: &mut Count,
        message: Msg,
        budget: &mut Steps,
    ) -> Result<Vec<Effect>, CellRefused> {
        budget.spend(1)?;
        match message.kind {
            Kind::Touch => {}
            Kind::Bump => state.n = state.n.saturating_add(1),
            Kind::Bomb => {
                state.n = state.n.saturating_add(7);
                state.bomb = true;
            }
            Kind::Probe => state.counted = true,
            Kind::Hot => {
                state.n = 1;
                state.counted = true;
            }
            Kind::Hold => return Ok(Vec::new()),
            Kind::Answer => return Ok(vec![Effect::Reply(Response::new(200, b"done".to_vec()))]),
        }
        Ok(vec![Effect::Reply(Response::new(
            200,
            state.n.to_string().into_bytes(),
        ))])
    }
}

/// The reply runner, except that a message with no effects holds its reply: the
/// test keeps the slot and settles it with an `Answer`.
struct HoldRunner;

impl EffectRunner for HoldRunner {
    fn run(
        &self,
        tenant: &str,
        asker: Option<&Principal>,
        effects: Vec<Effect>,
        reply: &Arc<ReplySlot>,
    ) -> Delivery {
        if effects.is_empty() {
            Delivery::Held
        } else {
            ReplyRunner.run(tenant, asker, effects, reply)
        }
    }
}

/// How a shard simulation broke.
#[derive(Debug)]
enum ShardFailed {
    /// The host refused a submission.
    Submit(SubmitRefused),
    /// The host or a reply slot failed.
    Cell(CellError),
    /// A property did not hold; the host's counts at that moment.
    Broke(&'static str, HostCounts),
}

impl std::fmt::Display for ShardFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Submit(ref refusal) => write!(f, "the host refused a submission: {refusal}"),
            Self::Cell(ref cause) => write!(f, "the host failed: {cause}"),
            Self::Broke(what, counts) => write!(f, "{what} ({counts:?})"),
        }
    }
}

impl From<SubmitRefused> for ShardFailed {
    fn from(refusal: SubmitRefused) -> Self {
        Self::Submit(refusal)
    }
}

impl From<CellError> for ShardFailed {
    fn from(cause: CellError) -> Self {
        Self::Cell(cause)
    }
}

/// The host of `ceiling` tenants on one worker, held replies kept.
fn host(ceiling: usize) -> Result<CellHost<HeldCell>, ShardFailed> {
    Ok(CellHost::start_under(
        HeldCell,
        Arc::new(HoldRunner),
        1,
        64,
        ceiling,
    )?)
}

/// Fail with `what` unless `held`; log first.
fn require(host: &CellHost<HeldCell>, held: bool, what: &'static str) -> Result<(), ShardFailed> {
    if held {
        return Ok(());
    }
    let counts = host.counts();
    lgwks_std::trace::warn!(what, ?counts, "sim_shard: a property broke");
    Err(ShardFailed::Broke(what, counts))
}

/// Queue a `kind` message for `tenant` whose reply goes to `slot`.
fn post(
    host: &CellHost<HeldCell>,
    tenant: &str,
    kind: Kind,
    slot: &Arc<ReplySlot>,
) -> Result<(), ShardFailed> {
    let message = Msg {
        tenant: tenant.to_owned(),
        kind,
    };
    host.try_submit(tenant, message, Arc::clone(slot))?;
    Ok(())
}

/// Send a `kind` message for `tenant` and wait for its answer.
fn ask(host: &CellHost<HeldCell>, tenant: &str, kind: Kind) -> Result<Response, ShardFailed> {
    let slot = Arc::new(ReplySlot::new());
    post(host, tenant, kind, &slot)?;
    Ok(slot.wait_blocking()?)
}

#[test]
fn a_default_tenant_with_a_command_out_is_not_evicted_and_its_answer_arrives()
-> Result<(), ShardFailed> {
    let host = host(4)?;
    let waiting = Arc::new(ReplySlot::new());
    post(&host, "held", Kind::Hold, &waiting)?;
    for tenant in ["s1", "s2", "s3"] {
        require(
            &host,
            ask(&host, tenant, Kind::Bump)?.status() == 200,
            "a stateful tenant was admitted",
        )?;
    }
    // The shard holds `held` (default state, a command out) and three tenants
    // with state: the only candidate has a command out, so the newcomer waits.
    let newcomer = ask(&host, "n1", Kind::Bump)?;
    require(
        &host,
        newcomer.status() == 503,
        "the newcomer took the slot of a tenant with a command out",
    )?;
    post(&host, "held", Kind::Answer, &waiting)?;
    let answered = waiting.wait_blocking()?;
    require(
        &host,
        answered.status() == 200 && answered.into_body() == b"done",
        "the command's answer reached its waiting request",
    )?;
    let counts = host.counts();
    require(
        &host,
        counts.evicted == 0 && counts.refused == 1 && counts.tenants == 4,
        "the counts of one refusal and no eviction",
    )
}

#[test]
fn a_tenant_with_more_commands_out_than_the_host_counts_is_pinned() -> Result<(), ShardFailed> {
    let host = host(2)?;
    let slots: Vec<Arc<ReplySlot>> = (0..20).map(|_| Arc::new(ReplySlot::new())).collect();
    for slot in &slots {
        post(&host, "busy", Kind::Hold, slot)?;
    }
    for slot in &slots {
        post(&host, "busy", Kind::Answer, slot)?;
        require(
            &host,
            slot.wait_blocking()?.status() == 200,
            "every command's answer was served",
        )?;
    }
    // Every command is answered, yet `busy` stays: it was pinned.
    ask(&host, "a", Kind::Touch)?;
    for newcomer in ["n1", "n2", "n3"] {
        require(
            &host,
            ask(&host, newcomer, Kind::Touch)?.status() == 200,
            "a newcomer replaced a tenant that holds nothing",
        )?;
    }
    require(
        &host,
        ask(&host, "busy", Kind::Touch)?.status() == 200 && host.counts().evicted == 3,
        "the pinned tenant stayed while the others turned over",
    )
}

#[test]
fn a_state_whose_comparison_panics_is_never_evicted_and_keeps_its_count() -> Result<(), ShardFailed>
{
    let host = host(3)?;
    ask(&host, "bomb", Kind::Bomb)?;
    ask(&host, "x", Kind::Touch)?;
    ask(&host, "y", Kind::Touch)?;
    for newcomer in ["z1", "z2"] {
        require(
            &host,
            ask(&host, newcomer, Kind::Touch)?.status() == 200,
            "a newcomer replaced a tenant that holds nothing",
        )?;
    }
    let read = ask(&host, "bomb", Kind::Touch)?.into_body();
    let counts = host.counts();
    require(
        &host,
        read == b"7" && counts.evicted == 2 && counts.tenants == 3,
        "the bomb tenant kept its count while x and y were dropped",
    )
}

#[test]
fn sim_refused_newcomers_leave_the_tenant_count_where_it_was() -> Result<(), ShardFailed> {
    let host = host(2)?;
    ask(&host, "s1", Kind::Bump)?;
    ask(&host, "s2", Kind::Bump)?;
    for newcomer in 0..50 {
        let refused = ask(&host, &format!("late-{newcomer}"), Kind::Bump)?;
        require(&host, refused.status() == 503, "a newcomer was refused")?;
    }
    let counts = host.counts();
    require(
        &host,
        counts.tenants == 2 && counts.refused == 50 && counts.evicted == 0,
        "fifty refusals left two tenants and no eviction",
    )?;
    require(
        &host,
        ask(&host, "s1", Kind::Touch)?.into_body() == b"1",
        "a refused flood left a tenant's count alone",
    )
}

/// Newcomers a flood sends at a full shard.
const FLOOD: u64 = 20_000;

/// Comparisons counted since `before`.
fn compared_since(before: u64) -> u64 {
    COMPARES.load(Ordering::Relaxed).saturating_sub(before)
}

#[test]
fn sim_a_flood_of_newcomers_at_a_full_shard_costs_one_comparison_each() -> Result<(), ShardFailed> {
    let ceiling = MAX_TENANTS;
    // Reading newcomers only: every one replaces the oldest tenant, and costs
    // the one comparison its own message makes.
    let readers = host(ceiling)?;
    for tenant in 0..ceiling {
        ask(&readers, &format!("t{tenant}"), Kind::Probe)?;
    }
    let before = COMPARES.load(Ordering::Relaxed);
    for newcomer in 0..FLOOD {
        ask(&readers, &format!("late-{newcomer}"), Kind::Probe)?;
    }
    let counts = readers.counts();
    require(
        &readers,
        compared_since(before) == FLOOD && counts.evicted == FLOOD && counts.refused == 0,
        "each reading newcomer cost one comparison and replaced one tenant",
    )?;
    // Stateful tenants only: nothing may go, and a refused newcomer costs no
    // comparison at all.
    let hot = host(ceiling)?;
    for tenant in 0..ceiling {
        ask(&hot, &format!("t{tenant}"), Kind::Hot)?;
    }
    let before = COMPARES.load(Ordering::Relaxed);
    for newcomer in 0..FLOOD {
        ask(&hot, &format!("late-{newcomer}"), Kind::Hot)?;
    }
    let counts = hot.counts();
    require(
        &hot,
        compared_since(before) == 0 && counts.refused == FLOOD && counts.evicted == 0,
        "a refused newcomer cost no comparison",
    )
}

#[test]
fn shard_capacities_sum_to_the_ceiling_for_every_worker_count() {
    for workers in [1_usize, 2, 4, 8, 16, 32, 64] {
        let count = super::worker_count(workers);
        for ceiling in [0_usize, 1, 7, MAX_TENANTS, MAX_TENANTS.saturating_add(5)] {
            let total: usize = (0..count)
                .map(|shard| super::shard_capacity(ceiling, workers, shard))
                .sum();
            assert_eq!(total, ceiling, "{count} shards of {ceiling}");
        }
    }
}
