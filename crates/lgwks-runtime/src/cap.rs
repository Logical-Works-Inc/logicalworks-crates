//! `cap` owns the capability token for bot domains and enforces
//! INV-BOT-CAP-DOTTED: the shipped capabilities are dotted string names drawn
//! from the bot vocabulary, in the same shape as the capability model used
//! across this project. [`Cap::new`](crate::cap::Cap::new) accepts any name by convention: custom
//! capabilities are data-driven (`Cap::new("your.domain.cap")`), so the
//! constructor cannot reject unknown names without breaking that path.
//! Enforcement is by equality at the gate (`required ⊆ granted`): an unknown or
//! misspelled name simply never matches a grant. Prefer the
//! [`Cap::NET`](crate::cap::Cap::NET)/[`Cap::FS`](crate::cap::Cap::FS)/[`Cap::SYS`](crate::cap::Cap::SYS)/[`Cap::NOTIFY`](crate::cap::Cap::NOTIFY)
//! constants and their shorthand constructors for shipped capabilities.
//!
//! Names ([`Cap`](crate::cap::Cap)) are forgeable labels; authority is the sealed
//! [`Auth`](crate::cap::Auth) proof, minted only by
//! [`GrantSet`](crate::gate::GrantSet). Every
//! side-effecting verb takes `(Auth, input)` tuples and checks coverage
//! before acting. This stops confused-deputy calls and accidental ungated
//! use; it is not a sandbox, since in-process code can always dial out
//! directly, so the guarantee is explicit, auditable authority, not
//! confinement.

use lgwks_std::json::{Deserialize, Serialize};
use lgwks_std::task::BlockingPool;
use std::borrow::Cow;
use std::fmt;
use std::time::Duration;

use super::clock::Clock;
use super::error::KernelError;
use super::gate::GrantSet;
use super::skew::{MonoDeadline, SkewBound, lease_holds};

/// A capability permission required by a bot domain.
///
/// Dotted string name: `bot.net`, `bot.fs`, `bot.sys`, `bot.notify`. Compared
/// by name equality. The gate checks `required ⊆ granted` before a bot builds.
///
/// # Why the name is a `Cow<'static, str>`
///
/// Almost every capability in a running bot is one of the shipped constants,
/// and the rest are dotted names built once from configuration. A `String`
/// would make the common case pay for the rare one: [`Cap::net`] would
/// allocate, and — because `GrantSet::issue` mints a proof by copying the
/// requirement list — every effect execution would re-allocate the same four
/// constants. `Cow::Borrowed` makes the shipped case a pointer copy, so
/// cloning a shipped capability is free and authority for it costs no
/// allocation at all.
///
/// Equality, ordering and hashing all compare the *contents*, so a `Borrowed`
/// and an `Owned` spelling of the same name are one capability — which is what
/// makes a deserialized `Cap` interchangeable with a constant rather than a
/// second, unequal one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
pub struct Cap(Cow<'static, str>);

impl Cap {
    /// Network access: HTTP, WebSocket, API calls.
    pub const NET: &str = "bot.net";
    /// Filesystem access: read, write, watch paths.
    pub const FS: &str = "bot.fs";
    /// System access: process control, environment.
    pub const SYS: &str = "bot.sys";
    /// Notification delivery: Slack, email, webhook push.
    pub const NOTIFY: &str = "bot.notify";

    /// Construct a capability from its dotted name. Any name is accepted:
    /// authority is decided by the grant set, not by this constructor, so an
    /// unknown name is a capability nothing grants rather than an error here.
    pub fn new(name: impl Into<Cow<'static, str>>) -> Self {
        Self(name.into())
    }

    /// The dotted name, which is the stable identity.
    ///
    /// Borrowed, never copied: the name lives in the capability, and every
    /// caller here wants to read it, log it, or compare it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    /// Shorthand for `Cap::new(Cap::NET)`.
    #[must_use]
    pub fn net() -> Self {
        Self::new(Self::NET)
    }

    /// Shorthand for `Cap::new(Cap::FS)`.
    #[must_use]
    pub fn fs() -> Self {
        Self::new(Self::FS)
    }

    /// Shorthand for `Cap::new(Cap::SYS)`.
    #[must_use]
    pub fn sys() -> Self {
        Self::new(Self::SYS)
    }

    /// Shorthand for `Cap::new(Cap::NOTIFY)`.
    #[must_use]
    pub fn notify() -> Self {
        Self::new(Self::NOTIFY)
    }
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ── What a check found missing ───────────────────────────────────────────────

/// The domain that declared a capability requirement.
///
/// Carried so a denial names something a person can act on. `bot.net` alone
/// says what is missing; `gh::pr_status` says *who is asking*, which is the
/// question an operator actually has — a bot with twelve sources should not
/// have to be bisected to learn which one wants the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Demand {
    /// The domain identifier that declared the requirement.
    domain: String,
}

impl Demand {
    /// Record the domain that required a capability.
    #[must_use]
    pub fn new(domain: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
        }
    }

    /// The domain identifier, as its `domain_id` reports it.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.domain
    }
}

