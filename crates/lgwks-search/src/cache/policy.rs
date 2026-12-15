//! What the cache is told and what it reports: the [`Policy`] a caller sets, the
//! [`Clock`] it reads, and the [`Outcome`], [`Source`] and [`Stats`] it answers with.

use std::sync::Arc;

use crate::WebHit;

/// Words that mark a query as time-sensitive, so its results expire sooner.
const FRESH_WORDS: [&str; 16] = [
    "news",
    "latest",
    "today",
    "tonight",
    "now",
    "live",
    "breaking",
    "current",
    "score",
    "scores",
    "price",
    "prices",
    "stock",
    "stocks",
    "weather",
    "yesterday",
];

/// How long the cache serves results, and how much the provider may cost.
///
/// # Examples
///
/// ```
/// use lgwks_search::Policy;
/// let policy = Policy::default()
///     .namespace("en-CA")
///     .daily_budget(1_000)
///     .fresh_secs(3_600)
///     .count(10)
///     .max_entries(100_000);
/// assert!(format!("{policy:?}").contains("en-CA"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Policy {
    /// The cache partition: an app or a locale. Never a person.
    pub(super) namespace: String,
    /// Results asked of the provider per query.
    pub(super) count: usize,
    /// Seconds an ordinary result stays fresh.
    pub(super) fresh_secs: u64,
    /// Seconds a time-sensitive result stays fresh.
    pub(super) news_secs: u64,
    /// Seconds an expired result may still stand in during an outage.
    pub(super) stale_secs: u64,
    /// Provider calls allowed per UTC day, across every process on the file.
    pub(super) daily_budget: u32,
    /// Rows kept per namespace in each cache table; the oldest go past it.
    pub(super) max_entries: u64,
    /// The longest query accepted, in characters.
    pub(super) max_query_chars: usize,
}

impl Default for Policy {
    /// Seven days fresh, one hour for news, thirty days stale, 10,000 calls a
    /// day, a million cached queries, 8 results, 512-character queries.
    fn default() -> Self {
        Self {
            namespace: "default".to_owned(),
            count: 8,
            fresh_secs: 604_800,
            news_secs: 3_600,
            stale_secs: 2_592_000,
            daily_budget: 10_000,
            max_entries: 1_000_000,
            max_query_chars: 512,
        }
    }
}

impl Policy {
    /// Partition the cache by `namespace` (an app or a locale, never a
    /// person): 1 to 64 of `[A-Za-z0-9_.-]`, checked by [`Search::open`](crate::Search::open) so two
    /// names can never fold into one partition.
    ///
    /// # Examples
    ///
    /// ```
    /// let policy = lgwks_search::Policy::default().namespace("en-CA");
    /// # drop(policy);
    /// ```
    #[must_use]
    pub fn namespace(mut self, namespace: &str) -> Self {
        namespace.clone_into(&mut self.namespace);
        self
    }

    /// Allow `calls` provider calls per UTC day.
    ///
    /// # Examples
    ///
    /// ```
    /// let policy = lgwks_search::Policy::default().daily_budget(1_000);
    /// # drop(policy);
    /// ```
    #[must_use]
    pub const fn daily_budget(mut self, calls: u32) -> Self {
        self.daily_budget = calls;
        self
    }

    /// Keep ordinary results fresh for `secs`, at most the 30-day stale
    /// window: eviction runs on that window, so a longer freshness would drop
    /// fresh rows and pay for them again.
    ///
    /// # Examples
    ///
    /// ```
    /// let policy = lgwks_search::Policy::default().fresh_secs(3_600);
    /// # drop(policy);
    /// ```
    #[must_use]
    pub fn fresh_secs(mut self, secs: u64) -> Self {
        self.fresh_secs = secs.min(self.stale_secs);
        self
    }

    /// Ask the provider for `count` results per query (1 to 50).
    ///
    /// # Examples
    ///
    /// ```
    /// let policy = lgwks_search::Policy::default().count(10);
    /// # drop(policy);
    /// ```
    #[must_use]
    pub fn count(mut self, count: usize) -> Self {
        self.count = count.clamp(1, 50);
        self
    }

    /// Keep at most `entries` cached results, and as many answers, for this
    /// namespace; other namespaces on the file keep their own.
    ///
    /// # Examples
    ///
    /// ```
    /// let policy = lgwks_search::Policy::default().max_entries(100_000);
    /// # drop(policy);
    /// ```
    #[must_use]
    pub fn max_entries(mut self, entries: u64) -> Self {
        self.max_entries = entries.max(1);
        self
    }

