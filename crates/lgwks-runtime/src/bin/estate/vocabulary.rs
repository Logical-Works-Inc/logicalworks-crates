//! The script vocabulary on the shipped artifact: justification, graphs,
//! compensation, streams, typed domains, bounds, deadlines, approval and the
//! outside words.
//!
//! `graph`, `saga`, `whenever` and `justify` run as `script!` flows, the one
//! way in; each section then checks the runtime items those words expand to
//! and what the run reports: a WAF that stops a run with its reason code, a needs-ordered
//! graph whose failure blocks only downstream, compensations in reverse order,
//! a bounded feed, typed calls mapped into the domain error, the bounds
//! and deadlines the words check at, and a human approval that parks the run
//! until it is decided. A mismatch fails the smoke: the binary's
//! clean exit is the proof. `run` drives every section through the public
//! interface; every new `script` item the crate exposes is named here, which
//! is what makes this module the surface guard's caller for them.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lgwks_runtime::cap::Cap;
use lgwks_runtime::dist_lease::QueueError;
use lgwks_runtime::proposal::{
    Decoder, LedgerLimits, PlanBudget, PlanLimits, Surface, SurfaceError,
};
use lgwks_runtime::rt::runtime::Handle;
use lgwks_runtime::script::{
    Allowance, Compensations, Decision, FlowError, Gate, Generation, GraphNode, GraphReport,
    Justify, JustifyCtx, NodeOutcome, Overflow, PumpReport, Readiness, ReadinessError, Rule, Scope,
    StreamGate, Tenant, TypedAction, TypedSource, Verdict, act_typed, map_domain, observe_typed,
};
use lgwks_runtime::script::{
    MAX_COMPENSATIONS, MAX_GRAPH_NODES, at_most, attempts, retry, within, within_on,
};
use lgwks_runtime::task::{HostError, StoreError};

use super::say;

#[path = "vocabulary/approval.rs"]
mod approval;
#[path = "vocabulary/clock_wait.rs"]
mod clock_wait;
#[path = "vocabulary/inward.rs"]
mod inward;
#[path = "vocabulary/outside.rs"]
mod outside;

/// A fresh scratch directory named `{prefix}-{random}`, and the guard that
/// removes it when it drops.
fn scratch(prefix: &str) -> Result<(std::path::PathBuf, super::Scratch), VocabularyError> {
    let unique = lgwks_std::random::bytes::<8>().map_err(std::io::Error::other)?;
    let hex: String = unique.iter().map(|byte| format!("{byte:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("{prefix}-{hex}"));
    std::fs::create_dir_all(&dir)?;
    let keep = super::Scratch(dir.clone());
    Ok((dir, keep))
}

/// Keep `step` in `log`; a poisoned log keeps what it had.
fn note(log: &Mutex<Vec<&'static str>>, step: &'static str) {
    if let Ok(mut held) = log.lock() {
        held.push(step);
    }
}

/// The issue that fails every booking the smoke makes, logged first.
fn refused_issue() -> Result<u64, FlowError> {
    let refusal = Err(FlowError::failed("vocab-issue"));
    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "vocabulary: the issue refuses");
    refusal
}

/// The feed's next batch, newest last; `None` once it is drained.
fn next_batch(feed: &Mutex<Vec<Vec<u32>>>) -> Option<Vec<u32>> {
    match feed.lock() {
        Ok(mut held) => held.pop(),
        Err(poisoned) => {
            lgwks_std::trace::debug!(error = %poisoned, "vocabulary: the feed is poisoned, so it ends");
            None
        }
    }
}

lgwks_runtime::script! {
    flow vocab_lanes(limit: usize) -> GraphReport<u64>:
        let report = graph, at most (limit) at once:
            node fetch_a:
                1_u64
            node fetch_b:
                2_u64
            node merge needs fetch_a, fetch_b:
                3_u64
        give back report

    flow vocab_booking(undone: &Mutex<Vec<&'static str>>) -> u64:
        let ticket = saga booking:
            step reserve:
                1_u64
            compensate reserve:
                note(undone, "reserve")
            step charge:
                2_u64
            compensate charge:
                note(undone, "charge")
            step issue:
                refused_issue()?
        give back ticket

    flow vocab_prices(feed: &Mutex<Vec<Vec<u32>>>) -> PumpReport:
        let report = whenever price in next_batch(feed), buffering 4, drop oldest:
            price
        give back report

    flow vocab_governed(rules: &Justify) -> u64:
        let code = justify with (rules):
            step call:
                7_u64
        give back code

    flow vocab_quote(asked: &AtomicU32) -> u32:
        let price = remember quote:
            asked.fetch_add(1, Ordering::SeqCst).saturating_add(40)
        give back price

    flow vocab_proposal(gate: &Gate, reply: &[u8]) -> usize:
        let plan = admit from model through (gate):
            reply
        give back plan.wanted().len()

    flow vocab_pooled(db: &Readiness<u32>) -> u32:
        let size = ready pool from (db) within 30s:
            pool.awaited().saturating_add(0)
        give back size

}

/// The capless operation the smoke's surface registers, beside a capful one
/// the run does not hold.
const VOCAB_PING: &str = "ping";

/// A gate for `admit`: `ping` admits with no grant, `read-report` needs
/// `fs`, which this run is never granted.
fn vocab_gate() -> Result<Gate, VocabularyError> {
    let mut builder = Surface::builder("vocab")?;
    builder = builder.operation(VOCAB_PING, &[])?;
    builder = builder.operation("read-report", &[Cap::fs()])?;
    let limits = LedgerLimits::new(2, 4);
    Ok(Gate::new(
        "vocab",
        builder.build(),
        Decoder::new(PlanLimits::default()),
        PlanBudget::new(2),
        limits,
    ))
}

/// The vocabulary's own error: what a typed call maps a refusal into.
#[derive(Debug, PartialEq)]
struct VocabFailed(String);

impl std::fmt::Display for VocabFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "vocabulary failed: {}", self.0)
    }
}

