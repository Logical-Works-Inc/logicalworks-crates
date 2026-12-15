//! The on-device index: one SQLite file holding documents, their passages and
//! vectors, an FTS5 BM25 index over the passages, and the profile.
//!
//! Reads run beside a writer: dense search scans an `Arc` snapshot of the
//! vectors that a write swaps whole, and SQLite runs in WAL mode. Embedding
//! runs before any lock is taken, so a slow model never blocks a reader.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use lgwks_deps::storefront::rusqlite::{self, OptionalExtension, TransactionBehavior, params};

use crate::embed::{Embedder, unit};
use crate::error::refuse;
use crate::profile::{Profile, SealKey};
use crate::{RagError, passages};

pub use doc::{Doc, Hit};
#[cfg(test)]
pub(crate) use store::profile_events;
use store::{blob, count, data_version, floats, lexical, load_profile, load_rows, save_profile};

/// What a caller hands the index and what a search hands back.
mod doc;
/// The SQL beside the index: the BM25 query, the snapshot reload, the profile row.
mod store;

/// Schema version 1. FTS5 indexes the passage text through external-content
/// triggers, so the passage is stored once. Chunk rowids are AUTOINCREMENT, so
/// another handle's stale snapshot can never name a reused rowid's passage.
const MIGRATIONS: &[&str] = &["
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

/// Target passage width in characters.
const PASSAGE_CHARS: usize = 1_200;

/// Characters a passage repeats from the one before.
const OVERLAP_CHARS: usize = 200;

/// The largest document accepted, title and text together: 4 MiB.
const MAX_DOC_BYTES: usize = 4_194_304;

/// The longest title, in characters. It prefixes every passage before
/// embedding, so a longer one would crowd the body out of the model's window
/// and multiply memory by the passage count.
const MAX_TITLE_CHARS: usize = 256;

/// The longest document id accepted, in bytes.
const MAX_ID_BYTES: usize = 512;

/// The longest query accepted, in characters.
const MAX_QUERY_CHARS: usize = 4_096;

/// The most hits one search returns.
const MAX_K: usize = 100;

/// The most query terms the lexical retriever matches.
const MAX_TERMS: usize = 32;

/// The most passages one index holds, bounding the dense snapshot's memory.
const MAX_PASSAGES: usize = 2_000_000;

/// The most items [`Index::rank`] reorders in one call.
const MAX_RANKED: usize = 1_000;

/// The RRF constant from Cormack, Clarke and Buettcher (SIGIR 2009).
const RRF_K: f32 = 60.0;

/// How far a perfect profile match can lift a result: 0.6 of the RRF score of
/// a first place, so interest reorders neighbours without burying relevance.
const PROFILE_WEIGHT: f32 = 0.01;

/// One stored passage vector in the dense snapshot.
#[derive(Debug)]
struct Row {
    /// The passage's rowid in `chunks`.
    chunk: i64,
    /// The document it belongs to.
    doc: Arc<str>,
    /// Its unit-length vector.
    vector: Vec<f32>,
}

/// A person's searchable data in one SQLite file.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Index, StaticEmbedder};
/// # fn run() -> Result<(), lgwks_rag::RagError> {
/// let embedder = StaticEmbedder::load("models/potion-retrieval-32M".as_ref())?;
/// let index = Index::open("me.sqlite".as_ref(), embedder)?.max_passages(100_000);
/// # drop(index); Ok(()) }
/// ```
pub struct Index<E> {
    /// Turns passages and queries into vectors.
    embedder: E,
    /// The one connection; WAL lets other processes read beside it.
    store: Mutex<rusqlite::Connection>,
    /// The most passages this index holds; at most [`MAX_PASSAGES`].
    max_passages: usize,
    /// Every passage vector, swapped whole on each write.
    vectors: Mutex<Arc<[Arc<Row>]>>,
    /// SQLite's `data_version` when `vectors` was last read from the file; a
    /// change means another connection committed, so the snapshot is reloaded.
    version: AtomicI64,
}

impl<E: Embedder> std::fmt::Debug for Index<E> {
    /// Names the model, never the data.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Index")
            .field("model", &self.embedder.id())
            .finish_non_exhaustive()
    }
}