/// One requirement that a check found ungranted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortage {
    /// The capability that was required and not granted.
    required: Cap,
    /// Who declared the requirement, when the check site knows.
    ///
    /// `None` for a bare [`Auth::check`] and for [`GrantSet::admit`]: both are
    /// handed a capability list and no caller, and a `&[Cap]` does not say who
    /// assembled it. The two sites that *do* know — bot admission and the
    /// substrate's per-entry check — fill it in, so a denial a person must act
    /// on names the domain to act on.
    demand: Option<Demand>,
}

impl Shortage {
    /// Record one unmet requirement.
    ///
    /// `pub(crate)` rather than public: a shortage is a fact a check observed,
    /// and a caller that can mint one can assert a denial that never happened.
    pub(crate) fn new(required: Cap, demand: Option<Demand>) -> Self {
        Self { required, demand }
    }

    /// The capability that was required and not granted.
    #[must_use]
    pub fn required(&self) -> &Cap {
        &self.required
    }

    /// Who declared the requirement, when the check site knew.
    #[must_use]
    pub fn demand(&self) -> Option<&Demand> {
        self.demand.as_ref()
    }
}

/// Every requirement a check found ungranted, at once.
///
/// The unit of a denial is the whole shortfall, not its first element, and that
/// is the entire reason this type exists. A check that returns one missing
/// capability at a time makes admission a loop: the caller grants what they were
/// told, tries again, and is told the next word. Nothing in the loop is
/// *wrong* — each pass reports a true fact — but the repair is serialised
/// against the check, so a requirement list of length `n` costs `n` round trips
/// to discover, and the person on the other end experiences it as a build that
/// keeps refusing for reasons that keep changing.
///
/// The check already computed the whole answer: it is `required` minus
/// `granted`. This type is that difference reported without discarding the rest
/// of it, so one pass names every unmet requirement and the repair is written
/// once. The cost is that the type is a list rather than a scalar; the benefit
/// is that the list is complete.
///
/// **Never empty, and that is a property of the type rather than a rule about
/// it.** The first requirement is a field and the remainder is a `Vec`, so the
/// empty case is unrepresentable and [`first`](Deficit::first) is total without
/// a panic path. The obvious shape — one `Vec<Shortage>` plus a documented
/// precondition — was rejected here because this crate forbids `expect` and
/// `panic`, so the only ways to make `first()` total over a `Vec` would be an
/// unwrap that cannot be written or a returned `Option` every caller would have
/// to dismiss knowing it can never be `None`. Making the state
/// unrepresentable costs one field and removes the question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deficit {
    /// The first requirement that was not met.
    first: Shortage,
    /// The rest, in the order admission asked for them, each named once.
    rest: Vec<Shortage>,
}

