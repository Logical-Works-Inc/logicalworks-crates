//! `verb` owns the four fixed verb traits and enforces INV-BOT-FOUR-VERBS:
//! Observe, Evaluate, Execute, Query. No fifth verb without a crate-level change.
//!
//! [`RefreshReason`](crate::verb::RefreshReason) is not a verb. It is the typed statement a source makes
//! about its own caching through [`Observe::cache_state`](crate::verb::Observe::cache_state), and it exists because
//! the substrate's "unchanged, so do not look again" shortcut is only sound
//! while the value it compares against is too.

use super::cap::{Auth, Cap};
use super::ecs::EcsError;
use crate::clock::Clock;
use lgwks_std::hash::Digest;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// A boxed, non-`Send` future used to type-erase the async verbs behind the
/// `Bot`'s dynamic chains and behind [`PipelineStep`](crate::domain::flow::PipelineStep). The public
/// verb traits declare return-position `impl Future`, so a domain still writes
/// `async fn` in its impl and only the erasure boundary boxes — which is what
/// avoids an `async-trait` dependency.
///
/// Public because it appears in the public `PipelineStep` signature: an
/// implementer must be able to name the return type.
#[doc(hidden)]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

// ── Torn reads ─────────────────────────────────────────────────────────────

/// Which axis of a subject's identity moved between two reads.
///
/// Typed rather than a boolean, because the three axes have different repairs:
/// a length that moved is a write in progress, a modification time that moved
/// alone is a `touch`, and a digest that moved with neither is a subject whose
/// bytes changed without the filesystem noticing.
///
/// Defined here, with the verb whose failure carries it, so the world layer's
/// error can name [`Unstable`] without importing the stable-read protocol that
/// produces it; `stability` re-exports both under their old paths.
///
/// # Examples
///
/// ```
/// assert_eq!(lgwks_runtime::verb::Drift::Length.to_string(), "length");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Drift {
    /// The subject's reported length is not the same on both reads.
    Length,
    /// The subject's modification time is not the same on both reads.
    Modified,
    /// The subject's bytes are not the same on both reads, although its length
    /// and its modification time are.
    ///
    /// A distinct axis rather than a variant of length: an in-place rewrite to
    /// the same number of bytes within one filesystem timestamp granularity is
    /// the case this names, and it is exactly the case a size-and-mtime check
    /// alone admits.
    Contents,
    /// One of the two reads returned fewer bytes than the subject reported.
    ///
    /// The read was cut short, so the subject's identity was never established
    /// at all. Never reported for a pair whose bytes agree, which is why it is
    /// the last check rather than the first.
    Truncated,
}

impl Drift {
    /// A stable short name, for a report that is keyed by string.
    ///
    /// # Examples
    ///
    /// ```
    /// assert_eq!(lgwks_runtime::verb::Drift::Truncated.as_str(), "truncated");
    /// ```
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Modified => "modified",
            Self::Contents => "contents",
            Self::Truncated => "truncated",
        }
    }
}

impl fmt::Display for Drift {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A subject that never presented the same identity twice.
///
/// Carries the two readings that were compared when the attempt gave up, so a
/// caller reporting the failure can say *which* bytes it saw rather than only
/// that it saw two of them.
///
/// # Examples
///
/// ```
/// use std::time::SystemTime;
/// use lgwks_runtime::stability::{Reading, read_stable};
///
/// // A writer that never pauses: every read sees a longer subject.
/// let mut n = 0_u64;
/// let torn = read_stable(|| { n += 1; Ok(Reading::of_subject(vec![0; n as usize], n, SystemTime::UNIX_EPOCH)) });
/// let unstable = torn.err().and_then(|failure| failure.unstable().copied()).ok_or("settled")?;
/// assert!(unstable.to_string().starts_with("the subject did not settle"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unstable {
    /// How many reads the attempt took before it gave up.
    reads: u32,
    /// The axis that moved on the last comparison.
    drift: Drift,
    /// The digest of the reading held from the previous comparison.
    held: Digest,
    /// The digest of the reading that disagreed with it.
    observed: Digest,
}

impl Unstable {
    /// The refusal of a subject that moved on `reads` consecutive comparisons.
    #[must_use]
    pub(crate) const fn new(reads: u32, drift: Drift, held: Digest, observed: Digest) -> Self {
        Self {
            reads,
            drift,
            held,
            observed,
        }
    }

