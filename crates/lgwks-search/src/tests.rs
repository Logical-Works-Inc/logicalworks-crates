//! Crate-private cases: the parts no public call can reach on its own.

use std::sync::Arc;

use crate::cache::{MAX_FLIGHTS, SystemClock};
use crate::error::Kind;
use crate::{Clock, Policy, Provider, Search, SearchError, WebHit};

/// A provider these cases never call.
struct Idle;

impl Provider for Idle {
    fn id(&self) -> &str {
        "idle"
    }

    fn search(&self, _query: &str, _count: usize) -> Result<Vec<WebHit>, SearchError> {
        Ok(Vec::new())
    }
}

/// Rows are stamped with the wall clock, never the epoch: it reads past the
/// day this case was written (2026-12-14).
#[test]
fn system_clock_reads_the_wall_clock() {
    assert!(SystemClock.now_secs() > 1_765_000_000, "not the epoch");
}

/// At the bound the table sheds idle flights only: a key whose call is in
/// progress keeps its flight, so a later caller still joins that call.
#[test]
fn shedding_at_the_bound_keeps_busy_flights() -> Result<(), SearchError> {
    let tag = lgwks_std::random::bytes::<8>().map_err(|error| SearchError::Store {
        cause: error.to_string(),
    })?;
    let dir = std::env::temp_dir().join(format!(
        "lgwks-search-unit-{:016x}",
        u64::from_le_bytes(tag)
    ));
    let search = Search::open(&dir.join("flights.sqlite"), Idle, Policy::default())?;
    let busy = search.flight(&[0; 32])?;
    for index in 0..MAX_FLIGHTS {
        let key = *lgwks_std::hash::blake3(&index.to_le_bytes()).as_bytes();
        drop(search.flight(&key)?);
    }
    let again = search.flight(&[0; 32])?;
    drop(search);
    std::fs::remove_dir_all(&dir).map_err(Kind::Store.wrap())?;
    assert!(
        Arc::ptr_eq(&busy, &again),
        "the busy flight survived the shed"
    );
    Ok(())
}