impl Deficit {
    /// Build from a shortfall, or `None` when nothing was missing.
    ///
    /// `Option` rather than a precondition, because that is the honest return
    /// type of "the shortfall, if there is one": the caller is a check that has
    /// just computed a difference and needs to know which of the two it has.
    ///
    /// Crate-private because a caller free to mint a `Deficit` is a caller free
    /// to assert a denial that never happened.
    pub(crate) fn from_shortages(shortages: Vec<Shortage>) -> Option<Self> {
        let mut remaining = shortages.into_iter();
        let first = remaining.next()?;
        Some(Self::new(first, remaining.collect()))
    }

    /// Build from a first requirement and the remainder.
    ///
    /// Total, because non-emptiness is carried by the first argument's type
    /// rather than asserted about a `Vec`. [`from_shortages`](Deficit::from_shortages)
    /// is the form a check wants; this one is what a caller that already holds
    /// the head uses.
    pub(crate) fn new(first: Shortage, rest: Vec<Shortage>) -> Self {
        Self { first, rest }
    }

    /// Every unmet requirement, in the order admission asked for it.
    ///
    /// An iterator rather than a slice, because the first shortage is a field
    /// and the rest are a `Vec`: the two are not contiguous, and collecting
    /// them into one would either copy every shortage or give up the
    /// non-emptiness that makes [`first`](Deficit::first) total.
    pub fn shortages(&self) -> impl Iterator<Item = &Shortage> {
        std::iter::once(&self.first).chain(self.rest.iter())
    }

    /// How many requirements were unmet, counting a capability required by two
    /// domains twice.
    #[must_use]
    pub fn len(&self) -> usize {
        // Saturating rather than `+ 1`: the workspace forbids plain arithmetic,
        // and a shortfall of `usize::MAX` requirements is not a case worth a
        // panic. `len` is only ever compared against small numbers.
        self.rest.len().saturating_add(1)
    }

    /// Whether the shortfall is empty — always `false`, by construction.
    ///
    /// Present because clippy pairs `len` with it, and because a caller folding
    /// deficits together asks the question. The answer being constant is the
    /// point of the type, not an accident of it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The first unmet requirement.
    ///
    /// Total, not an `Option`: a `Deficit` that exists has at least one
    /// shortage, so there is no absence for a caller to handle. This is the
    /// shape the crate used to report for *every* denial — one capability —
    /// available here for a caller that genuinely wants only one.
    #[must_use]
    pub fn first(&self) -> &Shortage {
        &self.first
    }

    /// The grant set that repairs exactly this shortfall.
    ///
    /// The primitive that turns a diagnostic into a repair without a person in
    /// the middle: the shortfall already names every capability that would close
    /// it, so the caller hands back the set the deficit derived rather than
    /// translating a message by hand — which is the step where a repair gets
    /// written for the first shortage and the rest are missed.
    ///
    /// Idempotent under [`GrantSet::grant`], which is consuming and de-dupes, so
    /// folding it into a set the caller already holds reaches a fixed point:
    /// `held.grant(..)` per element, or `shortfall.to_grant_set()` handed
    /// straight to a builder.
    #[must_use]
    pub fn to_grant_set(&self) -> GrantSet {
        self.shortages().fold(GrantSet::empty(), |set, shortage| {
            set.grant(shortage.required.clone())
        })
    }
}

/// Every requirement in `required` that `satisfied` does not accept, in
/// declaration order, each capability named once.
///
/// The membership test is a parameter rather than a fixed call because the two
/// checks answer it differently and both answers are right: [`Auth`] holds a
/// sorted `Vec` and binary-searches it, [`GrantSet`] holds a `HashSet` and
/// hashes. Sharing this walk keeps the two from drifting into reporting
/// different shortfalls for the same hole, which is the failure that would make
/// the completeness property below a per-caller accident.
pub(crate) fn uncovered<F>(required: &[Cap], satisfied: F, demand: Option<&Demand>) -> Vec<Shortage>
where
    F: Fn(&Cap) -> bool,
{
    let mut shortages: Vec<Shortage> = Vec::new();
    for cap in required {
        if satisfied(cap) {
            continue;
        }
        // Named once. A domain that lists the same capability twice is stating
        // one requirement, and reporting it twice would inflate `len` into a
        // number that does not count anything.
        //
        // A linear scan here rather than the `HashSet` the collections guidance
        // would prefer, and the reason is what the two paths cost. This body
        // runs only for a capability that was *not* satisfied, so on the path a
        // running bot takes — every requirement covered — it does not execute
        // at all, and the scan is bounded by the size of the *shortfall*, not
        // of the requirement list. A set would have to be built before the
        // first comparison, which would allocate on the success path to
        // accelerate a failure path. Trading an allocation per check for a
        // scan that never runs is the wrong direction.
        if shortages.iter().any(|shortage| shortage.required == *cap) {
            continue;
        }
        shortages.push(Shortage::new(cap.clone(), demand.cloned()));
    }
    shortages
}

