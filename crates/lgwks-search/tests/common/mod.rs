//! Fakes shared by the search simulations: a hand-moved clock, a provider
//! and a model that count their calls and fail on demand, and a store path.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use lgwks_search::{Clock, Model, Policy, Provider, Search, SearchError, WebHit};

/// A clock the test moves by hand, so no case reads wall time.
pub(crate) struct ManualClock {
    /// Seconds since the epoch the clock reports.
    now: AtomicU64,
}

impl ManualClock {
    /// A clock at day 20,000 since the epoch.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            now: AtomicU64::new(1_728_000_000),
        })
    }

    /// Move the clock forward by `secs`.
    pub(crate) fn advance(&self, secs: u64) {
        self.now.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_secs(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// A provider that answers every query with two hits naming it, counts its
/// calls, fails while `down` is set and finds nothing while `empty` is set.
pub(crate) struct FakeProvider {
    /// Calls that reached the provider.
    calls: AtomicUsize,
    /// While nonzero, every call fails as an outage.
    pub(crate) down: AtomicUsize,
    /// While nonzero, every call succeeds with no hits.
    pub(crate) empty: AtomicUsize,
    /// While nonzero, the next call panics and clears it.
    pub(crate) crash: AtomicUsize,
}

impl FakeProvider {
    /// A healthy provider with no calls yet.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            down: AtomicUsize::new(0),
            empty: AtomicUsize::new(0),
            crash: AtomicUsize::new(0),
        })
    }

    /// Calls so far.
    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Provider for FakeProvider {
    fn id(&self) -> &str {
        "fake"
    }

    fn search(&self, query: &str, count: usize) -> Result<Vec<WebHit>, SearchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            self.crash.swap(0, Ordering::SeqCst),
            0,
            "simulated provider crash"
        );
        if self.down.load(Ordering::SeqCst) > 0 {
            let error = SearchError::Provider {
                cause: "simulated outage".to_owned(),
            };
            lgwks_std::trace::debug!(%error, "sim provider: down");
            return Err(error);
        }
        if self.empty.load(Ordering::SeqCst) > 0 {
            return Ok(Vec::new());
        }
        let mut hits = vec![
            WebHit::new(&format!("{query} one"), "https://one.example/a", "first")?,
            WebHit::new(&format!("{query} two"), "https://two.example/b", "second")?,
        ];
        hits.truncate(count);
        Ok(hits)
    }
}

/// A model that rewrites any question as quoted terms after a blank line,
/// answers with citation markers, counts its calls, fails while `down` is
/// set and writes only blank lines while `blank` is set.
pub(crate) struct FakeModel {
    /// Calls that reached the model.
    pub(crate) calls: AtomicUsize,
    /// While nonzero, every call fails as a model outage.
    pub(crate) down: AtomicUsize,
    /// While nonzero, every reply is blank lines.
    pub(crate) blank: AtomicUsize,
    /// While nonzero, the next call panics and clears it.
    pub(crate) crash: AtomicUsize,
}

impl FakeModel {
    /// A healthy model with no calls yet.
    pub(crate) const fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            down: AtomicUsize::new(0),
            blank: AtomicUsize::new(0),
            crash: AtomicUsize::new(0),
        }
    }
}

impl Model for FakeModel {
    fn id(&self) -> &str {
        "fake-model"
    }

    fn complete(&self, _system: &str, prompt: &str) -> Result<String, SearchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            self.crash.swap(0, Ordering::SeqCst),
            0,
            "simulated model crash"
        );
        if self.down.load(Ordering::SeqCst) > 0 {
            let error = SearchError::Model {
                cause: "simulated model outage".to_owned(),
            };
            lgwks_std::trace::debug!(%error, "sim model: down");
            return Err(error);
        }
        if self.blank.load(Ordering::SeqCst) > 0 {
            return Ok("\n   \n\t\n".to_owned());
        }
        if !prompt.contains("Sources:") {
            return Ok("\n  \"Rust language\"\nsecond line ignored".to_owned());
        }
        assert!(prompt.contains("[2]"), "sources are numbered in the prompt");
        // An unclosed "[", a "[0]", a signed "[+1]" and a number past usize
        // come first: each is skipped, never the end of the scan.
        Ok(
            "Open [ bracket, [0], [+1] and [99999999999999999999999] first. Answer drawn from [2] and [1], again [2], not [9] or [x]."
                .to_owned(),
        )
    }
}