    /// How many reads the attempt took.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::time::SystemTime;
    /// # use lgwks_runtime::stability::{MAX_STABILITY_READS, Reading, read_stable};
    /// # let mut n = 0_u64;
    /// # let torn = read_stable(|| { n += 1; Ok(Reading::of_subject(vec![0; n as usize], n, SystemTime::UNIX_EPOCH)) });
    /// # let unstable = torn.err().and_then(|f| f.unstable().copied()).ok_or("settled")?;
    /// assert_eq!(unstable.reads(), MAX_STABILITY_READS);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn reads(&self) -> u32 {
        self.reads
    }

    /// The axis that moved on the last comparison.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::time::SystemTime;
    /// # use lgwks_runtime::stability::{Reading, read_stable};
    /// # let mut n = 0_u64;
    /// # let torn = read_stable(|| { n += 1; Ok(Reading::of_subject(vec![0; n as usize], n, SystemTime::UNIX_EPOCH)) });
    /// # let unstable = torn.err().and_then(|f| f.unstable().copied()).ok_or("settled")?;
    /// assert!(!unstable.drift().as_str().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn drift(&self) -> Drift {
        self.drift
    }

    /// The digest of the reading the attempt was holding.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::time::SystemTime;
    /// # use lgwks_runtime::stability::{Reading, read_stable};
    /// # let mut n = 0_u64;
    /// # let torn = read_stable(|| { n += 1; Ok(Reading::of_subject(vec![0; n as usize], n, SystemTime::UNIX_EPOCH)) });
    /// # let unstable = torn.err().and_then(|f| f.unstable().copied()).ok_or("settled")?;
    /// assert_ne!(unstable.held(), unstable.observed());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn held(&self) -> Digest {
        self.held
    }

    /// The digest of the reading that disagreed with it.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::time::SystemTime;
    /// # use lgwks_runtime::stability::{Reading, read_stable};
    /// # let mut n = 0_u64;
    /// # let torn = read_stable(|| { n += 1; Ok(Reading::of_subject(vec![0; n as usize], n, SystemTime::UNIX_EPOCH)) });
    /// # let unstable = torn.err().and_then(|f| f.unstable().copied()).ok_or("settled")?;
    /// assert_ne!(unstable.observed(), unstable.held());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn observed(&self) -> Digest {
        self.observed
    }
}

impl fmt::Display for Unstable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the subject did not settle: {} moved across {} read(s)",
            self.drift, self.reads
        )
    }
}

// ── Observe ────────────────────────────────────────────────────────────────

/// Why a source cannot be trusted to answer "has this changed?" this tick.
///
/// The substrate keeps a value per source and skips a poll whose answer would
/// be the value it already holds. That shortcut is only sound while the
/// *baseline* is sound, and four things can make it unsound without the
/// substrate noticing: the transport went away, a bounded queue overflowed and
/// dropped the changes the baseline would have absorbed, a remote key the
/// baseline was derived from has been rotated or evicted, or an invalidation
/// the source owes its reader could not be delivered. In every one of them the
/// substrate's answer to "unchanged" is indistinguishable from "I stopped
/// looking", so each one forces the next tick to re-observe rather than settle
/// into a permanent quiet state.
///
/// Typed rather than a boolean for the same reason the rest of this crate is:
/// the caller's repair differs per cause. A reconnect is not a stale key, and a
/// queue that overflowed needs a bound raised rather than a key rotated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RefreshReason {
    /// The transport this source reads over is gone.
    ///
    /// A subscription, a socket, or a handle the domain holds went away. The
    /// cached value is still the last thing it saw, which is not the same as
    /// the thing it is now.
    Disconnected,
    /// A bounded queue or ring between the producer and this source overflowed.
    ///
    /// The baseline absorbed a window of changes the overflow ate. Nothing that
    /// happened inside that window was ever compared, so the baseline is stale
    /// by an amount nobody can name.
    WatchOverflow,
    /// The remote key this source's baseline was derived from is no longer the
    /// current one — rotated, evicted, or aged out.
    ///
    /// The value is readable and unchanged, which is exactly the trap: a poll
    /// against the new key would return the *new* revision's value, and the
    /// comparison against a value keyed on the old one can never match.
    StaleRemoteKey,
    /// An invalidation this source owes its reader could not be delivered.
    ///
    /// The producer has moved on and the notification that would have said so
    /// did not arrive, so nothing distinguishes "nothing changed" from "the
    /// change was never announced".
    InvalidationFailed,
    /// An intermediate value was replaced before any entry acted on it.
    ///
    /// Reported only in latest-state mode, and only where the replacement is
    /// the substrate's own decision rather than a domain failure: the walk was
    /// still walking generation *N* when generation *N+1* arrived, so *N* will
    /// never be acted on and *N+1* will be. That is not a loss — the value was
    /// never due — but it is also not a success and not a retire, and a report
    /// that folded it into either would answer a question this is the answer to.
    Superseded,
}

