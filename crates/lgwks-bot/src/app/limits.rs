//! Per-tenant edge limits: body bytes, requests in flight and a request rate (#1042).
//!
//! The edge consults the [`Gate`] after a request is authenticated and before its
//! body is read, so a caller with no key spends nothing of a tenant's allowance, and
//! a refused request reads no body and queues nothing. A rate is a token bucket on
//! the app's injected [`Clock`], counted in milli-tokens so each verdict is exact
//! integer state and a replay gives the same answers (RFC 6585 section 4: `429` with
//! `Retry-After`). In-flight requests hold a permit for as long as the edge holds the
//! request, given back when its answer is written or its caller leaves (RFC 9110
//! section 15.6.4: `503` with `Retry-After`).
//!
//! The defaults are today's: a 1 MiB body, no rate and no in-flight cap. With them
//! and no per-tenant hook the gate keeps no state at all.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use lgwks_deps::axum::response::Response as HttpResponse;

use crate::clock::Clock;
use crate::ecs::MAX_TENANTS;
use crate::rt::edge::{MAX_BODY_BYTES, answer_retry};

/// The largest body a tenant may be given: past it one request could hold a
/// worker's whole memory, so [`App::check`](super::App::check) refuses it.
pub(super) const MAX_TENANT_BODY_BYTES: usize = 64 * 1_024 * 1_024;

/// Milli-tokens in one token: a request costs one token.
const MILLI: u64 = 1_000;

/// A tenant's request rate: `per_second` tokens refilled each second, up to `burst`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rate {
    /// Tokens refilled per second.
    per_second: u32,
    /// The most tokens a tenant may bank.
    burst: u32,
}

impl Rate {
    /// The most milli-tokens this rate banks.
    fn capacity(self) -> u64 {
        u64::from(self.burst).saturating_mul(MILLI)
    }

    /// `tokens` refilled over the time from `last` to `now`, up to the capacity.
    fn refilled(self, tokens: u64, last: Duration, now: Duration) -> u64 {
        let earned = millis_between(last, now).saturating_mul(u64::from(self.per_second));
        tokens.saturating_add(earned).min(self.capacity())
    }
}

/// Whole milliseconds from `last` to `now`: none when the clock reads earlier,
/// saturating at the most a `u64` holds.
fn millis_between(last: Duration, now: Duration) -> u64 {
    let elapsed = now.saturating_sub(last);
    elapsed
        .as_secs()
        .saturating_mul(1_000)
        .saturating_add(u64::from(elapsed.subsec_millis()))
}

/// What one tenant may send through the edge.
///
/// # Examples
///
/// ```
/// use lgwks_bot::app::EdgeLimits;
///
/// let limits = EdgeLimits::new().body_bytes(64 * 1_024).in_flight(8).rate(50, 100);
/// assert_ne!(limits, EdgeLimits::default());
/// assert_eq!(EdgeLimits::new(), EdgeLimits::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeLimits {
    /// The largest body read, in bytes.
    body_bytes: usize,
    /// Requests held at once, when capped.
    in_flight: Option<u32>,
    /// The request rate, when capped.
    rate: Option<Rate>,
}

