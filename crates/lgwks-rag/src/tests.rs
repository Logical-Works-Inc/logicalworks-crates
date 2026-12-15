//! Crate-private cases: state the public API does not show.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lgwks_deps::storefront::rusqlite::params;

use crate::engine::Passage;
use crate::{Embedder, Engine, Index, RagError};

/// The loopback Qdrant double the simulations use, shared so this file runs
/// the same HTTP path.
#[path = "../tests/common/qdrant.rs"]
mod fake_qdrant;

/// A two-wide embedder, under the id it holds, that maps every text to one
/// direction.
struct Flat(&'static str);

impl Embedder for Flat {
    fn id(&self) -> &str {
        self.0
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
        Index::open(&path, engine()?, Flat("flat"))?,
        Index::open(&path, engine()?, Flat("flat"))?,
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

/// A directory for one case, named by a random tag.
fn unit_dir() -> Result<PathBuf, RagError> {
    let tag = lgwks_std::random::bytes::<8>().map_err(RagError::store)?;
    Ok(std::env::temp_dir().join(format!("lgwks-rag-unit-{:016x}", u64::from_le_bytes(tag))))
}

/// One passage of document `d` at version `hash`, under point `id`.
fn passage(id: &str) -> Passage<'static> {
    Passage {
        id: id.to_owned(),
        ord: 0,
        text: "alpha",
        vector: vec![1.0, 0.0],
    }
}

/// A replace drops only the versions its writer read. Two devices of one
/// tenant edit one document: device B stores its version after device A read
/// the old one, and A's replace must leave B's version, so the document never
/// ends with no passage (risk review of PR 1334, finding 1). The next add
/// folds the two back to one.
#[test]
fn a_replace_deletes_only_the_versions_it_read() -> Result<(), RagError> {
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let mut server = Engine::qdrant(qdrant.url(), None, "t")?.server;
    server.bind("flat", 2)?;
    let ids = [
        "00000000-0000-0000-0000-000000000000",
        "00000000-0000-0000-0000-0000000000a0",
        "00000000-0000-0000-0000-0000000000b0",
    ];
    let [old, from_a, from_b] = ids;
    server.replace("d", "", "h0", &[], &[passage(old)])?;
    let read_by_a = server.versions("d")?;
    server.replace("d", "", "hb", &["h0"], &[passage(from_b)])?;
    let stale: Vec<&str> = read_by_a.keys().map(String::as_str).collect();
    server.replace("d", "", "ha", &stale, &[passage(from_a)])?;
    let both = BTreeMap::from([("ha".to_owned(), 1), ("hb".to_owned(), 1)]);
    assert_eq!(server.versions("d")?, both, "both writers' versions stay");
    Ok(())
}

/// A collection made for one model id at one width refuses the same id at
/// another width, so vectors of two shapes never share it (risk review of PR
/// 1334, round 7, finding 4).
#[test]
fn a_collection_of_another_width_is_refused() -> Result<(), RagError> {
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let mut made = Engine::qdrant(qdrant.url(), None, "t")?.server;
    made.bind("flat", 2)?;
    let mut wider = Engine::qdrant(qdrant.url(), None, "u")?.server;
    let refused = wider.bind("flat", 3);
    assert!(
        matches!(refused, Err(RagError::ModelMismatch { .. })),
        "{refused:?}"
    );
    Ok(())
}

/// A query with no word has only the dense list, and it is still fused by RRF:
/// the best hit scores 1/61, never a raw cosine of 1 (risk review of PR 1334,
/// round 7, finding 3).
#[test]
fn a_query_with_no_word_is_scored_by_rrf() -> Result<(), RagError> {
    let dir = unit_dir()?;
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let index = Index::open(
        &dir.join("me.sqlite"),
        Engine::qdrant(qdrant.url(), None, "t")?,
        Flat("flat"),
    )?;
    index.add(&crate::Doc::new("note", "Trip", "flights leave at nine"))?;
    let best = index.search("?!", 5)?.first().map(crate::Hit::score);
    drop(index);
    std::fs::remove_dir_all(&dir).map_err(RagError::store)?;
    assert!(
        best.is_some_and(|score| (score - 1.0 / 61.0).abs() < 1e-6),
        "the lone dense list is fused: {best:?}"
    );
    Ok(())
}

/// A device file serves the tenant it was first opened for: its profile and
/// its 0.1 documents are that tenant's, so another tenant is refused (risk
/// review of PR 1334, round 7, finding 2).
#[test]
fn a_device_file_serves_one_tenant() -> Result<(), RagError> {
    let dir = unit_dir()?;
    let path = dir.join("me.sqlite");
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let open_for = |tenant: &str| {
        Index::open(
            &path,
            Engine::qdrant(qdrant.url(), None, tenant)?,
            Flat("flat"),
        )
    };
    drop(open_for("alice")?);
    let other = open_for("bob");
    let again = open_for("alice").map(drop);
    std::fs::remove_dir_all(&dir).map_err(RagError::store)?;
    assert!(
        matches!(other, Err(RagError::TenantMismatch { .. })),
        "{other:?}"
    );
    assert_eq!(again, Ok(()), "its own tenant still opens it");
    Ok(())
}

/// A device file a newer build wrote is refused, never read against a schema
/// this build does not know, and left as it was (risk review of PR 1334,
/// round 4, finding 3).
#[test]
fn a_device_file_from_a_newer_build_is_refused_untouched() -> Result<(), RagError> {
    let dir = unit_dir()?;
    let path = dir.join("newer.sqlite");
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let version = |store: &lgwks_deps::storefront::rusqlite::Connection| {
        store.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
    };
    {
        let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
        lgwks_deps::sqlite::migrate(&store, 1, crate::index::MIGRATIONS)
            .map_err(RagError::store)?;
        store
            .execute_batch("INSERT INTO meta(key, value) VALUES ('model', 'flat');")
            .map_err(RagError::store)?;
        store
            .pragma_update(None, "user_version", 3)
            .map_err(RagError::store)?;
    }
    let refused = Index::open(
        &path,
        Engine::qdrant(qdrant.url(), None, "t")?,
        Flat("flat"),
    );
    let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
    let left = version(&store).map_err(RagError::store)?;
    drop(store);
    std::fs::remove_dir_all(&dir).map_err(RagError::store)?;
    assert!(
        matches!(refused, Err(RagError::Store { .. })),
        "{refused:?}"
    );
    assert_eq!(left, 3, "the newer file is left as it was");
    Ok(())
}

/// A 0.1 device file holds its passages; opening it with 0.2 moves them into
/// the engine, then drops the tables. An open the model check or the engine
/// refuses changes nothing, and the next open finishes the move. A version
/// another device already wrote stays (risk review of PR 1334, round 2,
/// findings 1 and 5).
#[test]
fn a_0_1_file_moves_its_documents_into_the_engine_before_dropping_them() -> Result<(), RagError> {
    let dir = unit_dir()?;
    let path = dir.join("old.sqlite");
    let qdrant = fake_qdrant::FakeQdrant::start().map_err(RagError::store)?;
    let engine = || Engine::qdrant(qdrant.url(), None, "t");
    let vector: Vec<u8> = [1.0_f32, 0.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let shape = |store: &lgwks_deps::storefront::rusqlite::Connection| {
        let tables = store.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('docs', 'chunks', 'chunks_fts')",
            [],
            |row| row.get::<_, u32>(0),
        )?;
        let version = store.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
        Ok::<_, lgwks_deps::storefront::rusqlite::Error>((tables, version))
    };
    {
        let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
        lgwks_deps::sqlite::migrate(&store, 1, crate::index::MIGRATIONS)
            .map_err(RagError::store)?;
        store
            .execute_batch(
                "INSERT INTO meta(key, value) VALUES ('model', 'flat');
                 INSERT INTO docs(id, title, hash) VALUES ('note', 'Trip', 'h1');",
            )
            .map_err(RagError::store)?;
        store
            .execute(
                "INSERT INTO chunks(doc_id, ord, text, vector) VALUES ('note', 0, 'flights leave at nine', ?1)",
                params![vector],
            )
            .map_err(RagError::store)?;
    }
    let mut other_device = engine()?.server;
    other_device.bind("flat", 2)?;
    other_device.replace(
        "note",
        "Trip",
        "h0",
        &[],
        &[passage("00000000-0000-0000-0000-0000000000c0")],
    )?;
    let refused = Index::open(&path, engine()?, Flat("other"));
    assert!(
        matches!(refused, Err(RagError::ModelMismatch { .. })),
        "{refused:?}"
    );
    let left_by = |cause: &str| -> Result<(), RagError> {
        let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
        let held = shape(&store).map_err(RagError::store)?;
        assert_eq!(held, (3, 1), "an open {cause} refuses leaves a 0.1 file");
        Ok(())
    };
    left_by("the model check")?;
    if let Ok(mut faults) = qdrant.faults.lock() {
        faults.status = Some("503 Service Unavailable");
        faults.only = Some("/points");
    }
    let cut = Index::open(&path, engine()?, Flat("flat"));
    assert!(matches!(cut, Err(RagError::Store { .. })), "{cut:?}");
    left_by("the engine")?;
    if let Ok(mut faults) = qdrant.faults.lock() {
        faults.status = None;
    }
    let index = Index::open(&path, engine()?, Flat("flat"))?;
    let versions = other_device.versions("note")?;
    let hits = index.search("flights", 5)?;
    let found: Vec<(&str, &str)> = hits.iter().map(|hit| (hit.doc_id(), hit.title())).collect();
    let store = lgwks_deps::sqlite::open(&path).map_err(RagError::store)?;
    let left = shape(&store).map_err(RagError::store)?;
    drop((index, store));
    std::fs::remove_dir_all(&dir).map_err(RagError::store)?;
    assert_eq!(
        found,
        [("note", "Trip")],
        "the 0.1 document is in the engine"
    );
    assert_eq!(left, (0, 2), "and only then are the 0.1 tables gone");
    let both = BTreeMap::from([("h0".to_owned(), 1), ("h1".to_owned(), 1)]);
    assert_eq!(versions, both, "the carry deleted no engine version");
    Ok(())
}