impl RefreshReason {
    /// Whether this reason means the source's cached baseline is unsound.
    ///
    /// [`Self::Superseded`] is the one arm that does not: nothing was lost, and
    /// the newer value that replaced it is already on its way through the
    /// walk. It is reported for the same caller-visible reason — "you did not
    /// see every value" — and it is deliberately not a reason to re-observe,
    /// because the value that would be re-observed is the one already queued.
    #[must_use]
    pub const fn invalidates_baseline(self) -> bool {
        !matches!(self, Self::Superseded)
    }

    /// A stable short name, for a report that is keyed by string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::WatchOverflow => "watch-overflow",
            Self::StaleRemoteKey => "stale-remote-key",
            Self::InvalidationFailed => "invalidation-failed",
            Self::Superseded => "superseded",
        }
    }
}

impl core::fmt::Display for RefreshReason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// When the world polls a source, and whether the source asks for a tick of its
/// own (ADR 0006 R5).
///
/// A world driven by its wakes and deadlines ticks only when one of them is
/// due, and a tick polls only the sources that are due on it, so an idle world
/// costs no tick and no poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cadence {
    /// Polled on every tick the world runs, and never the reason for one: the
    /// cadence of a source that learns everything by being asked.
    Tick,
    /// Polled once this much bot-clock time has passed since its last poll; the
    /// world ticks at that deadline. A zero period is refused at build.
    Every(Duration),
    /// Polled only on the tick after its wake handle was signalled
    /// (`WakeHandle::for_source`); wakes before that tick coalesce into one poll.
    /// Polled once on the world's first tick, for its baseline.
    Wake,
}

/// Watch a source. Poll, listen, stream. Produces a value each tick.
///
/// Takes an `(Auth, ())` tuple: the proof must cover [`required_caps`](Observe::required_caps)
/// or `poll` denies before touching the source. A domain that implements
/// `Observe` can be bound to `(condition, action)` tuples in a bot spec.
/// The framework calls `poll` once per tick for each source bound to a chain.
pub trait Observe {
    /// The value produced each observation tick.
    type Output;

    /// Capabilities this observer requires. Checked at `Bot::build()`, and
    /// proven per call by the `Auth` half of the tuple.
    fn required_caps(&self) -> &[Cap];

    /// Poll the source for the current state.
    ///
    /// Declared as a return-position [`Future`] rather than `async fn` so the
    /// trait carries no crate-level lint suppression: the returned future is
    /// local to the driving thread (not `Send`), because `lgwks_std::task`
    /// drives bots on one thread and a domain may hold thread-local state; a
    /// `Send` bound would force every domain to be `Send` and rule out the
    /// thread-local state `Bot::tick` is built for. `Bot::tick` polls every
    /// source concurrently.
    fn poll(&self, call: (Auth, ())) -> impl Future<Output = Result<Self::Output, EcsError>>;

    /// The state of this source's own caching, when it has one.
    ///
    /// Returns `None` for a source that holds no cache and therefore has no
    /// baseline to invalidate: every one of its polls is a fresh read and there
    /// is nothing to force. A source that *does* cache must say so here, and
    /// must return a reason rather than a value the substrate would have to
    /// guess the meaning of.
    ///
    /// Polled after [`Observe::poll`], on the same tick, and read without
    /// awaiting anything: it is a statement about state the poll already
    /// touched, not another call into the source. The substrate forces its next
    /// poll exactly when this reports a
    /// [`RefreshReason::invalidates_baseline`]
    /// reason, and records the reason on the tick report.
    fn cache_state(&self) -> Option<RefreshReason> {
        None
    }