    /// Seconds a result of `query` stays fresh.
    pub(super) fn ttl(&self, query: &str) -> u64 {
        if query.split(' ').any(|word| FRESH_WORDS.contains(&word)) {
            self.news_secs
        } else {
            self.fresh_secs
        }
    }
}

/// Seconds since the Unix epoch. Injected so tests and simulations never read
/// the wall clock.
///
/// # Examples
///
/// ```no_run
/// use std::sync::Arc;
/// use lgwks_search::{Clock, HttpProvider, Policy, ProviderSpec, Search};
///
/// struct Fixed(u64);
///
/// impl Clock for Fixed {
///     fn now_secs(&self) -> u64 {
///         self.0
///     }
/// }
///
/// # fn run() -> Result<(), lgwks_search::SearchError> {
/// let provider = HttpProvider::new(ProviderSpec::searxng("http://127.0.0.1:8888")?)?;
/// let clock = Arc::new(Fixed(1_700_000_000));
/// let search = Search::open_with_clock("search.db".as_ref(), provider, Policy::default(), clock)?;
/// # drop(search); Ok(()) }
/// ```
pub trait Clock: Send + Sync {
    /// Now, in seconds since the Unix epoch.
    fn now_secs(&self) -> u64;
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now_secs(&self) -> u64 {
        (**self).now_secs()
    }
}

/// The system clock, behind [`Search::open`](crate::Search::open).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now_secs(&self) -> u64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(since) => since.as_secs(),
            Err(error) => {
                lgwks_std::trace::warn!(%error, "system clock is before 1970; reading it as the epoch");
                0
            }
        }
    }
}

/// Where a result came from.
///
/// # Examples
///
/// ```
/// use lgwks_search::Source;
/// assert_ne!(Source::Cache, Source::Provider);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    /// A fresh cached copy: no provider call.
    Cache,
    /// The provider (or the model), just now.
    Provider,
    /// An expired copy, served because the provider failed or the budget is spent.
    Stale,
}

/// The results of one query and where they came from.
///
/// # Examples
///
/// ```
/// # fn run(outcome: &lgwks_search::Outcome) {
/// println!("{} hits from {:?}", outcome.hits().len(), outcome.source());
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outcome {
    /// The results, in provider order.
    pub(super) hits: Vec<WebHit>,
    /// Where they came from.
    pub(super) source: Source,
}

impl Outcome {
    /// The results, in provider order.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Outcome) {
    /// println!("{:?}", value.hits());
    /// # }
    /// ```
    #[must_use]
    pub fn hits(&self) -> &[WebHit] {
        &self.hits
    }

    /// Where they came from.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Outcome) {
    /// println!("{:?}", value.source());
    /// # }
    /// ```
    #[must_use]
    pub const fn source(&self) -> Source {
        self.source
    }
}

/// Cache counters. Entries are read from the shared file; the request
/// counters are this [`Search`](crate::Search)'s own since it opened, kept in memory so a
/// cache hit never writes to disk.
///
/// # Examples
///
/// ```
/// # fn run(stats: &lgwks_search::Stats) {
/// println!("{:?} per mille from the cache", stats.hit_permille());
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// Cached queries this namespace holds in the file.
    pub(super) entries: u64,
    /// Requests answered from the cache, fresh or stale, results and answers.
    pub(super) served: u64,
    /// Paid calls made: provider and model.
    pub(super) provider_calls: u64,
}

impl Stats {
    /// Cached queries this namespace holds in the file.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Stats) {
    /// println!("{:?}", value.entries());
    /// # }
    /// ```
    #[must_use]
    pub const fn entries(&self) -> u64 {
        self.entries
    }

    /// Requests answered from the cache since this [`Search`](crate::Search) opened.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Stats) {
    /// println!("{:?}", value.served());
    /// # }
    /// ```
    #[must_use]
    pub const fn served(&self) -> u64 {
        self.served
    }

    /// Paid calls (provider and model) since this [`Search`](crate::Search) opened.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Stats) {
    /// println!("{:?}", value.provider_calls());
    /// # }
    /// ```
    #[must_use]
    pub const fn provider_calls(&self) -> u64 {
        self.provider_calls
    }

    /// Cache hit rate in thousandths: served over served plus calls; `None`
    /// before any request, when there is no rate.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::Stats) {
    /// println!("{:?}", value.hit_permille());
    /// # }
    /// ```
    #[must_use]
    pub fn hit_permille(&self) -> Option<u64> {
        let total = self.served.saturating_add(self.provider_calls);
        self.served.saturating_mul(1_000).checked_div(total)
    }
}