/// Hold the repair a denial derives to its three promises, and return the set it
/// closes: the derived set admits every requirement the deficit named, leaves
/// out what `held` already covers (a deficit is the shortfall, not a restatement
/// of the requirement), and folded into `held` it admits all of `required`
/// while `held` alone does not.
///
/// One check for the two layers that report a deficit, [`Auth`] and
/// [`GrantSet`], so neither test can drift from the promise the other keeps.
#[cfg(test)]
pub(crate) fn assert_repair_closes(
    deficit: &Deficit,
    held: &GrantSet,
    required: &[Cap],
) -> GrantSet {
    let missing: Vec<Cap> = deficit
        .shortages()
        .map(|shortage| shortage.required().clone())
        .collect();
    let repair = deficit.to_grant_set();
    assert!(
        repair.admit(&missing).is_ok(),
        "the derived set must admit every requirement the deficit named: {deficit}"
    );
    for cap in required.iter().filter(|cap| held.grants(cap)) {
        assert!(
            !repair.grants(cap),
            "{cap:?} was already covered, so it is not in the repair: {deficit}"
        );
    }
    // The documented composition: `grant` consumes and de-dupes, so folding the
    // repair into what the caller holds reaches a fixed point.
    let closed = missing
        .iter()
        .fold(held.clone(), |set, cap| set.grant(cap.clone()));
    assert!(
        closed.admit(required).is_ok(),
        "the deficit's set folded into the held set must close the requirement"
    );
    assert!(
        held.admit(required).is_err(),
        "control: the held set alone must not, or the test proves nothing"
    );
    closed
}

// ── Sealed proof ─────────────────────────────────────────────────────────────

/// Proof of granted authority. A tuple struct with a private payload:
/// only [`GrantSet`] can mint one, so presenting an
/// `Auth` proves the host granted every capability it covers. Deliberately
/// not serializable: authority must not round-trip through JSON.
///
/// Check coverage with [`Auth::check`] before any side effect.
///
/// The covered set is held sorted and deduplicated, which is what makes
/// [`check`](Auth::check) logarithmic rather than quadratic. Coverage is asked
/// once per required capability, so a linear scan here is a linear scan inside a
/// loop over the requirement list — `required.len() * granted.len()` string
/// comparisons, growing with the *product* of two counts. Sorting at
/// construction moves that product to `required.len() * log2(granted.len())`,
/// and costs one sort per mint rather than per check. The derivation is
/// measured in `bench/README.md`, where the unsorted form reached 12.9
/// microseconds for 128 capabilities against 3.4 nanoseconds for one.
#[derive(Debug, Clone)]
pub struct Auth {
    /// The capabilities this proof covers, sorted and deduplicated.
    covers: Vec<Cap>,
    /// The credential's own expiry, when the grant that minted it carried one.
    ///
    /// `None` is the ordinary case and it is not "expired": a grant that named
    /// no expiry is a grant that never expires on its own, and conflating the
    /// two would make every ordinary proof look like a lapsed one.
    lease: Option<Lease>,
    /// The blocking pool of the grant set that minted this proof (ADR 0119):
    /// a domain runs the work this proof authorizes on it, so every domain
    /// one bot calls shares that bot's thread ceiling.
    blocking: BlockingPool,
}