    /// This source's own revision of its value, when it has one.
    ///
    /// The cheap answer to "has anything moved?", and the substrate's second
    /// change-detection path beside the value comparison it always does. When a
    /// source reports `Some(revision)` and that revision is the one the substrate
    /// last **committed** for this chain, the substrate **skips the poll
    /// entirely**: no future is built, no value is boxed, and nothing is
    /// allocated. The check is one call and one integer comparison.
    ///
    /// # The contract, which is the whole of the method
    ///
    /// **A revision moves if and only if the value moves.** Both directions, and
    /// the cost of each failure is different:
    ///
    /// - A revision that does **not** move while the value does is a **missed
    ///   effect**: the bot goes quiet about a change that happened. That is the
    ///   failure this substrate exists to avoid, and nothing downstream can
    ///   recover it.
    /// - A revision that moves while the value does is a **spare poll**: the
    ///   source is polled, the value compares equal, nothing commits, and the
    ///   substrate asks again next tick. It costs a poll and never suppresses
    ///   work — which is why the substrate does not "correct" it by committing
    ///   the revision anyway: believing a revision that lied once is how a later
    ///   real change is skipped.
    ///
    /// So the substrate believes a reported revision, and a source that cannot
    /// keep that promise returns `None`.
    ///
    /// # When `None` is the right answer, and it usually is
    ///
    /// **`None` is the default, and most sources are correct to leave it.** A
    /// revision only pays when something *other than the poll* maintains it. A
    /// source whose poll is how it learns everything about the world — an HTTP
    /// `GET`, a file read, a `gh` snapshot, a process dispatch — has no revision
    /// to report: the poll is what would discover that anything moved, so asking
    /// first asks the question the poll answers. Those sources take the
    /// comparison path, which is what the substrate does anyway.
    ///
    /// A revision is for a source whose world is pushed at it: a subscription, a
    /// socket, a filesystem watcher, or a counter another component already
    /// maintains. For those, one comparison per tick replaces a poll.
    ///
    /// Every source this crate ships takes the comparison path, and the table of
    /// which takes which, with the reason for each, is in
    /// [`docs/bot-on-ecs.md`](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/main/docs/bot-on-ecs.md)
    /// §4.1. It is a table rather than a claim because the answer is a property of
    /// each domain's poll, and a reader deciding whether to implement this is
    /// deciding whether their own source has a cheaper question to ask.
    ///
    /// # What it is compared against
    ///
    /// The revision of the value the substrate last **committed** for this chain,
    /// and the commitment is the only thing that moves it. A poll that failed, was
    /// cancelled at its deadline, or produced a value equal to the one already
    /// held commits no revision — so the next tick asks again. That is the
    /// fingerprint-commit rule (#99 / INV-BOT-5) applied to a change tick instead
    /// of a digest: **a revision is committed together with its value, or not at
    /// all**, and a revision committed alone would make a failed read look like
    /// "nothing changed" for ever.
    ///
    /// Equality is the only comparison. A revision that wraps, or regresses, is a
    /// *different* revision and is therefore a change: there is no ordering here
    /// to get wrong, and a source is free to use a saturating counter, a
    /// timestamp in its own units, or a content digest as its revision.
    ///
    /// Read on the calling thread before the poll it may skip, and never while a
    /// poll of this source is in flight: the revision belongs to the value the
    /// substrate holds, so a revision read beside a pending poll could describe a
    /// value the poll never returns.
    #[must_use]
    fn revision(&self) -> Option<u64> {
        None
    }

    /// When the world polls this source. [`Cadence::Tick`], every tick the
    /// world runs, unless the source says otherwise.
    fn cadence(&self) -> Cadence {
        Cadence::Tick
    }

    /// A legacy, detached digest of the source state.
    ///
    /// # What this is for
    ///
    /// `EcsBot` no longer uses this method to suppress a later [`Observe::poll`]
    /// call. A value can change from A to B and back to A while the poll future
    /// is pending; a digest read before that future cannot be safely paired with
    /// the value the future eventually returns. Remove overrides of this method.
    ///
    /// The default remains `None` so existing observers keep compiling. This
    /// method will be removed in the next breaking release.
    #[deprecated(
        since = "0.5.0",
        note = "a detached fingerprint cannot be bound to an async poll result and is no longer used by EcsBot"
    )]
    fn fingerprint(&self) -> Option<u128> {
        None
    }

    /// The domain identifier (e.g. `"gh::pr_status"`).
    fn domain_id(&self) -> &str;
}

// ── Evaluate ───────────────────────────────────────────────────────────────

/// Gate on a condition. Boolean over observed state. The `condition` half of
/// the `(condition, action)` tuple.
///
/// Pure: takes no `Auth` because it performs no side effect and returns only
/// a boolean. Authority was proven when the observed value was produced and
/// is proven again when the action runs.
pub trait Evaluate<T> {
    /// Returns `true` when the condition is met.
    fn check(&self, value: &T) -> Result<bool, EcsError>;