impl std::error::Error for VocabFailed {}

impl From<FlowError> for VocabFailed {
    fn from(error: FlowError) -> Self {
        Self(error.to_string())
    }
}

/// `vocab::counter` with a compile-time identity and output type.
struct VocabCounter;

impl TypedSource for VocabCounter {
    const ID: &'static str = "vocab::counter";
    type Output = u16;
    type Error = VocabFailed;
}

/// `vocab::page` with a compile-time identity, input and output type.
struct VocabPage;

impl TypedAction for VocabPage {
    const ID: &'static str = "vocab::page";
    type Input = u16;
    type Output = ();
    type Error = VocabFailed;
}

/// The vocabulary section a refusal belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    /// The justification WAF and its verdicts.
    Justify,
    /// The bounds and deadlines the words check at.
    Bounds,
    /// The needs-ordered graph.
    Graph,
    /// The compensation stack.
    Compensation,
    /// The bounded stream gate.
    Stream,
    /// The typed domain boundary.
    Typed,
    /// The remembered step, admission and readiness.
    Durable,
    /// The parked approval and its decision.
    Approval,
    /// The outside words and their capabilities.
    Outside,
}

impl std::fmt::Display for Section {
    /// The section's name, as the smoke names it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match *self {
            Self::Justify => "justify",
            Self::Bounds => "bounds",
            Self::Graph => "graph",
            Self::Compensation => "compensation",
            Self::Stream => "stream",
            Self::Typed => "typed",
            Self::Durable => "durable",
            Self::Approval => "approval",
            Self::Outside => "outside",
        };
        formatter.write_str(name)
    }
}

/// What the vocabulary proved: the section and the check that failed it, or
/// the runtime error the run returned. Every arm is matchable, so a caller
/// can tell a failed check from a refused runtime without parsing a string.
#[derive(Debug)]
pub(crate) enum VocabularyError {
    /// An assertion failed: the section and the check.
    Check {
        /// The section that failed.
        section: Section,
        /// The check that failed, as written at the call site.
        check: &'static str,
    },
    /// The runtime refused: a matchable flow failure.
    Flow(FlowError),
    /// The gate refused its bound: a matchable queue refusal.
    Queue(QueueError),
    /// The readiness refused its name or its signal.
    Readiness(ReadinessError),
    /// The admission surface refused to build.
    Surface(SurfaceError),
    /// The run store refused to open.
    Store(StoreError),
    /// The host refused to build.
    Host(HostError),
    /// A decision was refused.
    Decision(lgwks_runtime::script::DecisionError),
    /// The report was not written: the write's own error.
    Io(std::io::Error),
}