impl EdgeLimits {
    /// Today's edge: a 1 MiB body, no in-flight cap and no rate.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_bot::app::EdgeLimits;
    ///
    /// assert_eq!(EdgeLimits::new(), EdgeLimits::new().body_bytes(1_024 * 1_024));
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            body_bytes: MAX_BODY_BYTES,
            in_flight: None,
            rate: None,
        }
    }

    /// Read at most `bytes` of a body; one past it is answered `413`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_bot::app::EdgeLimits;
    ///
    /// let small = EdgeLimits::new().body_bytes(4_096);
    /// assert_ne!(small, EdgeLimits::new());
    /// ```
    #[must_use]
    pub const fn body_bytes(mut self, bytes: usize) -> Self {
        self.body_bytes = bytes;
        self
    }

    /// Hold at most `requests` of one tenant at once; one more is answered `503`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_bot::app::{App, EdgeLimits};
    /// use lgwks_bot::clock::Clock;
    ///
    /// assert!(App::new("busy").limits(EdgeLimits::new().in_flight(8), Clock::wall()).check().is_ok());
    /// ```
    #[must_use]
    pub const fn in_flight(mut self, requests: u32) -> Self {
        self.in_flight = Some(requests);
        self
    }

    /// Admit `per_second` requests a second, banking up to `burst`; past them a
    /// request is answered `429` with the seconds until the next token.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_bot::app::{App, EdgeLimits};
    /// use lgwks_bot::clock::Clock;
    ///
    /// let burst_of_ten = EdgeLimits::new().rate(5, 10);
    /// assert!(App::new("rated").limits(burst_of_ten, Clock::wall()).check().is_ok());
    /// ```
    #[must_use]
    pub const fn rate(mut self, per_second: u32, burst: u32) -> Self {
        self.rate = Some(Rate { per_second, burst });
        self
    }

    /// Whether these limits admit any request at all, within the body ceiling.
    pub(super) fn usable(&self) -> bool {
        // An uncapped rate admits; a capped one admits only with a refill and a bank.
        let rate_admits = self
            .rate
            .is_none_or(|rate| rate.per_second > 0 && rate.burst > 0);
        rate_admits && self.in_flight != Some(0) && self.body_bytes <= MAX_TENANT_BODY_BYTES
    }

    /// Whether these limits keep per-tenant state: a rate or an in-flight cap.
    fn tracked(&self) -> bool {
        self.rate.is_some() || self.in_flight.is_some()
    }
}

impl Default for EdgeLimits {
    fn default() -> Self {
        Self::new()
    }
}

/// The per-tenant hook: the limits of the tenant it is given.
pub(super) type TenantLimits = Arc<dyn Fn(&str) -> EdgeLimits + Send + Sync>;

impl<S> super::App<S>
where
    S: Clone + Default + Send + 'static,
{
    /// Hold every tenant to `limits` at the edge, rates refilled on `clock`.
    ///
    /// The edge reads them after a request is authenticated and before its body:
    /// past the rate is `429`, past the in-flight cap `503`, each with
    /// `Retry-After`, and past the body ceiling `413`. A refused request queues
    /// nothing. [`App::check`](super::App::check) refuses limits that admit nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_bot::app::{App, EdgeLimits};
    /// use lgwks_bot::clock::Clock;
    ///
    /// let limits = EdgeLimits::new().in_flight(16).rate(100, 200);
    /// assert!(App::new("fair").limits(limits, Clock::wall()).check().is_ok());
    /// let none = EdgeLimits::new().in_flight(0);
    /// assert!(App::new("fair").limits(none, Clock::virtual_at(Duration::ZERO)).check().is_err());
    /// ```
    #[must_use]
    pub fn limits(mut self, limits: EdgeLimits, clock: Clock) -> Self {
        self.limits = limits;
        self.limits_clock = Some(clock);
        self
    }

    /// Name a tenant's own edge limits with `limits`, asked once per tenant on its
    /// first request; limits that admit nothing serve
    /// [`App::limits`](super::App::limits) instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_bot::app::{App, EdgeLimits};
    ///
    /// let app = App::new("tiers").tenant_limits(|tenant: &str| match tenant {
    ///     "enterprise" => EdgeLimits::new().body_bytes(16 * 1_024 * 1_024),
    ///     _ => EdgeLimits::new().rate(10, 20),
    /// });
    /// assert!(app.check().is_ok());
    /// ```
    #[must_use]
    pub fn tenant_limits<F>(mut self, limits: F) -> Self
    where
        F: Fn(&str) -> EdgeLimits + Send + Sync + 'static,
    {
        self.tenant_limits = Some(Arc::new(limits));
        self
    }
}

/// One tenant's bucket and the count it holds in flight.
#[derive(Debug)]
struct Held {
    /// The limits this tenant was given, read once.
    limits: EdgeLimits,
    /// Requests in flight now.
    in_flight: AtomicU32,
    /// Milli-tokens banked, and the instant they were last refilled.
    bucket: Mutex<(u64, Duration)>,
    /// The gate's count of permits that left their tenant with nothing in
    /// flight, shared by every tenant of one gate.
    releases: Arc<AtomicU64>,
}