    /// The condition identifier (e.g. `"changed"`, `"threshold::below(5)"`).
    fn condition_id(&self) -> &str;
}

/// Blanket: closures are evaluators.
impl<T, F> Evaluate<T> for F
where
    F: Fn(&T) -> bool,
{
    fn check(&self, value: &T) -> Result<bool, EcsError> {
        Ok((self)(value))
    }

    fn condition_id(&self) -> &str {
        "<closure>"
    }
}

// ── Execute ────────────────────────────────────────────────────────────────

/// Whether the effect an action models reaches outside this process.
///
/// The distinction an ephemeral journal exists to enforce: a local effect is
/// gone with the process, and an external one outlives it. An adapter that
/// does not declare is treated as [`EffectLifetime::External`] — the
/// conservative default, because an unclassified handoff is exactly the one
/// that must not be allowed to leave on a record that cannot survive the writer
/// (issue #100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EffectLifetime {
    /// Local to this process. An ephemeral journal may host it.
    Local,
    /// Reaches a receiver outside this process: a file, a socket, a queue.
    /// Requires a journal that survives the writer dying, and the
    /// `DispatchPrepared` acknowledgment has to say so.
    External,
}

/// Perform a side effect. Capability-gated. The callable surface, the
/// `action` half of the `(condition, action)` tuple, invoked as
/// [`Execute::execute_action`].
///
/// Takes an `(Auth, input)` tuple: the proof must cover
/// [`required_caps`](Execute::required_caps) or `execute_action` denies before
/// acting.
pub trait Execute {
    /// Input to the action.
    type Input;
    /// Output of the action.
    type Output;

    /// Capabilities this action requires. Checked at `Bot::build()`, and
    /// proven per call by the `Auth` half of the tuple.
    fn required_caps(&self) -> &[Cap];

    /// Whether the effect this action models reaches outside this process.
    ///
    /// Defaults to [`EffectLifetime::External`]. An action that is only local
    /// says so; an action that does not is refused at the handoff rather than
    /// admitted on a record that cannot outlive the process.
    fn effect_lifetime(&self) -> EffectLifetime {
        EffectLifetime::External
    }

    /// The input as the bytes an approval decision is made against, or `None`
    /// when this action cannot name them.
    ///
    /// The default is `None`: most actions model their input as a typed value
    /// with no canonical bytes, and an unprovable approval is no approval — an
    /// `act` the policy gates is refused when the run holds no `Approved`
    /// (`script::Approved`, under the `script` feature) whose digest matches
    /// these bytes. An action that runs under approval
    /// overrides this with the canonical encoding both sides agree on; a flow
    /// parks those same bytes, and the host refuses a decision that names any
    /// others.
    fn archive_input(&self, _input: &Self::Input) -> Option<Vec<u8>> {
        None
    }

    /// Perform the effect this action models, after `call.0` proves the
    /// required caps. Awaited by `Bot::tick` in chain order; blocking work
    /// belongs on a `lgwks_std::task::BlockingPool` the domain owns.
    ///
    /// Declared as a return-position [`Future`] for the same reason as
    /// [`Observe::poll`]: no crate-level suppression, and the future stays
    /// local to the driving thread.
    fn execute_action(
        &self,
        call: (Auth, &Self::Input),
    ) -> impl Future<Output = Result<Self::Output, EcsError>>;

    #[doc(hidden)]
    /// [`Execute::execute_action`] on the clock of the flow that runs it.
    ///
    /// The seam `script!`'s `act` uses: a flow's scope names a clock, and an
    /// action that waits — `OpenIssue` in the `gh::issue` domain settles a
    /// create by polling the listing — must wait on that clock, not on the
    /// process's wall timer. The default is the plain call, so every action
    /// that does not wait costs nothing and needs no change.
    ///
    /// Hidden because it is the expansion that names it, like
    /// `Scope::enter_at`; a consumer writes `act` and never this.
    fn execute_action_on(
        &self,
        _clock: &Clock,
        call: (Auth, &Self::Input),
    ) -> impl Future<Output = Result<Self::Output, EcsError>> {
        self.execute_action(call)
    }

    /// The domain identifier (e.g. `"notify::slack"`).
    fn domain_id(&self) -> &str;
}

// ── Query ──────────────────────────────────────────────────────────────────