impl std::fmt::Display for VocabularyError {
    /// The section and the check, or the runtime error behind the failure.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Check { section, check } => {
                write!(formatter, "vocabulary {section} failed: {check}")
            }
            Self::Flow(ref error) => write!(formatter, "vocabulary runtime failed: {error}"),
            Self::Queue(ref error) => write!(formatter, "vocabulary queue failed: {error}"),
            Self::Readiness(ref error) => write!(formatter, "vocabulary readiness failed: {error}"),
            Self::Surface(ref error) => write!(formatter, "vocabulary surface failed: {error}"),
            Self::Store(ref error) => write!(formatter, "vocabulary store failed: {error}"),
            Self::Host(ref error) => write!(formatter, "vocabulary host failed: {error}"),
            Self::Decision(ref error) => write!(formatter, "vocabulary decision failed: {error}"),
            Self::Io(ref error) => write!(formatter, "vocabulary report failed: {error}"),
        }
    }
}

impl std::error::Error for VocabularyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Check { .. } => None,
            Self::Flow(ref error) => Some(error),
            Self::Queue(ref error) => Some(error),
            Self::Readiness(ref error) => Some(error),
            Self::Surface(ref error) => Some(error),
            Self::Store(ref error) => Some(error),
            Self::Host(ref error) => Some(error),
            Self::Decision(ref error) => Some(error),
            Self::Io(ref error) => Some(error),
        }
    }
}

impl From<FlowError> for VocabularyError {
    /// A refused runtime travels as itself, located where it happened.
    fn from(error: FlowError) -> Self {
        Self::Flow(error)
    }
}

impl From<QueueError> for VocabularyError {
    /// A refused bound travels as itself, naming the zero cap.
    fn from(error: QueueError) -> Self {
        Self::Queue(error)
    }
}

impl From<ReadinessError> for VocabularyError {
    /// A refused readiness travels as itself.
    fn from(error: ReadinessError) -> Self {
        Self::Readiness(error)
    }
}

impl From<SurfaceError> for VocabularyError {
    /// A refused surface travels as itself.
    fn from(error: SurfaceError) -> Self {
        Self::Surface(error)
    }
}

