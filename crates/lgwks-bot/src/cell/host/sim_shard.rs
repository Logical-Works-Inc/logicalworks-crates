//! Simulations of one shard's admission and eviction (issue #1270).
//!
//! The fools: the newcomer that only reads, the flood at a full shard, the
//! tenant with commands out (a chain on one reply, or many at once) ahead of an
//! evictable one, and the state whose comparison panics. The oracle is exact:
//! the host's counters and the comparisons a message costs, against the
//! contract (a newcomer replaces the oldest tenant that holds nothing and has
//! no command out, and is refused only when there is none), as a model with no
//! index.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lgwks_std::seeded::{DrawError, Seeded};

use super::CellHost;

mod sim_busy;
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
    /// The seeded stream refused a draw.
    Draw(DrawError),
    /// A run left the model: the seed and what differed.
    Diverged(u64, &'static str),
    /// A run had no reply to send.
    Empty,
}

impl std::fmt::Display for ShardFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Submit(ref refusal) => write!(f, "the host refused a submission: {refusal}"),
            Self::Cell(ref cause) => write!(f, "the host failed: {cause}"),
            Self::Broke(what, counts) => write!(f, "{what} ({counts:?})"),
            Self::Draw(ref cause) => write!(f, "the seeded stream refused a draw: {cause}"),
            Self::Diverged(seed, what) => write!(f, "seed {seed} left the model: {what}"),
            Self::Empty => write!(f, "a run had no reply to send"),
        }
    }
}