impl Held {
    /// Spend one token at `now`, or the milliseconds until one is banked.
    fn spend(&self, now: Duration) -> Result<(), u64> {
        let Some(rate) = self.limits.rate else {
            return Ok(());
        };
        let mut bucket = lock(&self.bucket);
        let (ref mut tokens, ref mut last) = *bucket;
        let elapsed = millis_between(*last, now);
        *tokens = rate.refilled(*tokens, *last, now);
        *last = (*last).saturating_add(Duration::from_millis(elapsed));
        if *tokens >= MILLI {
            *tokens = tokens.saturating_sub(MILLI);
            return Ok(());
        }
        lgwks_std::trace::debug!(?tokens, "spend: returns MILLI");
        Err(MILLI
            .saturating_sub(*tokens)
            .div_ceil(u64::from(rate.per_second).max(1)))
    }

    /// The instant from which this tenant is idle — nothing in flight and its
    /// bucket full, so dropping it loses nothing — or `None` while it holds
    /// requests, which only a released permit changes.
    ///
    /// It is idle at `now` exactly when the instant is at or before `now`: a
    /// bucket `m` whole milliseconds short of full is full once `now` reads
    /// `m` milliseconds past its last refill, and a full one is idle whatever
    /// the clock reads.
    fn idle_from(&self) -> Option<Duration> {
        if self.in_flight.load(Ordering::Acquire) > 0 {
            return None;
        }
        let Some(rate) = self.limits.rate else {
            return Some(Duration::ZERO);
        };
        let (tokens, last) = *lock(&self.bucket);
        let short = rate.capacity().saturating_sub(tokens);
        if short == 0 {
            return Some(Duration::ZERO);
        }
        let per_second = u64::from(rate.per_second);
        if per_second == 0 {
            return Some(Duration::MAX);
        }
        Some(last.saturating_add(Duration::from_millis(short.div_ceil(per_second))))
    }
}