impl<E: Embedder> Index<E> {
    /// Open or create the index at `path` for `embedder`'s vector space.
    ///
    /// # Errors
    ///
    /// [`RagError::ModelMismatch`] when the file was built by another model;
    /// [`RagError::Store`] when SQLite refuses. Passages load on the first call
    /// that needs them, under the limit set by [`Index::max_passages`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, RagError, StaticEmbedder};
    /// # fn run(embedder: StaticEmbedder) -> Result<(), RagError> {
    /// let index = Index::open("me.sqlite".as_ref(), embedder)?;
    /// # drop(index); Ok(()) }
    /// ```
    pub fn open(path: &Path, embedder: E) -> Result<Self, RagError> {
        let connection = lgwks_deps::sqlite::open(path).map_err(RagError::store)?;
        lgwks_deps::sqlite::migrate(&connection, 1, MIGRATIONS).map_err(RagError::store)?;
        connection
            .execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES ('model', ?1)",
                params![embedder.id()],
            )
            .map_err(RagError::store)?;
        let stored: String = connection
            .query_row("SELECT value FROM meta WHERE key = 'model'", [], |row| {
                row.get(0)
            })
            .map_err(RagError::store)?;
        if stored != embedder.id() {
            return refuse(RagError::ModelMismatch {
                stored,
                loaded: embedder.id().to_owned(),
            });
        }
        Ok(Self {
            embedder,
            store: Mutex::new(connection),
            max_passages: MAX_PASSAGES,
            vectors: Mutex::new(Arc::from(Vec::new())),
            // No data_version is negative, so the first call loads the rows.
            version: AtomicI64::new(i64::MIN),
        })
    }

    /// Hold at most `limit` passages (default and ceiling 2,000,000), so a
    /// small device bounds the index's memory and disk. A reload refuses a file
    /// another handle filled past this limit.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, RagError, StaticEmbedder};
    /// # fn run(embedder: StaticEmbedder) -> Result<(), RagError> {
    /// let index = Index::open("me.sqlite".as_ref(), embedder)?.max_passages(100_000);
    /// # drop(index); Ok(()) }
    /// ```
    #[must_use]
    pub fn max_passages(mut self, limit: usize) -> Self {
        self.max_passages = limit.clamp(1, MAX_PASSAGES);
        self
    }

    /// Index `doc`, replacing any earlier version under its id. Returns how
    /// many passages were stored: zero when the same content is already there.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] for an empty or oversized id, title or document, or when
    /// the index is full; [`RagError::Model`] or [`RagError::Store`] otherwise.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, StaticEmbedder};
    /// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// use lgwks_rag::Doc;
    /// let stored = index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
    /// assert_eq!(index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?, 0);
    /// # drop(stored);
    /// # Ok(()) }
    /// ```
    pub fn add(&self, doc: &Doc) -> Result<usize, RagError> {
        if doc.id.is_empty() || doc.id.len() > MAX_ID_BYTES {
            return refuse(RagError::input("document id must be 1 to 512 bytes"));
        }
        if doc.title.chars().count() > MAX_TITLE_CHARS {
            return refuse(RagError::input("a title is over 256 characters"));
        }
        if doc.title.len().saturating_add(doc.text.len()) > MAX_DOC_BYTES {
            return refuse(RagError::input("document is over 4 MiB"));
        }
        let hash = lgwks_std::hash::blake3(
            format!("{}\0{}\0{}", doc.title.len(), doc.title, doc.text).as_bytes(),
        )
        .to_hex();
        let held: Option<String> = self
            .store()?
            .query_row(
                "SELECT hash FROM docs WHERE id = ?1",
                params![doc.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(RagError::store)?;
        if held.as_deref() == Some(hash.as_str()) {
            return Ok(0);
        }
        let parts = passages(&doc.text, PASSAGE_CHARS, OVERLAP_CHARS);
        let contexts: Vec<String> = parts
            .iter()
            .map(|part| format!("{}\n{part}", doc.title))
            .collect();
        let vectors = self.vectors_of(&contexts.iter().map(String::as_str).collect::<Vec<_>>())?;

        let mut store = self.store()?;
        // IMMEDIATE takes the file's write lock now, so writers in other
        // processes queue here and the count below is the file's, not a
        // snapshot that may lag it.
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        self.refresh(&tx)?;
        let replaced = count(
            &tx,
            "SELECT COUNT(*) FROM chunks WHERE doc_id = ?1",
            params![doc.id],
        )?;
        let after = count(&tx, "SELECT COUNT(*) FROM chunks", [])?
            .saturating_sub(replaced)
            .saturating_add(parts.len());
        if after > self.max_passages {
            return refuse(RagError::input(format!(
                "the index holds its {}-passage limit",
                self.max_passages
            )));
        }
        tx.execute("DELETE FROM chunks WHERE doc_id = ?1", params![doc.id])
            .map_err(RagError::store)?;
        tx.execute(
            "INSERT INTO docs(id, title, hash) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, hash = excluded.hash",
            params![doc.id, doc.title, hash],
        )
        .map_err(RagError::store)?;
        let owner: Arc<str> = Arc::from(doc.id.as_str());
        let mut fresh = Vec::with_capacity(parts.len());
        {
            let mut insert = tx
                .prepare("INSERT INTO chunks(doc_id, ord, text, vector) VALUES (?1, ?2, ?3, ?4)")
                .map_err(RagError::store)?;
            for (ord, (part, vector)) in parts.iter().zip(vectors).enumerate() {
                let ord = i64::try_from(ord).map_err(RagError::store)?;
                insert
                    .execute(params![doc.id, ord, part, blob(&vector)])
                    .map_err(RagError::store)?;
                fresh.push(Arc::new(Row {
                    chunk: tx.last_insert_rowid(),
                    doc: Arc::clone(&owner),
                    vector,
                }));
            }
        }
        tx.commit().map_err(RagError::store)?;
        // Swapped while the store is still held, so two writers' snapshots
        // land in commit order.
        self.swap(|rows| {
            rows.iter()
                .filter(|row| *row.doc != *doc.id)
                .cloned()
                .chain(fresh)
                .collect()
        })?;
        drop(store);
        Ok(parts.len())
    }

    /// Remove the document under `id`. Returns whether it was there.
    ///
    /// # Errors
    ///
    /// [`RagError::Store`] when SQLite refuses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, StaticEmbedder};
    /// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// if index.remove("note-1")? {
    ///     println!("note-1 and its passages are gone");
    /// }
    /// # Ok(()) }
    /// ```
    pub fn remove(&self, id: &str) -> Result<bool, RagError> {
        let mut store = self.store()?;
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        self.refresh(&tx)?;
        tx.execute("DELETE FROM chunks WHERE doc_id = ?1", params![id])
            .map_err(RagError::store)?;
        let gone = tx
            .execute("DELETE FROM docs WHERE id = ?1", params![id])
            .map_err(RagError::store)?;
        tx.commit().map_err(RagError::store)?;
        if gone > 0 {
            self.swap(|rows| rows.iter().filter(|row| *row.doc != *id).cloned().collect())?;
        }
        drop(store);
        Ok(gone > 0)
    }

    /// The best passage of each of the `top` documents for `query`.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] when `top` is 0 or over 100, or the query is over
    /// 4,096 characters; [`RagError::Model`] or [`RagError::Store`] otherwise.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, StaticEmbedder};
    /// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// for hit in index.search("when does my plane go", 5)? {
    ///     println!("{} {} {:.3}: {}", hit.doc_id(), hit.title(), hit.score(), hit.passage());
    /// }
    /// # Ok(()) }
    /// ```
    pub fn search(&self, query: &str, top: usize) -> Result<Vec<Hit>, RagError> {
        if top == 0 || top > MAX_K {
            return refuse(RagError::input("top must be 1 to 100"));
        }
        if query.chars().count() > MAX_QUERY_CHARS {
            return refuse(RagError::input("query is over 4,096 characters"));
        }
        let pool = top.saturating_mul(4).max(64);
        let dense = self.dense(query, pool)?;
        let store = self.store()?;
        let lexical = lexical(&store, query, pool)?;
        let profile = load_profile(&store)?;

        let mut fused: BTreeMap<i64, f32> = BTreeMap::new();
        for list in [&lexical, &dense] {
            let mut place = RRF_K;
            for chunk in list {
                place += 1.0;
                *fused.entry(*chunk).or_insert(0.0) += place.recip();
            }
        }
        let mut detail = store
            .prepare(
                "SELECT c.doc_id, d.title, c.text, c.vector FROM chunks c
                 JOIN docs d ON d.id = c.doc_id WHERE c.rowid = ?1",
            )
            .map_err(RagError::store)?;
        let mut scored = Vec::with_capacity(fused.len());
        for (chunk, rrf) in fused {
            let found = detail
                .query_row(params![chunk], |row| {
                    let doc_id: String = row.get(0)?;
                    let title: String = row.get(1)?;
                    let passage: String = row.get(2)?;
                    let raw: Vec<u8> = row.get(3)?;
                    Ok((doc_id, title, passage, raw))
                })
                .optional()
                .map_err(RagError::store)?;
            if let Some((doc_id, title, passage, raw)) = found {
                let lift = PROFILE_WEIGHT * profile.affinity(&floats(&raw)?);
                scored.push(Hit {
                    doc_id,
                    title,
                    passage,
                    score: rrf + lift,
                });
            }
        }
        scored.sort_by(|left, right| right.score.total_cmp(&left.score));
        let mut seen = BTreeSet::new();
        Ok(scored
            .into_iter()
            .filter(|hit| seen.insert(hit.doc_id.clone()))
            .take(top)
            .collect())
    }

    /// Fold `text` (something the person opened, kept or searched) into the
    /// profile. Stays on the device.
    ///
    /// # Errors
    ///
    /// [`RagError::Model`] or [`RagError::Store`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, StaticEmbedder};
    /// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// // The person opened this result, so the profile leans toward it.
    /// index.learn("Flights to Lisbon leave at 9.")?;
    /// # Ok(()) }
    /// ```
    pub fn learn(&self, text: &str) -> Result<(), RagError> {
        let vector = self
            .vectors_of(&[text])?
            .into_iter()
            .next()
            .ok_or_else(|| RagError::model("the model returned no vector"))?;
        let mut store = self.store()?;
        // Read and write under the file's write lock: another process's learn
        // or import between them would otherwise be overwritten and lost.
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        let mut profile = load_profile(&tx)?;
        profile.observe(&vector)?;
        save_profile(&tx, &profile)?;
        tx.commit().map_err(RagError::store)
    }

    /// Reorder `items` (web results, feed entries) by the profile, on the
    /// device. The incoming order counts as a rank; without a profile the
    /// order is returned unchanged.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] for more than 1,000 items; [`RagError::Model`] or
    /// [`RagError::Store`] otherwise.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, StaticEmbedder};
    /// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// let web = vec!["Best pasta recipes", "Lisbon flight times"];
    /// let ordered = index.rank(web, |item| (*item).to_owned())?;
    /// assert_eq!(ordered.len(), 2);
    /// # Ok(()) }
    /// ```
    pub fn rank<T>(&self, items: Vec<T>, text: impl Fn(&T) -> String) -> Result<Vec<T>, RagError> {
        if items.len() > MAX_RANKED {
            return refuse(RagError::input("rank takes at most 1,000 items"));
        }
        let profile = {
            let store = self.store()?;
            load_profile(&store)?
        };
        if profile.is_empty() || items.len() < 2 {
            return Ok(items);
        }
        let texts: Vec<String> = items.iter().map(&text).collect();
        let vectors = self.vectors_of(&texts.iter().map(String::as_str).collect::<Vec<_>>())?;
        let mut place = RRF_K;
        let mut scored: Vec<(f32, T)> = items
            .into_iter()
            .zip(vectors)
            .map(|(item, vector)| {
                place += 1.0;
                (
                    place.recip() + PROFILE_WEIGHT * profile.affinity(&vector),
                    item,
                )
            })
            .collect();
        scored.sort_by(|left, right| right.0.total_cmp(&left.0));
        Ok(scored.into_iter().map(|(_score, item)| item).collect())
    }

    /// The profile sealed under `key`, for a sync server that must not read it.
    ///
    /// # Errors
    ///
    /// [`RagError::Store`] when the profile cannot be read or sealed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, SealKey, StaticEmbedder};
    /// # fn run(phone: &Index<StaticEmbedder>, laptop: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// let key = SealKey::generate()?;
    /// let blob = phone.export_profile(&key)?;
    /// laptop.import_profile(&blob, &key)?;
    /// # Ok(()) }
    /// ```
    pub fn export_profile(&self, key: &SealKey) -> Result<Vec<u8>, RagError> {
        let store = self.store()?;
        load_profile(&store)?.seal(key)
    }

    /// Replace the profile with one sealed by [`Index::export_profile`].
    ///
    /// # Errors
    ///
    /// [`RagError::Sealed`] when `blob` fails authentication under `key`;
    /// [`RagError::Stale`] when fewer events shaped it than the profile held,
    /// so a replayed older blob never overwrites what was learned since.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Index, SealKey, StaticEmbedder};
    /// # fn run(phone: &Index<StaticEmbedder>, laptop: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
    /// let key = SealKey::generate()?;
    /// let blob = phone.export_profile(&key)?;
    /// laptop.import_profile(&blob, &key)?;
    /// # Ok(()) }
    /// ```
    pub fn import_profile(&self, blob: &[u8], key: &SealKey) -> Result<(), RagError> {
        let offered = Profile::open(blob, key)?;
        let mut store = self.store()?;
        // Compare and write under the file's write lock, as `learn` does: a
        // learn between them would otherwise be overwritten and lost.
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        let held = load_profile(&tx)?;
        if offered.events() < held.events() {
            return refuse(RagError::Stale {
                held: held.events(),
                offered: offered.events(),
            });
        }
        save_profile(&tx, &offered)?;
        tx.commit().map_err(RagError::store)
    }

    /// Unit vectors of `texts`, checked against the model's declared width.
    fn vectors_of(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
        let mut vectors = self.embedder.embed(texts)?;
        if vectors.len() != texts.len() {
            return refuse(RagError::model(
                "the model returned the wrong number of vectors",
            ));
        }
        for vector in &mut vectors {
            if vector.len() != self.embedder.dim() {
                return refuse(RagError::model(
                    "the model returned a vector of the wrong width",
                ));
            }
            unit(vector);
        }
        Ok(vectors)
    }

    /// Passage rowids ranked by cosine with `query`, best first, positive only.
    fn dense(&self, query: &str, pool: usize) -> Result<Vec<i64>, RagError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let probe = self
            .vectors_of(&[query])?
            .into_iter()
            .next()
            .ok_or_else(|| RagError::model("the model returned no vector"))?;
        self.refresh(&*self.store()?)?;
        let rows = self.snapshot()?;
        let mut scored: Vec<(f32, i64)> = rows
            .iter()
            .filter_map(|row| {
                let dot: f32 = probe
                    .iter()
                    .zip(&row.vector)
                    .map(|(left, right)| left * right)
                    .sum();
                (dot > 0.0).then_some((dot, row.chunk))
            })
            .collect();
        if scored.len() > pool {
            scored.select_nth_unstable_by(pool, |left, right| right.0.total_cmp(&left.0));
            scored.truncate(pool);
        }
        scored.sort_by(|left, right| right.0.total_cmp(&left.0).then(left.1.cmp(&right.1)));
        Ok(scored.into_iter().map(|(_score, chunk)| chunk).collect())
    }

    /// The store, or a typed error when a panicking holder poisoned it.
    fn store(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, RagError> {
        self.store
            .lock()
            .map_err(|poisoned| RagError::store(format!("store lock poisoned: {poisoned}")))
    }

    /// The current dense snapshot.
    fn snapshot(&self) -> Result<Arc<[Arc<Row>]>, RagError> {
        self.vectors
            .lock()
            .map(|held| Arc::clone(&held))
            .map_err(|poisoned| RagError::store(format!("vector lock poisoned: {poisoned}")))
    }

    /// Reload the snapshot from `store` when another connection committed since
    /// it was read. Called with the store lock held, so it never races a write
    /// of this handle.
    fn refresh(&self, store: &rusqlite::Connection) -> Result<(), RagError> {
        let now = data_version(store)?;
        if now != self.version.load(Ordering::Acquire) {
            let rows = load_rows(store, self.embedder.dim(), self.max_passages)?;
            self.swap(|_stale| rows)?;
            self.version.store(now, Ordering::Release);
        }
        Ok(())
    }

    /// Replace the snapshot with `build` applied to the current one.
    fn swap(&self, build: impl FnOnce(&[Arc<Row>]) -> Vec<Arc<Row>>) -> Result<(), RagError> {
        let mut held = self
            .vectors
            .lock()
            .map_err(|poisoned| RagError::store(format!("vector lock poisoned: {poisoned}")))?;
        let next = build(&held);
        *held = Arc::from(next);
        Ok(())
    }
}