/// Read without side effects. Direct call, no causal chain required.
///
/// Takes an `(Auth, input)` tuple like [`Execute`]: reads cross trust
/// boundaries too, so the proof must cover
/// [`required_caps`](Query::required_caps).
pub trait Query {
    /// Input to the query.
    type Input;
    /// Output of the query.
    type Output;

    /// Capabilities this query requires.
    fn required_caps(&self) -> &[Cap];

    /// Run the query.
    ///
    /// Declared as a return-position [`Future`] for the same reason as
    /// [`Observe::poll`]: the future stays local to the driving thread and the
    /// trait needs no crate-level lint suppression.
    fn query(
        &self,
        call: (Auth, &Self::Input),
    ) -> impl Future<Output = Result<Self::Output, EcsError>>;

    /// The identifier the query reports in findings (e.g. `"gh::pr_status"`).
    fn domain_id(&self) -> &str;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four verbs INV-BOT-FOUR-VERBS fixes, as the module declares them.
    const VERBS: [&str; 4] = ["Observe", "Evaluate", "Execute", "Query"];

    /// Collects every `pub trait NAME` this source declares, in file order.
    ///
    /// The scan is deliberately textual: the invariant is about the *set of
    /// verbs*, and a test that asserted it through trait objects would fail to
    /// notice a fifth trait nobody has bound yet.
    fn declared_traits(source: &str) -> Vec<&str> {
        let mut names = Vec::new();
        for line in source.lines() {
            let Some(rest) = line.trim().strip_prefix("pub trait ") else {
                continue;
            };
            // A split yields at least one piece, so the first piece is the
            // declared name; an empty piece (or none) means the line names no
            // trait and the line is skipped rather than recorded under "".
            let Some(name) = rest
                .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                .next()
                .filter(|name: &&str| !name.is_empty())
            else {
                continue;
            };
            names.push(name);
        }
        names
    }

    #[test]
    fn the_module_declares_exactly_the_four_reviewed_verbs() {
        let declared = declared_traits(include_str!("verb.rs"));
        assert_eq!(
            declared, VERBS,
            "INV-BOT-FOUR-VERBS fixes this set; a fifth verb is a crate-level change"
        );
    }

    /// #1016: the crate root exports `script!`, `try_join!`, `script`, `kernel`
    /// and `app`, so the verbs have one path, this module, and a fifth verb can
    /// only arrive where `the_module_declares_exactly_the_four_reviewed_verbs`
    /// reads.
    #[test]
    fn the_crate_root_reexports_no_verb() {
        let lib = include_str!("lib.rs");
        for verb in VERBS {
            assert!(
                !lib.lines()
                    .any(|line| line.trim_start().starts_with("pub use") && line.contains(verb)),
                "the crate root re-exports {verb}; the verbs have one path, `verb`"
            );
        }
    }

    #[test]
    fn a_closure_is_still_an_evaluator() {
        let above_one = |value: &u8| *value > 1;
        let verdict = above_one.check(&2);
        assert!(
            matches!(verdict, Ok(true)),
            "the blanket impl is what binds a bot spec to a condition: {verdict:?}"
        );
        assert_eq!(
            above_one.condition_id(),
            "<closure>",
            "findings render this identifier, so it is part of the surface"
        );
    }

    /// Every reason a source can declare, and whether it invalidates the
    /// baseline the substrate compares against.
    ///
    /// Written as one table rather than four separate tests because the property
    /// is the *partition*: exactly one arm must decline to invalidate, and an
    /// arm added later that defaults the wrong way would not fail any of four
    /// independent tests.
    #[test]
    fn only_supersession_leaves_the_baseline_sound() {
        let cases: [(RefreshReason, bool, &str); 5] = [
            (RefreshReason::Disconnected, true, "disconnected"),
            (RefreshReason::WatchOverflow, true, "watch-overflow"),
            (RefreshReason::StaleRemoteKey, true, "stale-remote-key"),
            (
                RefreshReason::InvalidationFailed,
                true,
                "invalidation-failed",
            ),
            (RefreshReason::Superseded, false, "superseded"),
        ];
        for (reason, invalidates, name) in cases {
            assert_eq!(
                reason.invalidates_baseline(),
                invalidates,
                "{name} invalidates the cached baseline: {invalidates}"
            );
            assert_eq!(reason.as_str(), name, "the report keys on this spelling");
            assert_eq!(
                reason.to_string(),
                name,
                "Display and the stable name are one spelling, not two"
            );
        }
    }
}