impl From<DrawError> for ShardFailed {
    fn from(cause: DrawError) -> Self {
        Self::Draw(cause)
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

/// A shard of two: a tenant with state, and `busy`, which holds nothing but
/// has `commands` out, `chained` on one reply or each on its own. While they
/// are out a newcomer is refused; once answered, the newcomer replaces `busy`.
fn busy_tenant_turns_over(commands: usize, chained: bool) -> Result<(), ShardFailed> {
    let host = host(2)?;
    require(
        &host,
        ask(&host, "keep", Kind::Bump)?.status() == 200,
        "a stateful tenant was admitted",
    )?;
    let slots: Vec<Arc<ReplySlot>> = (0..commands).map(|_| Arc::new(ReplySlot::new())).collect();
    let first = slots.first().ok_or(ShardFailed::Empty)?;
    for slot in &slots {
        post(
            &host,
            "busy",
            Kind::Hold,
            if chained { first } else { slot },
        )?;
    }
    require(
        &host,
        ask(&host, "n1", Kind::Touch)?.status() == 503,
        "a newcomer took the place of a tenant with commands out",
    )?;
    for slot in &slots {
        if chained && !Arc::ptr_eq(slot, first) {
            continue;
        }
        post(&host, "busy", Kind::Answer, slot)?;
        require(
            &host,
            slot.wait_blocking()?.status() == 200,
            "every answer was served",
        )?;
    }
    require(
        &host,
        ask(&host, "n1", Kind::Touch)?.status() == 200,
        "a newcomer replaced the tenant whose commands were all answered",
    )?;
    let counts = host.counts();
    require(
        &host,
        counts.evicted == 1 && counts.refused == 1 && counts.tenants == 2,
        "one refusal while the commands were out, one eviction after",
    )
}

#[test]
fn a_chain_of_seventeen_commands_on_one_reply_leaves_the_tenant_evictable_once_answered()
-> Result<(), ShardFailed> {
    busy_tenant_turns_over(17, true)
}

#[test]
fn seventeen_concurrent_commands_leave_the_tenant_evictable_once_all_are_answered()
-> Result<(), ShardFailed> {
    busy_tenant_turns_over(17, false)
}

#[test]
fn a_newcomer_replaces_the_one_evictable_tenant_behind_ten_with_commands_out()
-> Result<(), ShardFailed> {
    let host = host(12)?;
    let slots: Vec<Arc<ReplySlot>> = (0..10).map(|_| Arc::new(ReplySlot::new())).collect();
    for (at, slot) in slots.iter().enumerate() {
        post(&host, &format!("out-{at}"), Kind::Hold, slot)?;
    }
    require(
        &host,
        ask(&host, "idle", Kind::Touch)?.status() == 200,
        "an evictable tenant was admitted behind the busy ones",
    )?;
    require(
        &host,
        ask(&host, "keep", Kind::Bump)?.status() == 200,
        "a stateful tenant was admitted",
    )?;
    require(
        &host,
        ask(&host, "n1", Kind::Touch)?.status() == 200,
        "a newcomer was admitted in place of the evictable tenant",
    )?;
    let counts = host.counts();
    require(
        &host,
        counts.evicted == 1 && counts.refused == 0 && counts.tenants == 12,
        "the idle tenant was the one dropped, though ten were older",
    )?;
    for (at, slot) in slots.iter().enumerate() {
        post(&host, &format!("out-{at}"), Kind::Answer, slot)?;
        require(
            &host,
            slot.wait_blocking()?.into_body() == b"done",
            "a busy tenant's answer reached its request",
        )?;
    }
    Ok(())
}

/// Tenants a model run draws from.
const MODEL_IDS: u64 = 40;
/// The shard's capacity in a model run: one slot is the sentinel's.
const MODEL_CEILING: usize = 12;
/// Messages a model run sends.
const MODEL_STEPS: u64 = 3_000;
/// Stateful tenants a model run allows, so the shard keeps turning over.
const MODEL_STATEFUL: usize = 4;
/// Seeds a model test runs.
const MODEL_SEEDS: u64 = 3;

/// What a message asks in a model run.
#[derive(Clone, Copy)]
enum Act {
    /// Read the count.
    Touch,
    /// Add one to the count.
    Bump,
    /// Send a command out.
    Hold,
    /// Answer one of the tenant's commands.
    Answer,
    /// Settle one of the tenant's replies outside the worker, as the pool does
    /// when it cuts an answer or refuses a command.
    Settle,
}

/// What the model says a message gets.
enum Expect {
    /// The shard was full of tenants to keep.
    Refused,
    /// The reply body.
    Body(Vec<u8>),
    /// The runner holds the reply.
    Held,
}

/// The model's tenant.
struct Seen {
    /// Admission order.
    seq: u64,
    /// Bumps.
    count: u64,
    /// Commands out.
    out: usize,
    /// Its last reply settled outside the worker, which has not looked since.
    unlisted: bool,
}

/// The shard's contract, written without an index: a full shard drops the
/// oldest tenant with no state and no command out.
struct Model {
    /// The tenants held.
    live: BTreeMap<String, Seen>,
    /// The admission number the next tenant takes.
    next: u64,
    /// Tenants dropped.
    evicted: u64,
    /// Newcomers refused.
    refused: u64,
    /// A reply settled outside the worker since a full shard last looked.
    flag: bool,
}

impl Model {
    /// Admit `name`, dropping the oldest evictable tenant when full; whether
    /// it is now held.
    fn admit(&mut self, name: &str) -> bool {
        if self.live.contains_key(name) {
            return true;
        }
        if self.live.len() >= MODEL_CEILING {
            let mut oldest = self.oldest();
            if oldest.is_none() && self.flag {
                self.flag = false;
                self.live
                    .values_mut()
                    .for_each(|seen| seen.unlisted = false);
                oldest = self.oldest();
            }
            let Some(oldest) = oldest else {
                self.refused = self.refused.saturating_add(1);
                return false;
            };
            self.live.remove(&oldest);
            self.evicted = self.evicted.saturating_add(1);
        }
        let seq = self.next;
        self.next = seq.saturating_add(1);
        self.live.insert(
            name.to_owned(),
            Seen {
                seq,
                count: 0,
                out: 0,
                unlisted: false,
            },
        );
        true
    }

    /// The oldest tenant the worker lists as evictable: no state, no command
    /// out, and not waiting for a look at a settled reply.
    fn oldest(&self) -> Option<String> {
        self.live
            .iter()
            .filter(|&(_, seen)| seen.count == 0 && seen.out == 0 && !seen.unlisted)
            .min_by_key(|&(_, seen)| seen.seq)
            .map(|(name, _)| name.clone())
    }

    /// What `act` on `name` gets, and the tenant's new state.
    fn serve(&mut self, name: &str, act: Act) -> Expect {
        if !self.admit(name) {
            return Expect::Refused;
        }
        let Some(seen) = self.live.get_mut(name) else {
            return Expect::Refused;
        };
        if matches!(act, Act::Settle) {
            seen.out = seen.out.saturating_sub(1);
            seen.unlisted = seen.out == 0;
            self.flag = true;
            return Expect::Held;
        }
        // The worker files a tenant after each message it applies.
        seen.unlisted = false;
        match act {
            Act::Touch | Act::Settle => {}
            Act::Bump => seen.count = seen.count.saturating_add(1),
            Act::Hold => {
                seen.out = seen.out.saturating_add(1);
                return Expect::Held;
            }
            Act::Answer => {
                seen.out = seen.out.saturating_sub(1);
                return Expect::Body(b"done".to_vec());
            }
        }
        Expect::Body(seen.count.to_string().into_bytes())
    }

    fn stateful(&self) -> usize {
        self.live.values().filter(|seen| seen.count > 0).count()
    }
}

fn fold(hash: u64, status: u16, body: &[u8]) -> u64 {
    body.iter()
        .chain(&status.to_le_bytes())
        .fold(hash, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// Whether a settled answer is what the model expects.
fn agrees(expect: &Expect, status: u16, body: &[u8]) -> bool {
    match *expect {
        Expect::Refused => status == 503,
        Expect::Body(ref want) => status == 200 && body == want.as_slice(),
        Expect::Held => false,
    }
}

/// One seeded run: tenants with commands out, answered in either order, against
/// the model; the trace hash of every answer.
fn model_run(seed: u64) -> Result<u64, ShardFailed> {
    let mut stream = Seeded::from_seed(seed);
    let host = host(MODEL_CEILING)?;
    let mut model = Model {
        live: BTreeMap::new(),
        next: 0,
        evicted: 0,
        refused: 0,
        flag: false,
    };
    let mut pending: BTreeMap<String, VecDeque<Arc<ReplySlot>>> = BTreeMap::new();
    let mut trace = 0xcbf2_9ce4_8422_2325_u64;
    // A stateful tenant no draw touches: asking it waits out every earlier
    // message, so a held message's fate is settled by then.
    model.serve("sync", Act::Bump);
    ask(&host, "sync", Kind::Bump)?;
    for _ in 0..MODEL_STEPS {
        let name = format!("t{}", stream.below(MODEL_IDS)?);
        let waiting = pending
            .get(&name)
            .into_iter()
            .map(VecDeque::len)
            .sum::<usize>();
        let act = match stream.below(8)? {
            0 if model.stateful() < MODEL_STATEFUL => Act::Bump,
            1..=2 => Act::Hold,
            3..=5 if waiting > 0 => Act::Answer,
            6 if waiting > 0 => Act::Settle,
            _ => Act::Touch,
        };
        let newest = stream.below(2)? == 1;
        let expect = model.serve(&name, act);
        let answered = match act {
            Act::Touch | Act::Bump => {
                let kind = if matches!(act, Act::Bump) {
                    Kind::Bump
                } else {
                    Kind::Touch
                };
                let response = ask(&host, &name, kind)?;
                Some((response.status(), response.into_body()))
            }
            Act::Hold => {
                let slot = Arc::new(ReplySlot::new());
                post(&host, &name, Kind::Hold, &slot)?;
                ask(&host, "sync", Kind::Touch)?;
                match expect {
                    Expect::Held if !slot.is_settled() => {
                        pending.entry(name.clone()).or_default().push_back(slot);
                        None
                    }
                    Expect::Refused if slot.is_settled() => {
                        let response = slot.wait_blocking()?;
                        Some((response.status(), response.into_body()))
                    }
                    Expect::Held | Expect::Refused | Expect::Body(_) => {
                        lgwks_std::trace::warn!(seed, "sim_shard: a held message left the model");
                        return Err(ShardFailed::Diverged(seed, "a held message's fate"));
                    }
                }
            }
            Act::Answer | Act::Settle => {
                let slots = pending.entry(name.clone()).or_default();
                let taken = if newest {
                    slots.pop_back()
                } else {
                    slots.pop_front()
                };
                let slot = taken.ok_or(ShardFailed::Empty)?;
                if matches!(act, Act::Settle) {
                    slot.complete(Response::new(502, b"cut".to_vec()));
                    None
                } else {
                    post(&host, &name, Kind::Answer, &slot)?;
                    let response = slot.wait_blocking()?;
                    Some((response.status(), response.into_body()))
                }
            }
        };
        if let Some((status, body)) = answered {
            if !agrees(&expect, status, &body) {
                lgwks_std::trace::warn!(seed, status, "sim_shard: the host left the model");
                return Err(ShardFailed::Diverged(seed, "an answer"));
            }
            trace = fold(trace, status, &body);
        }
    }
    let counts = host.counts();
    let same = counts.evicted == model.evicted
        && counts.refused == model.refused
        && counts.tenants == model.live.len();
    if !same {
        lgwks_std::trace::warn!(seed, ?counts, "sim_shard: the counts left the model");
        return Err(ShardFailed::Diverged(seed, "the counts"));
    }
    Ok(fold(trace, 0, &counts.evicted.to_le_bytes()))
}

#[test]
fn sim_a_shard_with_commands_out_follows_the_model_and_replays_by_seed() -> Result<(), ShardFailed>
{
    for seed in 0..MODEL_SEEDS {
        let first = model_run(seed)?;
        let again = model_run(seed)?;
        if first != again {
            lgwks_std::trace::warn!(seed, first, again, "sim_shard: a seed replayed differently");
            return Err(ShardFailed::Diverged(seed, "the replay"));
        }
    }
    Ok(())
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
    // A worker answers, then compares the tenant's state and files it: a
    // message of a tenant whose comparisons are not counted waits that out. It
    // replaces one tenant, before the flood and once more after it.
    ask(&readers, "before", Kind::Touch)?;
    let before = COMPARES.load(Ordering::Relaxed);
    for newcomer in 0..FLOOD {
        ask(&readers, &format!("late-{newcomer}"), Kind::Probe)?;
    }
    ask(&readers, "after", Kind::Touch)?;
    let counts = readers.counts();
    require(
        &readers,
        compared_since(before) == FLOOD
            && counts.evicted == FLOOD.saturating_add(2)
            && counts.refused == 0,
        "each reading newcomer cost one comparison and replaced one tenant",
    )?;
    // Stateful tenants only: nothing may go, and a refused newcomer costs no
    // comparison at all.
    let hot = host(ceiling)?;
    for tenant in 0..ceiling {
        ask(&hot, &format!("t{tenant}"), Kind::Hot)?;
    }
    // The refused newcomer that waits out the last fill's comparison.
    ask(&hot, "before", Kind::Hot)?;
    let before = COMPARES.load(Ordering::Relaxed);
    for newcomer in 0..FLOOD {
        ask(&hot, &format!("late-{newcomer}"), Kind::Hot)?;
    }
    let counts = hot.counts();
    require(
        &hot,
        compared_since(before) == 0
            && counts.refused == FLOOD.saturating_add(1)
            && counts.evicted == 0,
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