/// How long a minted proof stays usable, and on whose clock.
///
/// A **duration on the granting clock**, never a wall-clock timestamp: an
/// instant has no epoch, means nothing on another host, and is exactly the
/// value INV-BOT-30 forbids persisting as though it were a time. Two proofs
/// minted on two hosts therefore both read "how long since I was issued", which
/// is the only comparison two hosts can make soundly.
///
/// The expiry is a [`MonoDeadline`] on the granting clock, judged on a foreign
/// clock only through [`crate::skew::lease_holds`] with the lease's
/// [`SkewBound`]. A direct comparison of the deadline against a foreign reading
/// assumes the clocks agree, which is the defect [`crate::skew`] exists to
/// prevent.
#[derive(Debug, Clone)]
struct Lease {
    /// The clock the expiry is measured on, shared with whoever issued it.
    clock: Clock,
    /// The reading on that clock at which the proof stops being usable.
    expires_at: Duration,
    /// How far a judging host's clock may disagree with the granting clock
    /// before a cross-host check refuses (issue #278, row 2).
    ///
    /// Judged only by [`Auth::check_remote`](Auth::check_remote): the
    /// same-clock [`Auth::check`](Auth::check) reads the granting clock
    /// itself, where any disagreement is a defect rather than drift and the
    /// bound would hide it.
    max_skew: Duration,
}

impl Auth {
    /// Mint a proof covering exactly `caps`. Crate-private on purpose: this is
    /// the seal. [`GrantSet::issue`](super::gate::GrantSet::issue) is the only
    /// caller, so a proof can never cover a capability the gate did not admit.
    ///
    /// Sorts and deduplicates, because both are properties of a *set* that the
    /// caller passed as a `Vec`. [`covers`](Auth::covers) therefore returns name
    /// order rather than the order the capabilities were required in — the order
    /// a requirement list has is a property of that list, and a proof does not
    /// carry one.
    pub(crate) fn new(mut caps: Vec<Cap>, blocking: BlockingPool) -> Self {
        caps.sort_unstable();
        caps.dedup();
        Self {
            covers: caps,
            lease: None,
            blocking,
        }
    }

    /// The pool a domain runs this proof's blocking work on: the minting
    /// grant set's, shared by every proof that set issues.
    pub(crate) const fn blocking(&self) -> &BlockingPool {
        &self.blocking
    }

    /// Attach a credential expiry measured on `clock`, with no skew allowance.
    ///
    /// Crate-private because the seal is the point: a caller that could name its
    /// own expiry could mint a proof that outlives the authority behind it, and
    /// [`GrantSet::issue`] is the only path that decides one. No allowance
    /// because this is the same-clock form: [`Auth::check`] reads the granting
    /// clock itself, where disagreement is a defect rather than drift.
    pub(crate) fn with_lease(mut self, clock: Clock, ttl: Duration) -> Self {
        self.lease = Some(Lease {
            expires_at: clock.now().saturating_add(ttl),
            clock,
            max_skew: Duration::ZERO,
        });
        self
    }

    /// Attach a credential expiry measured on `clock`, judged on a foreign
    /// clock with up to `max_skew` of disagreement allowed (issue #278, row 2).
    ///
    /// Crate-private for the same seal reason as [`Auth::with_lease`], and
    /// [`GrantSet::issue_skewed`] is the only path that decides one.
    pub(crate) fn with_skewed_lease(
        mut self,
        clock: Clock,
        ttl: Duration,
        max_skew: SkewBound,
    ) -> Self {
        self.lease = Some(Lease {
            expires_at: clock.now().saturating_add(ttl),
            clock,
            max_skew: max_skew.get(),
        });
        self
    }

    /// The reading at which this proof expires, when its grant named one.
    ///
    /// A reading on the **granting** clock, so it is comparable only against
    /// that clock — which is why it is not a timestamp and why
    /// [`ClockSnapshot`](crate::clock::ClockSnapshot) is the form that crosses
    /// a process boundary.
    #[must_use]
    pub fn expires_at(&self) -> Option<Duration> {
        self.lease.as_ref().map(|lease| lease.expires_at)
    }

