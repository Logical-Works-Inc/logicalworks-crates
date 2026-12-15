//! The SQL beside the index: the BM25 query, the reload of the dense snapshot,
//! and the profile row.

use std::collections::BTreeMap;
use std::sync::Arc;

use lgwks_deps::storefront::rusqlite::{self, OptionalExtension, params};

use super::{MAX_TERMS, Row};
use crate::RagError;
use crate::error::refuse;
use crate::profile::Profile;

/// Passage rowids ranked by BM25 for `query`. Every term is quoted, so query
/// text is always FTS5 data and never operator syntax.
pub(super) fn lexical(
    store: &rusqlite::Connection,
    query: &str,
    pool: usize,
) -> Result<Vec<i64>, RagError> {
    let terms: Vec<String> = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(MAX_TERMS)
        .map(|term| format!("\"{term}\""))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(pool).map_err(RagError::input)?;
    let mut statement = store
        .prepare("SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 ORDER BY rank LIMIT ?2")
        .map_err(RagError::store)?;
    let rows = statement
        .query_map(params![terms.join(" OR "), limit], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(RagError::store)?;
    rows.collect::<Result<Vec<i64>, _>>()
        .map_err(RagError::store)
}

/// The count `sql` returns.
pub(super) fn count(
    store: &rusqlite::Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<usize, RagError> {
    let held: i64 = store
        .query_row(sql, args, |row| row.get(0))
        .map_err(RagError::store)?;
    usize::try_from(held).map_err(RagError::store)
}

/// SQLite's `data_version`: it moves when another connection commits to the
/// file (sqlite.org/pragma.html#pragma_data_version).
pub(super) fn data_version(store: &rusqlite::Connection) -> Result<i64, RagError> {
    store
        .query_row("PRAGMA data_version", [], |row| row.get(0))
        .map_err(RagError::store)
}

/// Every stored passage vector, checked against the model's width. A file
/// past `limit` (filled by a handle with a larger limit, or another writer)
/// is refused rather than loaded, so this handle's memory stays bounded.
pub(super) fn load_rows(
    store: &rusqlite::Connection,
    dim: usize,
    limit: usize,
) -> Result<Vec<Arc<Row>>, RagError> {
    let held = count(store, "SELECT COUNT(*) FROM chunks", [])?;
    if held > limit {
        return refuse(RagError::store(format!(
            "the file holds {held} passages, past the {limit} this index loads"
        )));
    }
    let mut statement = store
        .prepare("SELECT rowid, doc_id, vector FROM chunks ORDER BY rowid")
        .map_err(RagError::store)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(RagError::store)?;
    let mut owners: BTreeMap<String, Arc<str>> = BTreeMap::new();
    let mut out = Vec::new();
    for row in rows {
        let (chunk, doc, raw) = row.map_err(RagError::store)?;
        let vector = floats(&raw)?;
        if vector.len() != dim {
            return refuse(RagError::store(format!(
                "passage {chunk} holds a vector of the wrong width"
            )));
        }
        let owner = Arc::clone(
            owners
                .entry(doc)
                .or_insert_with_key(|key| Arc::from(key.as_str())),
        );
        out.push(Arc::new(Row {
            chunk,
            doc: owner,
            vector,
        }));
    }
    Ok(out)
}

/// How many events shaped the stored profile.
#[cfg(test)]
pub(crate) fn profile_events(store: &rusqlite::Connection) -> Result<u64, RagError> {
    Ok(load_profile(store)?.events())
}

/// The stored profile, or an empty one.
pub(super) fn load_profile(store: &rusqlite::Connection) -> Result<Profile, RagError> {
    let record: Option<Vec<u8>> = store
        .query_row("SELECT record FROM profile WHERE id = 1", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(RagError::store)?;
    match record {
        Some(bytes) => Profile::from_bytes(&bytes),
        None => Ok(Profile::empty()),
    }
}

/// Store `profile` as the one profile row.
pub(super) fn save_profile(
    store: &rusqlite::Connection,
    profile: &Profile,
) -> Result<(), RagError> {
    store
        .execute(
            "INSERT INTO profile(id, record) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET record = excluded.record",
            params![profile.to_bytes()?],
        )
        .map(|_changed| ())
        .map_err(RagError::store)
}

/// A vector as little-endian bytes.
pub(super) fn blob(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// Little-endian bytes back to a vector.
pub(super) fn floats(raw: &[u8]) -> Result<Vec<f32>, RagError> {
    crate::embed::le_floats(raw)
        .ok_or_else(|| RagError::store("a stored vector is not whole floats"))
}
