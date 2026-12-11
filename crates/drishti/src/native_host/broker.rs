//! Canvas signal broker: registry, stamping, fan-out, rate limits, tap.
//!
//! Absorbed from `surfaces/native-host/Sources/CanvasBroker` (kernel#850 row
//! 15). The Swift actor becomes a synchronous mutex-guarded broker: every
//! method takes `&self`, locks once for state, and never holds the lock
//! while invoking caller closures (listeners, audit sink, identity and clock
//! functions live outside the lock entirely), so re-entrant calls cannot
//! deadlock. Subscription and tap maps iterate in id order, so delivery
//! order is deterministic for a fixed registration sequence.
//!
//! Beyond the Swift source, all tested: delivery requires both session AND
//! tenant equality (tenant-scoped subscriptions); command-bar registration
//! and cross-tenant reads require a grant from the injected grant store;
//! every inspector reads through one scope filter bound to the caller's own
//! registration; every registry has a numeric bound; revocation needs the
//! owning handle; and every decision reaches the injected audit sink as a
//! typed [`AuditEvent`] (the required audit log). No caller closure (clock,
//! identity, grant store, audit sink, listener) runs under the state lock.
//!
//! Split for the size law: identity types live in `handles`, the audit
//! vocabulary in `audit`, the registry bounds in `limits`, the inspectors in
//! `inspect`, the emit and delivery paths in `emit`, the injected callbacks
//! and the signed grant in `grant`, registration and revocation in
//! `registry`; this root owns the registry state, the audit plumbing, and the
//! rate-limit machinery.
//!
//! The audit fails closed (ADR 0114): a decision whose record the sink
//! refuses answers [`BrokerError::Unaudited`], an admission is undone before
//! that answer, a route is recorded before any listener hears it, and a
//! subscription or tap stays invisible until its record lands. A revocation
//! stands either way; its lost record is logged at error level.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use lgwks_macros::Error;

use lgwks_std::id::Uuid;

use super::capability::CapabilityError;
use super::ensure;
use super::protocol::{SignalPattern, WidgetDescriptor, valid_signal_kind};
use crate::canvas_protocol::{Capability, SessionInvariant};

/// Audit vocabulary and the scope filter (split for the size law).
mod audit;
/// Emit and delivery paths (split for the size law).
mod emit;
/// Injected callbacks and the signed ML grant (split for the size law).
mod grant;
/// Opaque handles and event records (split for the size law).
mod handles;
/// Scoped inspectors and owner-checked tap revocation.
mod inspect;
/// Registry bounds.
mod limits;
/// Registration and revocation of widgets, ML peers and the command bar.
mod registry;

pub use audit::{
    AuditAction, AuditEvent, Caller, Decision, Emitter, Inspector, Permission, Reach, Scope,
    Subject,
};
pub use grant::{
    AuditFault, AuditFn, ClockFn, GrantFn, GrantVerificationResult, IdFn, SignalListener,
    SignedMlGrant, TapListener, VerifyGrantFn,
};
pub use handles::{
    IntentHandle, MlHandle, RegisteredHandle, Subscription, SubscriptionId, TapEvent, TapId,
};
pub use limits::Limit;

/// Broker failures.
/// # Examples
/// ```
/// use drishti::native_host::broker::BrokerError;
/// assert_eq!(BrokerError::InvalidHandle.to_string(), "invalid handle");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum BrokerError {
    /// Registration holds an ML-only or privileged capability.
    #[error("capability elevation: {0}")]
    CapabilityElevation(Capability),
    /// A widget with this source id is already registered.
    #[error("duplicate source id: {0}")]
    DuplicateSourceId(String),
    /// Unknown, forged, or retired handle.
    #[error("invalid handle")]
    InvalidHandle,
    /// Malformed signal kind.
    #[error("malformed kind")]
    MalformedKind,
    /// Token bucket exhausted.
    #[error("rate limited")]
    RateLimited,
    /// ML operation without a peer registration.
    #[error("ML grant required")]
    MlGrantRequired,
    /// ML grant failed verification.
    #[error("ML grant invalid: {0:?}")]
    MlGrantInvalid(GrantVerificationResult),
    /// A command bar is already registered.
    #[error("command bar already registered")]
    CommandBarAlreadyRegistered,
    /// The command-bar session is missing tenant or user.
    #[error("invalid session")]
    InvalidSession,
    /// The grant store did not grant a required capability.
    #[error(transparent)]
    CapabilityDenied(#[from] CapabilityError),
    /// A read across tenants without the cross-tenant grant.
    #[error("cross-tenant inspection not granted")]
    CrossTenantDenied,
    /// A registry is full.
    #[error("limit exceeded: {0}")]
    LimitExceeded(Limit),
    /// The audit sink did not record the decision, so it was refused and
    /// anything it would have granted was undone.
    #[error("unaudited: {0}")]
    Unaudited(AuditFault),
}