    /// How much of this proof's life is left, when its grant named one.
    ///
    /// Saturating at zero rather than wrapping: a caller asking how long it has
    /// must never be handed a large positive number for a proof that has already
    /// lapsed, which is the mistake a raw subtraction makes.
    #[must_use]
    pub fn remaining(&self) -> Option<Duration> {
        let lease = self.lease.as_ref()?;
        Some(lease.expires_at.saturating_sub(lease.clock.now()))
    }

    /// Whether this proof's credential has expired.
    ///
    /// The total form of the check [`Auth::check`] performs first, for a caller
    /// that wants the answer without the error.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.lease
            .as_ref()
            .is_some_and(|lease| lease.clock.now() >= lease.expires_at)
    }

    /// The capabilities this proof covers, in name order.
    #[must_use]
    pub fn covers(&self) -> &[Cap] {
        &self.covers
    }

    /// Whether this proof covers `cap`.
    ///
    /// The single-capability question, for a caller that has one. Binary search
    /// because [`Auth`] is sorted by construction.
    #[must_use]
    pub fn covers_cap(&self, cap: &Cap) -> bool {
        self.covers.binary_search(cap).is_ok()
    }

    /// The requirements in `required` that this proof does not cover, in
    /// declaration order, each named once.
    ///
    /// The total form: what [`check`](Auth::check) reports without the early
    /// return that made it a one-at-a-time loop.
    #[must_use]
    pub fn uncovered(&self, required: &[Cap]) -> Vec<Shortage> {
        uncovered(required, |cap| self.covers_cap(cap), None)
    }

    /// Deny with [`KernelError::CapabilityDenied`] naming **every** required
    /// capability this proof does not cover.
    ///
    /// Coverage is exact set membership, not subsumption: a proof also denies
    /// a call whose caps it covers only partly, and it denies a call requiring a
    /// capability outside the shipped four just as readily, because no name is
    /// special-cased at check time.
    ///
    /// Reports the whole shortfall rather than its first element — see
    /// [`Deficit`] for why that is the difference between an admission loop and
    /// an admission. The `demand` is left unset here because this function is
    /// handed a capability list and no caller; the substrate fills it in where
    /// it knows the domain.
    ///
    /// # Errors
    ///
    /// [`KernelError::CapabilityDenied`] when any required capability is not
    /// covered.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_runtime::cap::Cap;
    /// use lgwks_runtime::gate::GrantSet;
    ///
    /// let auth = GrantSet::empty().grant(Cap::net()).issue(&[Cap::net()])?;
    /// assert!(auth.check(&[Cap::net()]).is_ok());
    /// assert!(auth.check(&[Cap::fs()]).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn check(&self, required: &[Cap]) -> Result<(), KernelError> {
        self.check_expiry()?;
        if let Some(deficit) = Deficit::from_shortages(self.uncovered(required)) {
            let refusal = KernelError::CapabilityDenied { deficit };
            lgwks_std::trace::debug!(error = ?refusal, "check: the proof does not cover the call");
            return Err(refusal);
        }
        // Every requirement was walked and each one is covered.
        Ok(())
    }

    /// The skew allowance this proof's lease carries, when its grant named an
    /// expiry.
    ///
    /// `None` is two facts, and the caller can tell them apart only by asking
    /// further: either the grant named no expiry at all (see
    /// [`Auth::expires_at`]), or it named one with no allowance. Both judge
    /// exactly on the granting clock.
    #[must_use]
    pub fn max_skew(&self) -> Option<Duration> {
        self.lease.as_ref().map(|lease| lease.max_skew)
    }

    /// Check coverage and expiry against a **foreign** clock: the proof was
    /// minted on its granting clock and is judged on `observer`, allowing the
    /// two to disagree by up to the lease's [`SkewBound`] (issue #278, row 2).
    ///
    /// This is the cross-host form of [`Auth::check`]. Same-host callers use
    /// that: it reads the granting clock itself, where any disagreement is a
    /// defect rather than drift and an allowance would hide it. A caller that
    /// judged a foreign proof with `check` assumes the clocks agree, which is
    /// the defect [`crate::skew`] exists to prevent.
    ///
    /// # Errors
    ///
    /// [`KernelError::CapabilityDenied`] when any required capability is not
    /// covered, checked first so a proof that never covered the call is not
    /// reported as merely lapsed; [`KernelError::CredentialExpired`] when the
    /// observer's reading is past the deadline plus the bound, carrying the
    /// observer's reading as `now` so the refusal says which clock judged it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use lgwks_runtime::clock::Clock;
    /// use lgwks_runtime::cap::Cap;
    /// use lgwks_runtime::gate::GrantSet;
    ///
    /// let clock = Clock::virtual_at(Duration::ZERO);
    /// let auth = GrantSet::empty()
    ///     .grant(Cap::net())
    ///     .issue_at(&[Cap::net()], &clock)?;
    /// assert!(auth.check_remote(&[Cap::net()], &clock).is_ok());
    /// assert!(auth.check_remote(&[Cap::fs()], &clock).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn check_remote(&self, required: &[Cap], observer: &Clock) -> Result<(), KernelError> {
        if let Some(deficit) = Deficit::from_shortages(self.uncovered(required)) {
            let refusal = KernelError::CapabilityDenied { deficit };
            lgwks_std::trace::debug!(error = ?refusal, "check_remote: the proof does not cover the call");
            return Err(refusal);
        }
        // A proof whose grant named no expiry has no lease to lapse; one that
        // did is judged on the observer's clock within the lease's bound.
        if let Some(lease) = self.lease.as_ref() {
            let observer_now = observer.now();
            if !lease_holds(lease.expires_at, observer_now, lease.max_skew) {
                let refusal = Err(KernelError::CredentialExpired {
                    capabilities: self.covers.clone(),
                    expired_at: lease.expires_at,
                    now: observer_now,
                });
                lgwks_std::trace::debug!(
                    error = ?refusal.as_ref().err(),
                    "check_remote: returning an error to the caller"
                );
                return refusal;
            }
        }
        Ok(())
    }

    /// Refuse a proof whose credential has expired, naming every capability the
    /// proof covered.
    ///
    /// Checked **before** coverage, and separately from it, because the two
    /// failures have opposite repairs: a deficit is closed by granting, and an
    /// expired credential is closed by *re-granting* — the capability is still
    /// held and still worthless. A caller handed one arm for both would grant
    /// what it already has and be refused again.
    fn check_expiry(&self) -> Result<(), KernelError> {
        // A proof whose grant named no expiry has no lease to lapse.
        if let Some(lease) = self.lease.as_ref() {
            let now = lease.clock.now();
            // Read through the deadline type rather than comparing durations by
            // hand: the expiry is a monotonic deadline on the granting clock,
            // and the type is what says so.
            if MonoDeadline::at(lease.expires_at).is_due_on(now) {
                let refusal = Err(KernelError::CredentialExpired {
                    capabilities: self.covers.clone(),
                    expired_at: lease.expires_at,
                    now,
                });
                lgwks_std::trace::debug!(
                    error = ?refusal.as_ref().err(),
                    "check_expiry: returning an error to the caller"
                );
                return refusal;
            }
        }
        Ok(())
    }
}

/// Whether `status` says the receiver refused the **credential**, as opposed to
/// failing for a reason no authority can repair.
///
/// One named predicate rather than a status number repeated at each adapter: the
/// decision is the same everywhere, and a site that hard-coded its own list
/// would drift from the one the repair is built on.
///
/// `404` is included for the reason [`crate::domain::gh::GhError`] documents it:
/// a resource that is absent and a resource this credential cannot see are the
/// same answer on the wire, and reading the second as a transport failure is how
/// a permission loss gets retried for ever.
#[must_use]
pub const fn is_credential_status(status: u16) -> bool {
    matches!(status, 401 | 403 | 404)
}

#[cfg(test)]
#[path = "sim_cap.rs"]
mod sim_cap;

#[cfg(test)]
mod tests;
