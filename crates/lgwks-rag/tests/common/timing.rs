//! Performance-only observations, outside the deterministic quality oracle.
//!
//! Query timings never influence passages, labels, ranks or replay decisions.

use std::time::{Duration, Instant};

use lgwks_rag::{Embedder, Hit, Index, RagError};

/// A monotonic end-to-end timer, including embedding and engine calls.
pub(super) struct Timer(Instant);

impl Timer {
    /// Begin the measured operation.
    pub(super) fn start() -> Self {
        Self(Instant::now())
    }

    /// The elapsed operation duration, not a seeded simulation clock.
    pub(super) fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Time the shipped public search path, preserving its exact results or error.
pub(super) fn search<E: Embedder>(
    index: &Index<E>,
    query: &str,
    top: usize,
) -> Result<(Vec<Hit>, Duration), RagError> {
    let timer = Timer::start();
    let hits = index.search(query, top)?;
    Ok((hits, timer.elapsed()))
}