/// Token-bucket rate limiter: 100 tokens/second refill with a 200 burst on
/// the widget path, 5/second with a 5 burst on the intent path. A backwards
/// clock moves the refill marker without granting tokens.
struct TokenBucket {
    /// Tokens added per second.
    refill_per_second: f64,
    /// Maximum tokens.
    capacity: f64,
    /// Current tokens.
    tokens: f64,
    /// Millisecond time of the last refill.
    last_ms: u64,
}

impl TokenBucket {
    /// Full bucket at `now_ms`.
    fn new(now_ms: u64, refill_per_second: f64, capacity: f64) -> Self {
        Self {
            refill_per_second,
            capacity,
            tokens: capacity,
            last_ms: now_ms,
        }
    }

    /// Refill from the elapsed time, then consume one token when available.
    fn consume(&mut self, now_ms: u64) -> bool {
        if now_ms < self.last_ms {
            self.last_ms = now_ms;
        } else {
            let elapsed_ms = now_ms.wrapping_sub(self.last_ms);
            self.tokens = self
                .capacity
                .min(self.tokens + seconds_from_millis(elapsed_ms) * self.refill_per_second);
            self.last_ms = now_ms;
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Millisecond differences to fractional seconds, exact below 2^53 ms
/// (285,000 years of uptime), without an `as` cast: the low and high halves
/// come out of the little-endian bytes, so the narrowing is infallible.
fn seconds_from_millis(millis: u64) -> f64 {
    let bytes = millis.to_le_bytes();
    let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let high = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    f64::from(high).mul_add(4_294_967_296.0, f64::from(low)) / 1_000.0
}

/// Widget registration record.
#[derive(Clone)]
struct WidgetRegistration {
    /// Registered descriptor.
    descriptor: WidgetDescriptor,
    /// Session the widget registered in.
    session: SessionInvariant,
}

/// ML peer registration record.
#[derive(Clone)]
struct MlRegistration {
    /// Verified grant.
    grant: SignedMlGrant,
}

/// Command-bar registration record.
#[derive(Clone)]
struct CommandBarRegistration {
    /// Issued handle.
    handle: IntentHandle,
    /// Session the bar registered in.
    session: SessionInvariant,
}

/// Stored subscription record.
struct StoredSubscription {
    /// Owning widget handle.
    handle: RegisteredHandle,
    /// Match pattern.
    pattern: SignalPattern,
    /// Whether `pattern` passed `validate_pattern` at admission; an invalid
    /// one is held but never matches, and the pattern never changes after.
    valid: bool,
    /// Delivery closure.
    listener: SignalListener,
    /// False until the admission's record lands: no delivery, no listing.
    live: bool,
}

/// Stored tap record.
struct StoredTap {
    /// Nonce of the widget that owns the tap; its unregistration cancels it.
    owner: Uuid,
    /// Tenant of the owner (the per-tenant bound counts it).
    tenant: String,
    /// Scope-filtered listener.
    listener: TapListener,
    /// False until the admission's record lands: the tap hears nothing.
    live: bool,
}

/// Tenant and widget id: the key of everything a widget id names, so two
/// tenants may reuse an id without sharing a reservation or a bucket.
type WidgetKey = (String, String);

/// The key of `registration`.
fn widget_key(registration: &WidgetRegistration) -> WidgetKey {
    (
        registration.session.tenant_id().to_owned(),
        registration.descriptor.widget_id().to_owned(),
    )
}

/// The handle the broker itself would mint for `registration`: subscription
/// and delivery scope come from this, never from the fields a caller's handle
/// claims.
fn canonical_handle(nonce: Uuid, registration: &WidgetRegistration) -> RegisteredHandle {
    RegisteredHandle::new(
        nonce,
        registration.session.session_id().to_owned(),
        registration.descriptor.widget_id().to_owned(),
        registration.session.tenant_id().to_owned(),
        registration.session.user_sub().to_owned(),
    )
}

/// Broker state behind the handle lock: data only, no caller closures.
struct BrokerState {
    /// Nonce to widget registration.
    widgets: BTreeMap<Uuid, WidgetRegistration>,
    /// Tenant and widget id to nonce (duplicate detection).
    source_ids: BTreeMap<WidgetKey, Uuid>,
    /// Nonce to ML registration.
    ml_peers: BTreeMap<Uuid, MlRegistration>,
    /// Singleton command-bar registration.
    command_bar: Option<CommandBarRegistration>,
    /// Subscription id to record, in id order.
    subscriptions: BTreeMap<Uuid, StoredSubscription>,
    /// Tap id to record, in id order.
    taps: BTreeMap<Uuid, StoredTap>,
    /// Widget rate buckets by tenant and widget id.
    rate_limiters: BTreeMap<WidgetKey, TokenBucket>,
    /// Throttled counts since the last success, by tenant and widget id.
    rate_limited_counts: BTreeMap<WidgetKey, u64>,
    /// ML peer sessions by handle nonce.
    ml_sessions: BTreeMap<Uuid, SessionInvariant>,
    /// Command-bar rate buckets by handle nonce.
    intent_limiters: BTreeMap<Uuid, TokenBucket>,
    /// Throttled intent counts by handle nonce.
    intent_limited_counts: BTreeMap<Uuid, u64>,
}

/// Canvas signal bus: envelope stamping, capability enforcement,
/// pattern-match fan-out, and telemetry tap. Synchronous and headless.
/// # Examples
/// ```
/// use drishti::cli::drive::{captured, frozen_broker};
/// let (_broker, events, _open) = frozen_broker();
/// assert!(captured(&events).is_empty());
/// ```
pub struct Broker {
    /// Injected millisecond clock.
    now: ClockFn,
    /// Injected envelope identity.
    new_id: IdFn,
    /// Injected ML grant verifier.
    verify_grant: VerifyGrantFn,
    /// Injected grant store.
    grants: GrantFn,
    /// Injected audit sink.
    audit: AuditFn,
    /// Next audit ordinal.
    audit_seq: AtomicU64,
    /// Guarded data state.
    state: Mutex<BrokerState>,
}

impl std::fmt::Debug for Broker {
    /// The injected closures and guarded state do not print.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Broker").finish_non_exhaustive()
    }
}

impl Broker {
    /// Build a broker over injected time, identity, ML grant verification,
    /// the permission grant store, and the audit sink (required: there is no
    /// constructor without one). Time and identity are frozen by tests and
    /// live in production.
    /// # Examples
    /// ```
    /// use std::sync::Arc;
    /// use drishti::native_host::broker::{AuditEvent, AuditFn, Broker, ClockFn, GrantFn, GrantVerificationResult, IdFn, VerifyGrantFn};
    /// let clock: ClockFn = Arc::new(|| 1_000);
    /// let new_id: IdFn = Arc::new(|| lgwks_std::id::Uuid::from([7_u8; 16]));
    /// let verify: VerifyGrantFn = Arc::new(|_| GrantVerificationResult::Valid);
    /// let grants: GrantFn = Arc::new(|_, _| false);
    /// let audit: AuditFn = Arc::new(|_: &AuditEvent| Ok(()));
    /// let broker = Broker::new(clock, new_id, verify, grants, audit);
    /// // The grant store denies everything, so the command bar cannot register.
    /// let session = drishti::cli::drive::session(&mut String::new(), "t")?;
    /// assert!(broker.register_command_bar(session).is_err());
    /// # Ok::<(), drishti::cli::Failure>(())
    /// ```
    #[must_use]
    pub fn new(
        now: ClockFn,
        new_id: IdFn,
        verify_grant: VerifyGrantFn,
        grants: GrantFn,
        audit: AuditFn,
    ) -> Self {
        Self {
            now,
            new_id,
            verify_grant,
            grants,
            audit,
            audit_seq: AtomicU64::new(0),
            state: Mutex::new(BrokerState {
                widgets: BTreeMap::new(),
                source_ids: BTreeMap::new(),
                ml_peers: BTreeMap::new(),
                command_bar: None,
                subscriptions: BTreeMap::new(),
                taps: BTreeMap::new(),
                rate_limiters: BTreeMap::new(),
                rate_limited_counts: BTreeMap::new(),
                ml_sessions: BTreeMap::new(),
                intent_limiters: BTreeMap::new(),
                intent_limited_counts: BTreeMap::new(),
            }),
        }
    }

    /// Lock broker state, recovering from poisoning by keeping the state.
    fn lock(&self) -> MutexGuard<'_, BrokerState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Publish one decision to the audit sink. The clock is read first, then
    /// the ordinal is taken, then the sink runs, all outside the state lock:
    /// a re-entrant closure finishes its own event before this one takes its
    /// ordinal, so one thread's events reach the sink in ordinal order.
    ///
    /// # Errors
    ///
    /// [`BrokerError::Unaudited`] when the sink did not keep the record.
    fn publish(
        &self,
        caller: Caller,
        action: AuditAction,
        reach: Reach,
        decision: Decision,
    ) -> Result<(), BrokerError> {
        let at_ms = (self.now)();
        let seq = self.audit_seq.fetch_add(1, Ordering::SeqCst);
        let event = AuditEvent::new(seq, at_ms, caller, action, reach, decision);
        (self.audit)(&event).map_err(BrokerError::Unaudited)
    }

    /// Audit the outcome of a decision that granted nothing (a read or a
    /// denial) and hand it back; with no record, the answer is the refusal.
    fn decide<T>(
        &self,
        caller: Caller,
        action: AuditAction,
        reach: Reach,
        outcome: Result<T, BrokerError>,
    ) -> Result<T, BrokerError> {
        self.publish(caller, action, reach, Decision::of(&outcome))?;
        outcome
    }

    /// Audit the outcome of an admission and hand it back. When the sink
    /// refuses the record, `undo` takes back what the admission granted before
    /// the refusal returns, so no grant outlives its missing record.
    fn admit<T>(
        &self,
        caller: Caller,
        action: AuditAction,
        reach: Reach,
        outcome: Result<T, BrokerError>,
        undo: impl FnOnce(&T),
    ) -> Result<T, BrokerError> {
        let decision = Decision::of(&outcome);
        if let Err(refusal) = self.publish(caller, action, reach, decision) {
            if let Ok(ref granted) = outcome {
                undo(granted);
            }
            lgwks_std::trace::debug!(%refusal, "an admission without its record is undone");
            return Err(refusal);
        }
        outcome
    }

    /// Record a revocation and hand back its answer. Dropping a privilege never
    /// waits on the sink and is never reported as refused, so a revocation that
    /// took effect stands when the sink refuses its record, logged at error
    /// level. A refused revocation changed nothing: it is a denial like any
    /// other, and a denial the sink will not record answers the sink's refusal.
    fn revoke(
        &self,
        caller: Caller,
        action: AuditAction,
        outcome: Result<(), BrokerError>,
    ) -> Result<(), BrokerError> {
        let decision = Decision::of(&outcome);
        let Err(lost) = self.publish(caller, action, Reach::Own, decision) else {
            return outcome;
        };
        match outcome {
            Ok(()) => {
                lgwks_std::trace::error!(%lost, "a revocation stands without its audit record");
                Ok(())
            }
            Err(denied) => {
                lgwks_std::trace::debug!(%lost, %denied, "an unrecorded refused revocation");
                Err(lost)
            }
        }
    }

    /// [`Broker::revoke`] for an unregister, whose caller has no answer to
    /// hear: a refused unregister whose record is lost is logged at error level.
    fn record_revocation(
        &self,
        caller: Caller,
        action: AuditAction,
        outcome: Result<(), BrokerError>,
    ) {
        if let Err(unaudited) = self.revoke(caller, action, outcome) {
            lgwks_std::trace::error!(%unaudited, "a refused unregister has no audit record");
        }
    }

    /// Ask the grant store (outside the lock) for `permission`.
    fn require(
        &self,
        session: &SessionInvariant,
        permission: Permission,
    ) -> Result<(), BrokerError> {
        ensure((self.grants)(session, &permission), || permission.refusal())
    }
}

/// Reject malformed signal kinds before the broker stamps an envelope.
fn require_valid_kind(kind: &str) -> Result<(), BrokerError> {
    ensure(valid_signal_kind(kind), || BrokerError::MalformedKind)
}

#[cfg(test)]
mod tests {
    use super::{TokenBucket, valid_signal_kind};

    /// The widget bucket holds a 200 burst, then refills at 100/second.
    #[test]
    fn widget_bucket_bursts_then_refills() -> Result<(), String> {
        let mut bucket = TokenBucket::new(0, 100.0, 200.0);
        for _ in 0..200 {
            if !bucket.consume(0) {
                return Err(String::from("burst must allow 200"));
            }
        }
        if bucket.consume(0) {
            return Err(String::from("201st frozen emit must limit"));
        }
        if !bucket.consume(1_000) {
            return Err(String::from("one second must refill 100"));
        }
        Ok(())
    }

    /// A backwards clock moves the marker without granting tokens.
    #[test]
    fn bucket_ignores_backwards_time() -> Result<(), String> {
        let mut bucket = TokenBucket::new(10_000, 100.0, 200.0);
        for _ in 0..200 {
            bucket.consume(10_000);
        }
        if bucket.consume(0) {
            return Err(String::from("backwards clock must not refill"));
        }
        Ok(())
    }

    /// Kind validation rejects empties, dots, overlong, and controls.
    #[test]
    fn kinds_validate() -> Result<(), String> {
        for bad in ["", ".", ".leading", "trailing.", "a..b", "has\ncontrol"] {
            if valid_signal_kind(bad) {
                return Err(format!("kind must be invalid: {bad:?}"));
            }
        }
        let long = "k".repeat(129);
        if valid_signal_kind(&long) {
            return Err(String::from("129 chars must be invalid"));
        }
        for good in ["a", "intent.find", "forms.submitted.v2"] {
            if !valid_signal_kind(good) {
                return Err(format!("kind must be valid: {good:?}"));
            }
        }
        Ok(())
    }
}
