//! Crate-private cases: state the public API does not show.

use crate::{Embedder, Engine, Index, RagError};

/// The loopback Qdrant double the simulations use, shared so this file runs
/// the same HTTP path.
#[path = "../tests/common/qdrant.rs"]
mod fake_qdrant;

/// A two-wide embedder that maps every text to one direction.
struct Flat;

impl Embedder for Flat {
    fn id(&self) -> &str {
        "flat"
    }

    fn dim(&self) -> usize {
        2
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
        Ok(texts.iter().map(|_text| vec![1.0, 0.0]).collect())
    }
}

/// An app and a sync daemon learning on one file at once never lose an
/// event: each read-modify-write of the profile holds the file's write lock
/// (a lost update, Berenson et al., "A Critique of ANSI SQL Isolation
/// Levels", SIGMOD 1995).
#[test]
fn concurrent_learns_on_two_handles_lose_no_event() -> Result<(), RagError> {
    let tag = lgwks_std::random::bytes::<8>().map_err(RagError::store)?;
    let dir = std::env::temp_dir().join(format!("lgwks-rag-unit-{:016x}", u64::from_le_bytes(tag)));
    let path = dir.join("learn.sqlite");
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let engine = || Engine::qdrant(qdrant.url(), None, "t");
    let (app, daemon) = (
        Index::open(&path, engine()?, Flat)?,
        Index::open(&path, engine()?, Flat)?,
    );
    std::thread::scope(|scope| {
        let left = scope.spawn(|| (0..200).try_for_each(|_turn| app.learn("a")));
        let right = scope.spawn(|| (0..200).try_for_each(|_turn| daemon.learn("b")));
        [left, right].into_iter().try_for_each(|handle| {
            handle
                .join()
                .map_err(|panic| RagError::store(format!("a learner panicked: {panic:?}")))?
        })
    })?;
    let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
    let events = crate::index::profile_events(&store)?;
    drop((app, daemon, store));
    std::fs::remove_dir_all(&dir).map_err(RagError::store)?;
    assert_eq!(events, 400, "every learn on both handles counted");
    Ok(())
}

/// Two model ids never share a cache directory, or `fetch` would load one
/// model's weights for the other (risk review round 6 of PR 13).
#[test]
fn model_ids_map_to_distinct_cache_directories() -> Result<(), RagError> {
    let root = std::path::Path::new("models");
    let pairs = [("a--b/c", "a/b--c"), ("a-/-b", "a/--b"), ("x.y/z", "x/y.z")];
    for (left, right) in pairs {
        assert_ne!(
            crate::embed::cache_dir_of(left, root)?,
            crate::embed::cache_dir_of(right, root)?,
            "{left} and {right}"
        );
    }
    Ok(())
}
