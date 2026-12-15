//! The device file beside the engine: the model the index was built with, and
//! the private profile, which never leaves the device unsealed.

use lgwks_deps::storefront::rusqlite::{self, OptionalExtension, params};

use crate::RagError;
use crate::profile::Profile;

/// A new device file, at version 2: the model, the tenant and the profile.
/// Passages live in the engine (ADR 0126).
pub(super) const FRESH: &str = "
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE profile(id INTEGER PRIMARY KEY CHECK (id = 1), record BLOB NOT NULL);
";

/// Version 1, the 0.1 file, which held passages too: the tests build one to
/// prove the upgrade. [`CARRIED`] takes it to version 2, which `carry`
/// commits with the move itself, so until the passages are in the engine the
/// file stays a 0.1 file.
#[cfg(test)]
pub(crate) const MIGRATIONS: &[&str] = &["
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE docs(id TEXT PRIMARY KEY, title TEXT NOT NULL, hash TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE chunks(
        rowid INTEGER PRIMARY KEY AUTOINCREMENT,
        doc_id TEXT NOT NULL REFERENCES docs(id),
        ord INTEGER NOT NULL,
        text TEXT NOT NULL,
        vector BLOB NOT NULL
    );
    CREATE INDEX chunks_doc ON chunks(doc_id);
    CREATE VIRTUAL TABLE chunks_fts USING fts5(
        text, content='chunks', content_rowid='rowid', tokenize='porter unicode61'
    );
    CREATE TRIGGER chunks_ai AFTER INSERT ON chunks BEGIN
        INSERT INTO chunks_fts(rowid, text) VALUES (new.rowid, new.text);
    END;
    CREATE TRIGGER chunks_ad AFTER DELETE ON chunks BEGIN
        INSERT INTO chunks_fts(chunks_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
    END;
    CREATE TABLE profile(id INTEGER PRIMARY KEY CHECK (id = 1), record BLOB NOT NULL);
"];

/// The step to version 2: drop the 0.1 passage tables once their passages
/// are in the engine.
pub(super) const CARRIED: &str = "
    DROP TRIGGER chunks_ai;
    DROP TRIGGER chunks_ad;
    DROP TABLE chunks_fts;
    DROP TABLE chunks;
    DROP TABLE docs;
";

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