/// One simulated deployment: a fake provider, a hand-moved clock and the
/// cache in front of them on a fresh file.
pub(crate) struct Rig {
    /// The provider, to count calls and switch outages.
    pub(crate) provider: Arc<FakeProvider>,
    /// The clock, to move time.
    pub(crate) clock: Arc<ManualClock>,
    /// The cache under test.
    pub(crate) search: Search<Arc<FakeProvider>>,
    /// The store's directory, removed when the test drops it.
    pub(crate) held: Store,
}

/// A [`Rig`] on a fresh file named `name`, under `policy`.
pub(crate) fn rig(name: &str, policy: Policy) -> Result<Rig, SearchError> {
    let provider = FakeProvider::new();
    let clock = ManualClock::new();
    let held = store(name)?;
    let search = Search::open_with_clock(&held, Arc::clone(&provider), policy, Arc::clone(&clock))?;
    Ok(Rig {
        provider,
        clock,
        search,
        held,
    })
}

/// A store file in a fresh directory of its own. The directory goes when
/// the [`Store`] drops, so a test leaves nothing in its `TMPDIR`
/// (logicalworks-crates INV-CI-RESIDUE-1).
pub(crate) struct Store(PathBuf);

impl Deref for Store {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let Some(dir) = self.0.parent() else {
            return;
        };
        let removed = std::fs::remove_dir_all(dir);
        // A second panic while one unwinds aborts the run and hides the first.
        if !std::thread::panicking() {
            assert!(
                matches!(removed, Ok(()))
                    || matches!(removed, Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
                "a test store was not removed: {removed:?}"
            );
        }
    }
}

/// A fresh store under the test's own temp directory, named by a random tag so
/// no other run or process can already hold it.
pub(crate) fn store(name: &str) -> Result<Store, SearchError> {
    let tag = lgwks_std::random::bytes::<8>().map_err(|error| SearchError::Store {
        cause: error.to_string(),
    })?;
    let tag = u64::from_le_bytes(tag);
    let dir = std::env::temp_dir().join(format!("lgwks-search-sim-{tag:016x}-{name}"));
    Ok(Store(dir.join("search.sqlite")))
}

/// The hidden ranges, read from verbatim Unicode 16.0 data lines (Cf, Co,
/// Default_Ignorable_Code_Point, Noncharacter_Code_Point, Variation_Selector),
/// so the oracle is Unicode's, never a copy of the code under test.
pub(crate) fn hidden_ranges() -> Result<Vec<(u32, u32)>, SearchError> {
    let bad = |line: &str| SearchError::Input {
        cause: format!("fixture line {line:?} is not CODE or CODE..CODE"),
    };
    let hex = |text: &str, line: &str| {
        u32::from_str_radix(text.trim(), 16).map_err(|error| SearchError::Input {
            cause: format!("fixture line {line:?}: {error}"),
        })
    };
    include_str!("../fixtures/unicode-16-hidden.txt")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let Some((span, _property)) = line.split_once(';') else {
                let error = bad(line);
                lgwks_std::trace::debug!(%error, "hidden_ranges: a fixture line has no span");
                return Err(error);
            };
            let (low, high) = match span.split_once("..") {
                Some(pair) => pair,
                None => (span, span),
            };
            let low = hex(low, line)?;
            let high = hex(high, line)?;
            Ok((low, high))
        })
        .collect()
}