/// A request's hold on its tenant's in-flight count, given back on drop.
#[derive(Debug)]
pub(super) struct Permit {
    /// The tenant whose count this holds, when it is capped.
    held: Option<Arc<Held>>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(held) = self.held.take()
            && held.in_flight.fetch_sub(1, Ordering::AcqRel) == 1
        {
            held.releases.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The edge's per-tenant limits and what each tenant holds of them.
pub(super) struct Gate {
    /// Every tenant's limits, unless the hook names its own.
    defaults: EdgeLimits,
    /// The hook naming a tenant's own limits, when the app gave one.
    per_tenant: Option<TenantLimits>,
    /// The clock rates are refilled on.
    clock: Clock,
    /// Each tracked tenant, at most [`MAX_TENANTS`], and what the last sweep
    /// of a full table learned.
    table: Mutex<Table>,
    /// Permits that left their tenant with nothing in flight, ever: a sweep
    /// that found no idle tenant can find one again only after this moves or
    /// a bucket refills.
    releases: Arc<AtomicU64>,
}

/// The tracked tenants, and when a sweep of the full table can next free one.
struct Table {
    /// Each tracked tenant.
    tenants: HashMap<Box<str>, Arc<Held>>,
    /// After a sweep that left the table full: the release count it began at,
    /// and the earliest instant a tenant with nothing in flight reads idle.
    /// Until either moves a sweep finds nothing, so a full table of busy
    /// tenants refuses each newcomer without walking every tenant under the
    /// lock every request waits on.
    fruitless: Option<(u64, Duration)>,
}

impl Gate {
    /// A gate over `defaults`, `per_tenant` and `clock`.
    pub(super) fn new(
        defaults: EdgeLimits,
        per_tenant: Option<TenantLimits>,
        clock: Clock,
    ) -> Self {
        Self {
            defaults,
            per_tenant,
            clock,
            table: Mutex::new(Table {
                tenants: HashMap::new(),
                fruitless: None,
            }),
            releases: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The limits `tenant` runs under: the hook's, when they admit anything, else the defaults.
    fn limits_of(&self, tenant: &str) -> EdgeLimits {
        let Some(ref hook) = self.per_tenant else {
            return self.defaults;
        };
        let named = hook(tenant);
        if named.usable() {
            return named;
        }
        lgwks_std::trace::warn!(
            tenant,
            ?named,
            "app: a tenant's limits admit nothing; serving the defaults"
        );
        self.defaults
    }

    /// Admit one request of `tenant`, or the answer that refuses it, with the
    /// body ceiling it is read under.
    pub(super) fn admit(&self, tenant: &str) -> Result<(Permit, usize), Box<HttpResponse>> {
        let limits = self.limits_of(tenant);
        if !limits.tracked() {
            return Ok((Permit { held: None }, limits.body_bytes));
        }
        let now = self.clock.now();
        let held = self.held(tenant, limits, now)?;
        if let Err(wait_ms) = held.spend(now) {
            lgwks_std::trace::debug!(tenant, wait_ms, "app: a tenant is past its rate");
            return Err(Box::new(answer_retry(
                429,
                b"the tenant is past its rate; retry later".to_vec(),
                wait_ms,
            )));
        }
        let cap = held.limits.in_flight;
        let admitted = held
            .in_flight
            .try_update(Ordering::AcqRel, Ordering::Acquire, |holding| match cap {
                Some(cap) if holding >= cap => None,
                _ => Some(holding.saturating_add(1)),
            });
        if let Err(holding) = admitted {
            lgwks_std::trace::debug!(tenant, holding, "app: a tenant is at its in-flight cap");
            return Err(Box::new(answer_retry(
                503,
                b"the tenant has too many requests in flight".to_vec(),
                MILLI,
            )));
        }
        let body = held.limits.body_bytes;
        Ok((Permit { held: Some(held) }, body))
    }

    /// The tracked state of `tenant`, made on its first request.
    fn held(
        &self,
        tenant: &str,
        limits: EdgeLimits,
        now: Duration,
    ) -> Result<Arc<Held>, Box<HttpResponse>> {
        let mut guard = lock(&self.table);
        let table = &mut *guard;
        if let Some(held) = table.tenants.get(tenant) {
            return Ok(Arc::clone(held));
        }
        if table.tenants.len() >= MAX_TENANTS {
            // Read before the walk: a permit released during it moves the
            // count, so the next newcomer walks again rather than trusting a
            // sweep that may have read that tenant busy.
            let released = self.releases.load(Ordering::SeqCst);
            let unchanged = table
                .fruitless
                .is_some_and(|(seen, idle_at)| seen == released && now < idle_at);
            if !unchanged {
                let mut idle_at = Duration::MAX;
                table.tenants.retain(|_, held| match held.idle_from() {
                    Some(from) if from <= now => false,
                    Some(from) => {
                        idle_at = idle_at.min(from);
                        true
                    }
                    None => true,
                });
                table.fruitless = Some((released, idle_at));
            }
        }
        if table.tenants.len() >= MAX_TENANTS {
            lgwks_std::trace::warn!(
                tenant,
                "app: the edge's tenant table is full of busy tenants"
            );
            return Err(Box::new(answer_retry(
                503,
                b"the edge is tracking too many tenants".to_vec(),
                MILLI,
            )));
        }
        let start = match limits.rate {
            Some(rate) => rate.capacity(),
            None => 0,
        };
        let held = Arc::new(Held {
            limits,
            in_flight: AtomicU32::new(0),
            bucket: Mutex::new((start, now)),
            releases: Arc::clone(&self.releases),
        });
        table.fruitless = None;
        table.tenants.insert(tenant.into(), Arc::clone(&held));
        Ok(held)
    }
}

#[cfg(test)]
mod sim_gate;

/// `mutex` locked, through a poison: every value under these locks is whole
/// after each statement, so a panicked holder left nothing half-written.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
