//! The shared result cache in front of the provider.
//!
//! The key is BLAKE3 over a version tag, the namespace (an app or locale, never
//! a person), the result count and the normalized query, so a repeat query by
//! anyone is free. A miss takes a per-key lock first, so concurrent misses make
//! one provider call (the lease of Facebook's "Scaling Memcache", NSDI 2013).
//! Each provider call spends one unit of a daily budget held in SQLite, which
//! every process sharing the file draws from. An outage or a spent budget
//! serves the last copy marked [`Source::Stale`] rather than failing.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use lgwks_deps::storefront::rusqlite::{self, OptionalExtension, params};
use lgwks_std::json::Value;

use crate::error::{Kind, refuse};
use crate::provider::clean;
use crate::{Provider, SearchError, WebHit};

pub(crate) use policy::SystemClock;
pub use policy::{Clock, Outcome, Policy, Source, Stats};

/// What the cache is told and what it reports: the policy, the clock, the outcome.
mod policy;

/// Schema version 1.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE results(
        key BLOB PRIMARY KEY, namespace TEXT NOT NULL, query TEXT NOT NULL, hits TEXT NOT NULL,
        fetched_at INTEGER NOT NULL, ttl INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE INDEX results_age ON results(namespace, fetched_at);
    CREATE TABLE answers(
        key BLOB PRIMARY KEY, namespace TEXT NOT NULL, text TEXT NOT NULL, cites TEXT NOT NULL,
        made_at INTEGER NOT NULL, ttl INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE INDEX answers_age ON answers(namespace, made_at);
    CREATE TABLE spend(
        namespace TEXT NOT NULL, day INTEGER NOT NULL, calls INTEGER NOT NULL,
        PRIMARY KEY(namespace, day)
    ) WITHOUT ROWID;
"];

/// Seconds in a day, the budget's period (UTC days).
const DAY_SECS: u64 = 86_400;

/// Seconds a failed miss is remembered on its key: callers inside it take the
/// same fallback without paying again (negative caching, RFC 2308).
const RETRY_SECS: u64 = 30;

/// Keys with a flight lock or a remembered failure; past it, idle ones go.
pub(crate) const MAX_FLIGHTS: usize = 65_536;

/// A miss that failed, remembered on its key's flight.
#[derive(Debug)]
pub(crate) struct Failed {
    /// When it failed, in clock seconds.
    at: u64,
    /// What it failed with.
    error: SearchError,
}

/// One key's flight: its lock, and its last failure inside the retry window.
pub(crate) type Flight = Arc<Mutex<Option<Failed>>>;

/// The slot of `flight`. A provider or model that panicked mid-miss poisons
/// it, but the slot holds only a remembered failure, so the next caller takes
/// it over instead of failing the key for the life of the process.
pub(crate) fn slot(flight: &Flight) -> MutexGuard<'_, Option<Failed>> {
    match flight.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            flight.clear_poison();
            poisoned.into_inner()
        }
    }
}

/// One row read back from the cache.
#[derive(Debug)]
pub(crate) struct Cached {
    /// The stored payload: hits JSON, or answer text.
    pub(crate) body: String,
    /// The answer's citations JSON; empty for results.
    pub(crate) extra: String,
    /// Seconds since it was stored.
    pub(crate) age: u64,
    /// Its freshness window.
    pub(crate) ttl: u64,
}

/// Web search through one provider behind the shared cache.
///
/// # Examples
///
/// ```no_run
/// use std::sync::Arc;
/// use lgwks_search::{HttpProvider, Policy, ProviderSpec, Search};
/// # fn run() -> Result<(), lgwks_search::SearchError> {
/// let provider = HttpProvider::new(ProviderSpec::searxng("http://127.0.0.1:8888")?)?;
/// let search = Search::open("search.db".as_ref(), Arc::new(provider), Policy::default())?;
/// let outcome = search.web("rust sqlite fts5")?;
/// # drop(outcome); Ok(()) }
/// ```
pub struct Search<P> {
    /// The backend called on a miss.
    provider: P,
    /// Now, injected.
    clock: Arc<dyn Clock>,
    /// Freshness and spend rules.
    policy: Policy,
    /// The one connection to the cache file.
    store: Mutex<rusqlite::Connection>,
    /// Per-key locks held during a miss, so one caller pays and the rest
    /// wait; a failure stays on its key for [`RETRY_SECS`].
    flights: Mutex<HashMap<[u8; 32], Flight>>,
    /// Requests answered from the cache since open.
    served: AtomicU64,
    /// Budget units spent since open.
    paid: AtomicU64,
}