impl From<std::io::Error> for VocabularyError {
    /// An unwritten report travels as the write's own error.
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<StoreError> for VocabularyError {
    /// An unopenable store travels as itself.
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<HostError> for VocabularyError {
    /// An unbuildable host travels as itself.
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

impl From<lgwks_runtime::script::DecisionError> for VocabularyError {
    /// A refused decision travels as itself.
    fn from(error: lgwks_runtime::script::DecisionError) -> Self {
        Self::Decision(error)
    }
}

/// Refuse the vocabulary with `check` in `section`, logging it first.
///
/// A bare `return Err` in this binary is a value with no signal, which the
/// scan refuses: the log names the refusing check, and the message travels to
/// the smoke's mismatch and its non-zero exit.
fn refuse<T>(section: Section, check: &'static str) -> Result<T, VocabularyError> {
    let error = VocabularyError::Check { section, check };
    lgwks_std::trace::debug!(error = ?error, "vocabulary: refusing the run");
    Err(error)
}

/// Drive every vocabulary section through the public interface.
///
/// # Errors
///
/// The first failed check with its section, or the runtime error the run
/// returned.
pub(crate) fn run(driver: &Handle) -> Result<(), VocabularyError> {
    let scope = Scope::root(Tenant::new("vocab")?);
    justify(driver, &scope)?;
    let limit = bounds(driver, &scope)?;
    graph(driver, &scope, limit)?;
    compensation(driver, &scope)?;
    stream(driver, &scope)?;
    governed(driver, &scope)?;
    typed(driver, &scope)?;
    durable(driver, &scope)?;
    approval::run(driver)?;
    outside::run(driver)?;
    inward::run(driver)
}

/// Justification: one rule per verdict, each deciding on its own.
fn justify(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let allow: Decision = Justify::empty().decide(&JustifyCtx::new("vocab", 0));
    if !matches!(allow.verdict, Verdict::Allow) || allow.rule != "allow" {
        return refuse(Section::Justify, "no rules is allow, not a refusal");
    }
    let paced = Justify::new(vec![Rule::pace("vocab-pace", 1, Duration::ZERO)]);
    if paced.is_empty() || paced.len() != 1 {
        return refuse(
            Section::Justify,
            "an installed rule is not empty and counts exactly once",
        );
    }
    let slowed: Decision = paced.decide(&JustifyCtx::new("vocab", 0));
    match slowed.verdict {
        Verdict::Slow { delay } => {
            say(&format!("justify: the paced rule slows by {delay:?}"))?;
        }
        Verdict::Allow | Verdict::Park { .. } | Verdict::Block { .. } => {
            return refuse(Section::Justify, "a pace of one slows every evaluation");
        }
        _ => {
            return refuse(Section::Justify, "a refusal the vocabulary does not name");
        }
    }
    let parked: Decision = Justify::new(vec![Rule::suspend("vocab-quiet", 0, "vocab-quiet-hours")])
        .decide(&JustifyCtx::new("vocab", 0));
    match parked.verdict {
        Verdict::Park { reason } => {
            if parked.rule != "vocab-quiet" || reason != "vocab-quiet-hours" {
                return refuse(Section::Justify, "the park names its rule and reason code");
            }
            say(&format!(
                "justify: parked by {} with reason {reason}",
                parked.rule
            ))?;
        }
        Verdict::Allow | Verdict::Slow { .. } | Verdict::Block { .. } | _ => {
            return refuse(Section::Justify, "zero admissions parks at once");
        }
    }
    let blocked: Decision = Justify::new(vec![Rule::allowance(
        "vocab-budget",
        Arc::new(Allowance::new(0)),
        "vocab-budget-spent",
    )])
    .decide(&JustifyCtx::new("vocab", 0));
    match blocked.verdict {
        Verdict::Block { reason } => {
            if reason != "vocab-budget-spent" {
                return refuse(Section::Justify, "the block carries its reason code");
            }
        }
        Verdict::Allow | Verdict::Slow { .. } | Verdict::Park { .. } | _ => {
            return refuse(
                Section::Justify,
                "an empty allowance blocks with its reason code",
            );
        }
    }
    let probe = Rule::new("vocab-probe", |_| Verdict::Allow);
    if probe.name() != "vocab-probe" {
        return refuse(Section::Justify, "a rule carries its name");
    }
    if !matches!(probe.decide(&JustifyCtx::new("vocab", 0)), Verdict::Allow) {
        return refuse(Section::Justify, "the probe rule allows");
    }
    let allowance = Arc::new(Allowance::new(1));
    if allowance.remaining() != 1 || !allowance.take() || allowance.take() {
        return refuse(
            Section::Justify,
            "an allowance spends one token, then refuses",
        );
    }
    allowance.refill(2);
    if allowance.remaining() != 2 {
        return refuse(Section::Justify, "a refill lands");
    }
    let bare = scope.with_justification(Justify::empty());
    driver.block_on(bare.justified(0))?;
    say("justify: the paced rule slows, the rest allow or stop with a code")?;

    // FlowError constructors the refusal paths carry.
    let stopped = FlowError::justified("vocab-rule", "vocab-reason");
    if !format!("{stopped}").contains("vocab-rule") {
        return refuse(Section::Justify, "the justified refusal names its rule");
    }
    let unbuilt = FlowError::graph("vocab-not-runnable");
    if !format!("{unbuilt}").contains("vocab-not-runnable") {
        return refuse(Section::Graph, "the graph refusal names why it cannot run");
    }
    Ok(())
}

/// Bounds and deadlines the words check at; the fan-out bound it proved.
fn bounds(driver: &Handle, scope: &Scope) -> Result<usize, VocabularyError> {
    let bound = at_most(2)?;
    if bound.get() != 2 {
        return refuse(Section::Bounds, "the fan-out bound holds what it was given");
    }
    let budget = attempts(3)?;
    let quick = driver.block_on(within(
        scope,
        "vocab-within",
        Duration::from_secs(60),
        async { Ok::<u64, FlowError>(7) },
    ))?;
    if quick != 7 {
        return refuse(
            Section::Bounds,
            "a body inside its deadline answers its value",
        );
    }
    let quick_on = driver.block_on(within_on(
        scope.clock(),
        scope,
        "vocab-within-on",
        Duration::from_secs(60),
        async { Ok::<u64, FlowError>(8) },
    ))?;
    if quick_on != 8 {
        return refuse(
            Section::Bounds,
            "a body on its named clock answers its value",
        );
    }
    let retried = driver.block_on(retry(
        scope,
        "vocab-retry",
        budget,
        Duration::ZERO,
        |_, _| async { Ok::<u64, FlowError>(9) },
    ))?;
    if retried != 9 {
        return refuse(
            Section::Bounds,
            "a body that succeeds ends the loop at once",
        );
    }
    say("bounds: the fan-out bound, retry budget and deadlines hold")?;
    clock_wait::run(driver)?;
    Ok(bound.get())
}

/// A needs-ordered graph, written as `graph:`: fetch twice, merge.
fn graph(driver: &Handle, scope: &Scope, limit: usize) -> Result<(), VocabularyError> {
    if MAX_GRAPH_NODES != 4_096 {
        return refuse(
            Section::Graph,
            "the graph admits more lanes than any lane graph needs",
        );
    }
    let report: GraphReport<u64> = driver.block_on(vocab_lanes(scope, limit))?;
    if !report.is_ok() {
        return refuse(Section::Graph, "every lane ran to a value");
    }
    if report.succeeded() != vec!["fetch_a", "fetch_b", "merge"] {
        return refuse(Section::Graph, "every lane ran in needs order");
    }
    if !report.failed().is_empty() || !report.blocked().is_empty() {
        return refuse(Section::Graph, "no lane failed and none was blocked");
    }
    if report.wave_count() != report.waves().len() {
        return refuse(Section::Graph, "the wave count is the schedule length");
    }
    match report.outcome("merge") {
        Some(&NodeOutcome::Ran(Ok(3))) => {}
        _ => {
            return refuse(Section::Graph, "merge ran to its value");
        }
    }
    let node = GraphNode::new("probe", &["fetch_a"], |_scope| {
        Box::pin(async move { Ok::<u64, FlowError>(0) })
    })
    .with_work(2);
    if node.name() != "probe" || node.needs() != [Arc::from("fetch_a")].as_slice() {
        return refuse(Section::Graph, "a node carries its name and its needs");
    }
    say(&format!("graph: lanes ran {:?}", report.succeeded()))?;
    Ok(())
}

/// Compensation, written as `saga`: a booking that fails at its issue undoes
/// charge and reserve, newest first, once each.
fn compensation(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let fresh: Compensations<'_> = Compensations::new();
    say(&format!(
        "compensation: a fresh registrar holds {}",
        fresh.len()
    ))?;
    if !fresh.is_empty() || MAX_COMPENSATIONS != 4_096 {
        return refuse(Section::Compensation, "a fresh registrar holds nothing");
    }
    let undone: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    match driver.block_on(vocab_booking(scope, &undone)) {
        Err(error) => {
            if !error.to_string().contains("vocab-issue") {
                return refuse(Section::Compensation, "the caller gets the step's failure");
            }
            say(&format!("compensation: issuing failed the run as {error}"))?;
        }
        Ok(ticket) => {
            say(&format!("compensation: issued {ticket}"))?;
            return refuse(Section::Compensation, "issuing must fail this run");
        }
    }
    let order = match undone.lock() {
        Ok(held) => held.clone(),
        Err(_) => return refuse(Section::Compensation, "the undo log is readable"),
    };
    if order != ["charge", "reserve"] {
        return refuse(
            Section::Compensation,
            "the undos ran newest first, once each",
        );
    }
    say(&format!("compensation: undid {order:?}"))?;
    Ok(())
}

/// A bounded feed, written as `whenever`: every event through a buffer of
/// four, nothing shed.
fn stream(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let mut gate: StreamGate<u32> = StreamGate::new(4, Overflow::DropOldest)?;
    match StreamGate::<u32>::new(0, Overflow::Refuse) {
        Err(error) => {
            say(&format!("stream: a zero cap is refused: {error}"))?;
        }
        Ok(_) => {
            return refuse(Section::Stream, "a zero cap must not build");
        }
    }
    say(&format!(
        "stream: a new gate holds {} of {}",
        gate.len(),
        gate.capacity()
    ))?;
    if !gate.is_empty() || gate.capacity() != 4 {
        return refuse(
            Section::Stream,
            "a new gate holds nothing under a bound of four",
        );
    }
    if gate.dropped() != 0 || gate.refused() != 0 {
        return refuse(
            Section::Stream,
            "an unpressured gate sheds and refuses nothing",
        );
    }
    if gate.push(1_u32).is_err() || gate.pop() != Some(1_u32) {
        return refuse(Section::Stream, "a retained event pops back");
    }
    let feed: Mutex<Vec<Vec<u32>>> = Mutex::new(vec![vec![4, 5], vec![1, 2, 3]]);
    let report: PumpReport = driver.block_on(vocab_prices(scope, &feed))?;
    if report.handled != 5 || report.dropped != 0 || report.refused != 0 {
        return refuse(
            Section::Stream,
            "every feed event is handled, none shed, none refused",
        );
    }
    say(&format!(
        "stream: handled {} dropped {} refused {}",
        report.handled, report.dropped, report.refused
    ))?;
    Ok(())
}

/// Justification, written as `justify with (rules):`: allowed, the step runs;
/// blocked, it stops with the rule's name before its body.
fn governed(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let allowed = driver.block_on(vocab_governed(scope, &Justify::empty()))?;
    if allowed != 7 {
        return refuse(Section::Justify, "an allowed block gives back its value");
    }
    let closed = Justify::new(vec![Rule::new("vocab-closed", |_| Verdict::Block {
        reason: String::from("vocab-closed-hours"),
    })]);
    match driver.block_on(vocab_governed(scope, &closed)) {
        Err(FlowError::Justified { rule, .. }) if rule == "vocab-closed" => {
            say(&format!("justify: the block stopped at {rule}"))?;
        }
        _ => {
            return refuse(Section::Justify, "a blocked block stops naming its rule");
        }
    }
    Ok(())
}

/// Typed domains: no registry installed, so both calls fail typed, and the
/// boundary maps success and failure without touching either.
fn typed(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let undeclared: Result<u16, VocabFailed> =
        driver.block_on(observe_typed::<VocabCounter>(scope, "7"));
    if undeclared.is_ok() {
        return refuse(Section::Typed, "an undeclared source must fail typed");
    }
    let unacted: Result<(), VocabFailed> =
        driver.block_on(act_typed::<VocabPage>(scope, "oncall", 2_u16));
    if unacted.is_ok() {
        return refuse(Section::Typed, "an undeclared action must fail typed");
    }
    if map_domain::<u16, VocabFailed>(Ok(7_u16)) != Ok(7_u16) {
        return refuse(
            Section::Typed,
            "a success crosses the domain boundary unchanged",
        );
    }
    let mapped: Result<u16, VocabFailed> = map_domain(Err(FlowError::failed("vocab-down")));
    if mapped.is_ok() {
        return refuse(Section::Typed, "a failure crosses as the domain's error");
    }
    say("typed: undeclared domains fail typed, the boundary maps both ways")?;
    Ok(())
}

/// Durable words: `remember` runs its block once, `admit` admits only a
/// registered operation, and `ready` is released by the pool's signal.
fn durable(driver: &Handle, scope: &Scope) -> Result<(), VocabularyError> {
    let asked = AtomicU32::new(0);
    let price = driver.block_on(vocab_quote(scope, &asked))?;
    if price != 40 || asked.load(Ordering::SeqCst) != 1 {
        return refuse(
            Section::Durable,
            "a remembered block runs once and gives its value",
        );
    }
    let gate = vocab_gate()?;
    let wanted = driver.block_on(vocab_proposal(scope, &gate, b"op=ping\n"))?;
    if wanted != 1 {
        return refuse(
            Section::Durable,
            "the admitted plan wants its one operation",
        );
    }
    if !matches!(
        driver.block_on(vocab_proposal(scope, &gate, b"op=read-report\n")),
        Err(FlowError::Refused { .. })
    ) {
        return refuse(
            Section::Durable,
            "an operation past the run's grant is refused",
        );
    }
    let db: Readiness<u32> = Readiness::new("vocab-pool")?;
    db.ready(Generation::FIRST, 8)?;
    let size = driver.block_on(vocab_pooled(scope, &db))?;
    if size != 8 {
        return refuse(Section::Durable, "the wait is released with the pool");
    }
    say(&format!(
        "durable: remembered {price}, admitted {wanted} operation, pool of {size}"
    ))?;
    Ok(())
}
