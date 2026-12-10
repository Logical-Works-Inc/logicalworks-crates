//! The handle side of a pool's lifetime (ADR 0119): the last
//! [`BlockingPool`](super::BlockingPool) handle to drop closes its pool, so a
//! pool every owner has released keeps no parked thread for the keep-alive.

use std::ops::Deref;
use std::sync::Arc;

use super::Pool;
use super::sync::lock;

/// One pool, shared by every clone of one `BlockingPool`. Its threads hold the
/// [`Pool`] itself and never this, so the last handle's drop is observable.
pub(super) struct Owner(pub(super) Arc<Pool>);

impl Owner {
    /// The one handle a new pool starts with.
    pub(super) fn handle(pool: Pool) -> Arc<Self> {
        Arc::new(Self(Arc::new(pool)))
    }
}

impl Deref for Owner {
    type Target = Arc<Pool>;

    fn deref(&self) -> &Arc<Pool> {
        &self.0
    }
}

impl Drop for Owner {
    /// Close admission and wake every parked thread: each takes a job still
    /// waiting or leaves now. It never joins, so dropping a handle never
    /// blocks; a caller who must see every thread gone calls `shutdown` first.
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.begin_drain();
        drop(state);
        self.0.work_ready.notify_all();
    }
}