impl<P: Provider> std::fmt::Debug for Search<P> {
    /// The provider and namespace, never the cache contents.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Search")
            .field("provider", &self.provider.id())
            .field("namespace", &self.policy.namespace)
            .finish_non_exhaustive()
    }
}

impl<P: Provider> Search<P> {
    /// Open the cache at `path` in front of `provider`, on the system clock.
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] for a namespace outside `[A-Za-z0-9_.-]{1,64}`;
    /// [`SearchError::Store`] when SQLite refuses the file or its migration.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_search::{HttpProvider, Policy, Search, SearchError};
    /// # fn run(provider: HttpProvider) -> Result<(), SearchError> {
    /// let search = Search::open("search.db".as_ref(), provider, Policy::default())?;
    /// # drop(search); Ok(()) }
    /// ```
    pub fn open(path: &Path, provider: P, policy: Policy) -> Result<Self, SearchError> {
        Self::open_with_clock(path, provider, policy, Arc::new(SystemClock))
    }

    /// [`Search::open`] on an injected clock.
    ///
    /// # Errors
    ///
    /// [`SearchError::Config`] for a namespace outside `[A-Za-z0-9_.-]{1,64}`;
    /// [`SearchError::Store`] when SQLite refuses the file or its migration.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::sync::Arc;
    /// use lgwks_search::{Clock, HttpProvider, Policy, Search, SearchError};
    /// # fn run<C: Clock + 'static>(provider: HttpProvider, clock: Arc<C>) -> Result<(), SearchError> {
    /// let search = Search::open_with_clock("search.db".as_ref(), provider, Policy::default(), clock)?;
    /// # drop(search); Ok(()) }
    /// ```
    pub fn open_with_clock<C: Clock + 'static>(
        path: &Path,
        provider: P,
        policy: Policy,
        clock: Arc<C>,
    ) -> Result<Self, SearchError> {
        crate::spec::name(&policy.namespace)?;
        let clock: Arc<dyn Clock> = clock;
        let connection = lgwks_deps::sqlite::open(path).map_err(Kind::Store.wrap())?;
        lgwks_deps::sqlite::migrate(&connection, 1, MIGRATIONS).map_err(Kind::Store.wrap())?;
        Ok(Self {
            provider,
            clock,
            policy,
            store: Mutex::new(connection),
            flights: Mutex::new(HashMap::new()),
            served: AtomicU64::new(0),
            paid: AtomicU64::new(0),
        })
    }

    /// Results for `query`: from the cache when fresh, else from the provider.
    ///
    /// # Errors
    ///
    /// [`SearchError::Input`] for a blank or oversized query;
    /// [`SearchError::Budget`] or the provider's error when there is no
    /// cached copy to stand in; [`SearchError::Store`] when SQLite refuses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_search::{HttpProvider, Search};
    /// # fn run(search: &Search<HttpProvider>) -> Result<(), lgwks_search::SearchError> {
    /// use lgwks_search::Source;
    /// let outcome = search.web("rust sqlite fts5")?;
    /// if outcome.source() == Source::Cache {
    ///     println!("served from the cache: no provider call");
    /// }
    /// for hit in outcome.hits() {
    ///     println!("{} {}", hit.title(), hit.url());
    /// }
    /// # Ok(()) }
    /// ```
    pub fn web(&self, query: &str) -> Result<Outcome, SearchError> {
        let normalized = self.normalize(query)?;
        let key = self.key("results", &[&normalized]);
        if let Some(fresh) = self.fresh_results(&key)? {
            return Ok(fresh);
        }
        let flight = self.flight(&key)?;
        let outcome = {
            let mut failed = slot(&flight);
            self.miss(&key, &normalized, &mut failed)
        };
        self.land(&key, &flight)?;
        outcome
    }

    /// Cache counters: this namespace's entries in the file, requests since open.
    ///
    /// # Errors
    ///
    /// [`SearchError::Store`] when SQLite refuses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_search::{HttpProvider, Search};
    /// # fn run(search: &Search<HttpProvider>) -> Result<(), lgwks_search::SearchError> {
    /// let stats = search.stats()?;
    /// println!(
    ///     "{} entries, {} served, {} provider calls, {:?} per mille from the cache",
    ///     stats.entries(),
    ///     stats.served(),
    ///     stats.provider_calls(),
    ///     stats.hit_permille()
    /// );
    /// # Ok(()) }
    /// ```
    pub fn stats(&self) -> Result<Stats, SearchError> {
        let entries: i64 = self
            .store()?
            .query_row(
                "SELECT COUNT(*) FROM results WHERE namespace = ?1",
                params![self.policy.namespace],
                |row| row.get(0),
            )
            .map_err(Kind::Store.wrap())?;
        Ok(Stats {
            entries: u64::try_from(entries).map_err(Kind::Store.wrap())?,
            served: self.served.load(Ordering::Relaxed),
            provider_calls: self.paid.load(Ordering::Relaxed),
        })
    }

    /// The query as the cache keys it: control and bidi characters removed,
    /// lowercase, single-spaced.
    pub(crate) fn normalize(&self, query: &str) -> Result<String, SearchError> {
        if query.chars().count() > self.policy.max_query_chars {
            return refuse(Kind::Input.of(format_args!(
                "query is over {} characters",
                self.policy.max_query_chars
            )));
        }
        let normalized = clean(query, self.policy.max_query_chars).to_lowercase();
        if normalized.is_empty() {
            return refuse(Kind::Input.of("query is blank"));
        }
        Ok(normalized)
    }

    /// The cache key of `parts` under `table`, this namespace and count.
    pub(crate) fn key(&self, table: &str, parts: &[&str]) -> [u8; 32] {
        let mut material = format!(
            "lgwks_search/{table}/v1\0{}\0{}",
            self.policy.namespace, self.policy.count
        );
        for part in parts {
            material.push('\0');
            material.push_str(part);
        }
        *lgwks_std::hash::blake3(material.as_bytes()).as_bytes()
    }

    /// Seconds a result or answer for `normalized` stays fresh.
    pub(crate) fn ttl(&self, normalized: &str) -> u64 {
        self.policy.ttl(normalized)
    }

    /// Paid calls allowed per UTC day.
    pub(crate) const fn daily_budget(&self) -> u32 {
        self.policy.daily_budget
    }

    /// Seconds an expired copy may still stand in.
    pub(crate) const fn stale_secs(&self) -> u64 {
        self.policy.stale_secs
    }

    /// A fresh cached outcome for `key`, counted as served.
    fn fresh_results(&self, key: &[u8; 32]) -> Result<Option<Outcome>, SearchError> {
        match self.read("results", key)? {
            Some(row) if row.age < row.ttl => {
                self.count_served();
                Ok(Some(Outcome {
                    hits: decode_hits(&row.body)?,
                    source: Source::Cache,
                }))
            }
            Some(_) | None => Ok(None),
        }
    }

    /// The miss path, run under the key's flight lock. A failure inside the
    /// retry window is served again, unpaid; a new one is recorded in `failed`.
    fn miss(
        &self,
        key: &[u8; 32],
        normalized: &str,
        failed: &mut Option<Failed>,
    ) -> Result<Outcome, SearchError> {
        if let Some(fresh) = self.fresh_results(key)? {
            return Ok(fresh);
        }
        let stale = self
            .read("results", key)?
            .filter(|row| row.age < self.policy.stale_secs);
        let serve = |error: SearchError| -> Result<Outcome, SearchError> {
            match stale {
                Some(ref row) => {
                    lgwks_std::trace::warn!(%error, "serving a stale copy");
                    self.count_served();
                    Ok(Outcome {
                        hits: decode_hits(&row.body)?,
                        source: Source::Stale,
                    })
                }
                None => Err(error),
            }
        };
        if let Some(error) = self.recent_failure(failed) {
            return serve(error);
        }
        let mut fallback = |error: SearchError| {
            self.remember(failed, &error);
            serve(error)
        };
        if !self.spend()? {
            return fallback(SearchError::Budget {
                limit: self.policy.daily_budget,
            });
        }
        match self.provider.search(normalized, self.policy.count) {
            Ok(hits) => {
                self.store_results(key, normalized, &hits)?;
                Ok(Outcome {
                    hits,
                    source: Source::Provider,
                })
            }
            Err(error) => fallback(error),
        }
    }

    /// The error of a failure on this flight still inside the retry window;
    /// an older one is forgotten so the next caller tries again.
    pub(crate) fn recent_failure(&self, failed: &mut Option<Failed>) -> Option<SearchError> {
        let now = self.clock.now_secs();
        match failed.take() {
            Some(last) if now.saturating_sub(last.at) < RETRY_SECS => {
                let error = last.error.clone();
                *failed = Some(last);
                Some(error)
            }
            Some(_) | None => None,
        }
    }

    /// Record `error` on this flight, so callers in the retry window reuse it.
    pub(crate) fn remember(&self, failed: &mut Option<Failed>, error: &SearchError) {
        *failed = Some(Failed {
            at: self.clock.now_secs(),
            error: error.clone(),
        });
    }

    /// Take one unit of today's budget; false when it is spent.
    pub(crate) fn spend(&self) -> Result<bool, SearchError> {
        if self.policy.daily_budget == 0 {
            return Ok(false);
        }
        let day = match self.clock.now_secs().checked_div(DAY_SECS) {
            Some(day) => i64::try_from(day).map_err(Kind::Store.wrap())?,
            None => return refuse(Kind::Store.of("the budget period is zero")),
        };
        let changed = self
            .store()?
            .execute(
                "INSERT INTO spend(namespace, day, calls) VALUES (?1, ?2, 1)
                 ON CONFLICT(namespace, day) DO UPDATE SET calls = calls + 1 WHERE calls < ?3",
                params![self.policy.namespace, day, self.policy.daily_budget],
            )
            .map_err(Kind::Store.wrap())?;
        let spent = changed == 1;
        if spent {
            self.paid.fetch_add(1, Ordering::Relaxed);
        }
        Ok(spent)
    }

    /// Store fresh results and evict the oldest entries past the limit.
    fn store_results(
        &self,
        key: &[u8; 32],
        normalized: &str,
        hits: &[WebHit],
    ) -> Result<(), SearchError> {
        let now = self.now()?;
        let ttl = i64::try_from(self.ttl(normalized)).map_err(Kind::Store.wrap())?;
        let body = encode_hits(hits)?;
        let store = self.store()?;
        store
            .execute(
                "INSERT INTO results(key, namespace, query, hits, fetched_at, ttl) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(key) DO UPDATE SET hits = excluded.hits,
                 fetched_at = excluded.fetched_at, ttl = excluded.ttl",
                params![key.as_slice(), self.policy.namespace, normalized, body, now, ttl],
            )
            .map_err(Kind::Store.wrap())?;
        self.evict(&store, "results", "fetched_at", key)
    }

    /// Store a fresh answer.
    pub(crate) fn store_answer(
        &self,
        key: &[u8; 32],
        text: &str,
        cites: &str,
        ttl: u64,
    ) -> Result<(), SearchError> {
        let now = self.now()?;
        let ttl = i64::try_from(ttl).map_err(Kind::Store.wrap())?;
        let store = self.store()?;
        store
            .execute(
                "INSERT INTO answers(key, namespace, text, cites, made_at, ttl) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(key) DO UPDATE SET text = excluded.text, cites = excluded.cites,
                 made_at = excluded.made_at, ttl = excluded.ttl",
                params![key.as_slice(), self.policy.namespace, text, cites, now, ttl],
            )
            .map_err(Kind::Store.wrap())?;
        self.evict(&store, "answers", "made_at", key)
    }

    /// Drop this namespace's rows of `table` past the stale window, then the oldest past
    /// `max_entries`, so neither cache table grows without bound. `kept`, the
    /// row just written, is never the one dropped, even in a same-second tie.
    fn evict(
        &self,
        store: &rusqlite::Connection,
        table: &str,
        stamp: &str,
        kept: &[u8; 32],
    ) -> Result<(), SearchError> {
        let limit = i64::try_from(self.policy.max_entries).map_err(Kind::Store.wrap())?;
        let cutoff = self
            .now()?
            .saturating_sub(i64::try_from(self.policy.stale_secs).map_err(Kind::Store.wrap())?);
        store
            .execute(
                &format!("DELETE FROM {table} WHERE namespace = ?2 AND {stamp} <= ?1"),
                params![cutoff, self.policy.namespace],
            )
            .map_err(Kind::Store.wrap())?;
        store
            .execute(
                &format!(
                    "DELETE FROM {table} WHERE key IN (SELECT key FROM {table} WHERE namespace = ?3 AND key <> ?2
                     ORDER BY {stamp}, key
                     LIMIT MAX(0, (SELECT COUNT(*) FROM {table} WHERE namespace = ?3) - ?1))"
                ),
                params![limit, kept.as_slice(), self.policy.namespace],
            )
            .map_err(Kind::Store.wrap())?;
        Ok(())
    }

    /// The row for `key` in `table` (`results` or `answers`).
    pub(crate) fn read(&self, table: &str, key: &[u8; 32]) -> Result<Option<Cached>, SearchError> {
        let sql = if table == "results" {
            "SELECT hits, '', fetched_at, ttl FROM results WHERE key = ?1"
        } else {
            "SELECT text, cites, made_at, ttl FROM answers WHERE key = ?1"
        };
        let now = self.clock.now_secs();
        let row = self
            .store()?
            .query_row(sql, params![key.as_slice()], |row| {
                let body: String = row.get(0)?;
                let extra: String = row.get(1)?;
                let at: i64 = row.get(2)?;
                let ttl: i64 = row.get(3)?;
                Ok((body, extra, at, ttl))
            })
            .optional()
            .map_err(Kind::Store.wrap())?;
        let Some((body, extra, at, ttl)) = row else {
            return Ok(None);
        };
        let at = u64::try_from(at).map_err(Kind::Store.wrap())?;
        Ok(Some(Cached {
            body,
            extra,
            age: now.saturating_sub(at),
            ttl: u64::try_from(ttl).map_err(Kind::Store.wrap())?,
        }))
    }

    /// Count one request answered from the cache, in memory only.
    pub(crate) fn count_served(&self) {
        self.served.fetch_add(1, Ordering::Relaxed);
    }

    /// The flight for `key`, created on first use. Past [`MAX_FLIGHTS`] keys,
    /// the idle ones go (their remembered failures with them).
    pub(crate) fn flight(&self, key: &[u8; 32]) -> Result<Flight, SearchError> {
        let mut flights = self.flights.lock().map_err(Kind::Store.wrap())?;
        if flights.len() >= MAX_FLIGHTS {
            flights.retain(|_key, flight| Arc::strong_count(flight) > 1);
        }
        Ok(Arc::clone(flights.entry(*key).or_default()))
    }

    /// Forget `key`'s flight once its miss is settled, unless it holds a
    /// failure inside the retry window; a late waiter still holds its own
    /// handle and finds the stored copy or the failure.
    pub(crate) fn land(&self, key: &[u8; 32], flight: &Flight) -> Result<(), SearchError> {
        // Read the slot before the map lock: a waiter may hold it through a
        // slow call, and the map lock must never wait on one key.
        // A failure in the slot is a recent one: `recent_failure` clears an
        // expired one before any call, and `remember` stamps a new one now.
        let failing = slot(flight).is_some();
        let mut flights = self.flights.lock().map_err(Kind::Store.wrap())?;
        if !failing
            && flights
                .get(key)
                .is_some_and(|held| Arc::ptr_eq(held, flight))
        {
            flights.remove(key);
        }
        Ok(())
    }

    /// Now as a SQLite integer.
    fn now(&self) -> Result<i64, SearchError> {
        i64::try_from(self.clock.now_secs()).map_err(Kind::Store.wrap())
    }

    /// The store, or a typed error when a panicking holder poisoned it.
    fn store(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, SearchError> {
        self.store.lock().map_err(Kind::Store.wrap())
    }
}

/// Hits as a JSON array of `[title, url, snippet]` triples.
pub(crate) fn encode_hits(hits: &[WebHit]) -> Result<String, SearchError> {
    let rows: Vec<Value> = hits
        .iter()
        .map(|hit| {
            Value::Array(vec![
                Value::String(hit.title().to_owned().into()),
                Value::String(hit.url().to_owned().into()),
                Value::String(hit.snippet().to_owned().into()),
            ])
        })
        .collect();
    lgwks_std::json::to_string(&Value::Array(rows)).map_err(Kind::Store.wrap())
}

/// Hits back from [`encode_hits`], each re-checked by [`WebHit::new`].
pub(crate) fn decode_hits(text: &str) -> Result<Vec<WebHit>, SearchError> {
    let rows: Value = lgwks_std::json::from_slice(text.as_bytes()).map_err(Kind::Store.wrap())?;
    let corrupt = || Kind::Store.of("a cached result row is malformed");
    rows.as_array()
        .ok_or_else(corrupt)?
        .iter()
        .map(|row| {
            let field = |index: usize| row.get(index).and_then(Value::as_str).ok_or_else(corrupt);
            WebHit::new(field(0)?, field(1)?, field(2)?)
        })
        .collect()
}
