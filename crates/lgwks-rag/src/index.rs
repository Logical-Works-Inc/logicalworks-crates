//! The index: chunking, embedding and the profile's rerank on this side, the
//! engine's storage and hybrid retrieval on the other (ADR 0126).
//!
//! One device file holds the model the index was built with and the private
//! profile. Passages live in the engine. Embedding runs before any lock is
//! taken, so a slow model never blocks another handle.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use lgwks_deps::storefront::rusqlite::{self, TransactionBehavior, params};

use crate::embed::{Embedder, unit};
use crate::engine::{Engine, Passage, Qdrant};
use crate::error::refuse;
use crate::profile::{Profile, SealKey};
use crate::{RagError, passages};

pub use doc::{Doc, Hit};
#[cfg(test)]
pub(crate) use store::MIGRATIONS;
#[cfg(test)]
pub(crate) use store::profile_events;
use store::{CARRIED, FRESH, load_profile, save_profile};

/// What a caller hands the index and what a search hands back.
mod doc;
/// The device file: the model record and the profile row.
mod store;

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

/// The most passages one tenant holds.
const MAX_PASSAGES: usize = 2_000_000;

/// The most items [`Index::rank`] reorders in one call.
const MAX_RANKED: usize = 1_000;

/// The RRF constant from Cormack, Clarke and Buettcher (SIGIR 2009).
const RRF_K: f32 = 60.0;

/// How far a perfect profile match can lift a result: 0.6 of the RRF score of
/// a first place, so interest reorders neighbours without burying relevance.
const PROFILE_WEIGHT: f32 = 0.01;

/// A person's searchable data: passages in an engine, the profile on the device.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Engine, Index, StaticEmbedder};
/// # fn run() -> Result<(), lgwks_rag::RagError> {
/// let embedder = StaticEmbedder::load("models/potion-retrieval-32M".as_ref())?;
/// let engine = Engine::from_env("alice")?;
/// let index = Index::open("me.sqlite".as_ref(), engine, embedder)?.max_passages(100_000);
/// # drop(index); Ok(()) }
/// ```
pub struct Index<E> {
    /// Turns passages and queries into vectors.
    embedder: E,
    /// Stores and retrieves this tenant's passages.
    engine: Qdrant,
    /// The device file: the model record and the profile.
    store: Mutex<rusqlite::Connection>,
    /// The most passages this index holds; at most [`MAX_PASSAGES`].
    max_passages: usize,
}

impl<E: Embedder> std::fmt::Debug for Index<E> {
    /// Names the model and the engine, never the data.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Index")
            .field("model", &self.embedder.id())
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

impl<E: Embedder> Index<E> {
    /// Open the index whose device file is at `path`, storing passages in
    /// `engine`, in `embedder`'s vector space.
    ///
    /// # Errors
    ///
    /// [`RagError::ModelMismatch`] when the file or the engine's collection was
    /// built by another model; [`RagError::TenantMismatch`] when the file was
    /// opened for another tenant; [`RagError::Store`] when SQLite or the engine
    /// refuses, or the file is newer than this build reads.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Engine, Index, RagError, StaticEmbedder};
    /// # fn run(embedder: StaticEmbedder) -> Result<(), RagError> {
    /// let index = Index::open("me.sqlite".as_ref(), Engine::from_env("alice")?, embedder)?;
    /// # drop(index); Ok(()) }
    /// ```
    pub fn open(path: &Path, engine: Engine, embedder: E) -> Result<Self, RagError> {
        let mut connection = lgwks_deps::sqlite::open(path).map_err(RagError::store)?;
        prepare(&mut connection)?;
        let claim = |key: &str, value: &str| -> Result<String, RagError> {
            connection
                .execute(
                    "INSERT OR IGNORE INTO meta(key, value) VALUES (?1, ?2)",
                    params![key, value],
                )
                .and_then(|_inserted| {
                    connection.query_row(
                        "SELECT value FROM meta WHERE key = ?1",
                        params![key],
                        |row| row.get(0),
                    )
                })
                .map_err(RagError::store)
        };
        let stored = claim("model", embedder.id())?;
        if stored != embedder.id() {
            return refuse(RagError::ModelMismatch {
                stored,
                loaded: embedder.id().to_owned(),
            });
        }
        let owner = claim("tenant", engine.tenant())?;
        if owner != engine.tenant() {
            return refuse(RagError::TenantMismatch {
                stored: owner,
                loaded: engine.tenant().to_owned(),
            });
        }
        let mut server = engine.server;
        server.bind(embedder.id(), embedder.dim())?;
        carry(&mut connection, &server, embedder.dim())?;
        Ok(Self {
            embedder,
            engine: server,
            store: Mutex::new(connection),
            max_passages: MAX_PASSAGES,
        })
    }

    /// Hold at most `limit` passages (default and ceiling 2,000,000), so a
    /// tenant's share of the engine stays bounded.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Engine, Index, RagError, StaticEmbedder};
    /// # fn run(embedder: StaticEmbedder, engine: Engine) -> Result<(), RagError> {
    /// let index = Index::open("me.sqlite".as_ref(), engine, embedder)?.max_passages(100_000);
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
        let parts = passages(&doc.text, PASSAGE_CHARS, OVERLAP_CHARS);
        if finished(&self.engine.versions(&doc.id)?, &hash, parts.len()) {
            return Ok(0);
        }
        let contexts: Vec<String> = parts
            .iter()
            .map(|part| format!("{}\n{part}", doc.title))
            .collect();
        let vectors = self.vectors_of(&contexts.iter().map(String::as_str).collect::<Vec<_>>())?;
        let stored: Vec<Passage<'_>> = parts
            .iter()
            .zip(vectors)
            .enumerate()
            .map(|(ord, (text, vector))| Passage {
                id: point_id(self.engine.tenant(), &doc.id, &hash, ord),
                ord,
                text,
                vector,
            })
            .collect();

        let mut store = self.store()?;
        // IMMEDIATE takes the device file's write lock, so handles sharing the
        // file count and write one at a time against one limit.
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        // Read again under the lock: these are the versions this add replaces.
        let held = self.engine.versions(&doc.id)?;
        let stale: Vec<&str> = held
            .keys()
            .map(String::as_str)
            .filter(|version| *version != hash.as_str())
            .collect();
        let after = self
            .engine
            .count(None)?
            .saturating_sub(held.values().sum())
            .saturating_add(parts.len());
        if after > self.max_passages {
            return refuse(RagError::input(format!(
                "the index holds its {}-passage limit",
                self.max_passages
            )));
        }
        self.engine
            .replace(&doc.id, &doc.title, &hash, &stale, &stored)?;
        tx.commit().map_err(RagError::store)?;
        drop(store);
        Ok(parts.len())
    }

    /// Remove the document under `id`. Returns whether it was there.
    ///
    /// # Errors
    ///
    /// [`RagError::Store`] when the engine refuses.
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
        // The write lock `add` holds, so a remove never lands between the
        // batches of an add and leaves half a document.
        let tx = store
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(RagError::store)?;
        let held = self.engine.count(Some(id))?;
        if held > 0 {
            self.engine.remove(id)?;
        }
        tx.commit().map_err(RagError::store)?;
        Ok(held > 0)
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
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let probe = self
            .vectors_of(&[query])?
            .into_iter()
            .next()
            .ok_or_else(|| RagError::model("the model returned no vector"))?;
        let pool = top.saturating_mul(4).max(64);
        let found = self.engine.search(query, &probe, pool)?;
        let profile = {
            let store = self.store()?;
            load_profile(&store)?
        };
        let mut scored: Vec<Hit> = found
            .into_iter()
            .map(|passage| Hit {
                score: passage.score + PROFILE_WEIGHT * profile.affinity(&passage.vector.dense),
                doc_id: passage.payload.doc,
                title: passage.payload.title,
                passage: passage.payload.text,
            })
            .collect();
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

    /// The device file, or a typed error when a panicking holder poisoned it.
    fn store(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, RagError> {
        self.store
            .lock()
            .map_err(|poisoned| RagError::store(format!("store lock poisoned: {poisoned}")))
    }
}

/// Whether `held`, a document's versions, is exactly the finished version
/// `hash` of `parts` passages: anything else, a half-written replace or two
/// writers' versions, is written again.
fn finished(held: &BTreeMap<String, usize>, hash: &str, parts: usize) -> bool {
    held.len() == 1 && held.get(hash) == Some(&parts)
}

/// The device file's write lock, as an IMMEDIATE transaction, and the
/// schema version read under it.
fn locked(
    connection: &mut rusqlite::Connection,
) -> Result<(rusqlite::Transaction<'_>, u32), RagError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(RagError::store)?;
    let version = tx
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(RagError::store)?;
    Ok((tx, version))
}

/// Bring the device file to a schema this build reads, under its write lock so
/// two first openers create it once: a new file is made at version 2, a 0.1
/// file is left for `carry`, and a file a newer build wrote is refused.
fn prepare(connection: &mut rusqlite::Connection) -> Result<(), RagError> {
    let (tx, version) = locked(connection)?;
    match version {
        0 => {
            tx.execute_batch(FRESH).map_err(RagError::store)?;
            tx.pragma_update(None, "user_version", 2)
                .map_err(RagError::store)?;
            tx.commit().map_err(RagError::store)
        }
        1 | 2 => Ok(()),
        newer => refuse(RagError::store(format!(
            "the device file is at version {newer}, newer than this build reads"
        ))),
    }
}

/// Move a 0.1 file's documents into the engine, then drop its passage tables
/// and mark it version 2, under one write lock: a second opener waits, then
/// finds the file carried. A refused carry rolls back and leaves a 0.1 file. The
/// vectors are the file's own, from the same model; no engine version is
/// deleted, since another device may have written a newer one, and the next
/// add of the document folds them.
fn carry(
    connection: &mut rusqlite::Connection,
    engine: &Qdrant,
    dim: usize,
) -> Result<(), RagError> {
    let (tx, version) = locked(connection)?;
    if version >= 2 {
        return Ok(());
    }
    let docs: Vec<(String, String, String)> = tx
        .prepare("SELECT id, title, hash FROM docs ORDER BY id")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        })
        .map_err(RagError::store)?;
    let mut chunks = tx
        .prepare("SELECT ord, text, vector FROM chunks WHERE doc_id = ?1 ORDER BY ord")
        .map_err(RagError::store)?;
    let documents = docs.len();
    for (doc, title, hash) in docs {
        let rows: Vec<(i64, String, Vec<u8>)> = chunks
            .query_map(params![doc], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .and_then(Iterator::collect)
            .map_err(RagError::store)?;
        let mut stored = Vec::with_capacity(rows.len());
        for &(ord, ref text, ref raw) in &rows {
            let ord = usize::try_from(ord).map_err(RagError::store)?;
            let vector = crate::embed::le_floats(raw)
                .filter(|vector| vector.len() == dim)
                .ok_or_else(|| {
                    RagError::store(format!("document {doc} holds a vector of another width"))
                })?;
            stored.push(Passage {
                id: point_id(engine.tenant(), &doc, &hash, ord),
                ord,
                text,
                vector,
            });
        }
        engine.replace(&doc, &title, &hash, &[], &stored)?;
    }
    drop(chunks);
    tx.execute_batch(CARRIED).map_err(RagError::store)?;
    tx.pragma_update(None, "user_version", 2)
        .map_err(RagError::store)?;
    tx.commit().map_err(RagError::store)?;
    if documents > 0 {
        lgwks_std::trace::info!(
            documents,
            "lgwks_rag: a 0.1 file's documents moved into the engine"
        );
    }
    Ok(())
}

/// A point id for passage `ord` of `doc` at content `hash` in `tenant`: a
/// UUID-shaped BLAKE3 prefix, so a retried upsert lands on the same point and
/// a new version never overwrites the old one before it is complete.
fn point_id(tenant: &str, doc: &str, hash: &str, ord: usize) -> String {
    let digest =
        lgwks_std::hash::blake3(format!("{tenant}\0{doc}\0{hash}\0{ord}").as_bytes()).to_hex();
    let hex = digest.as_str();
    [(0, 8), (8, 12), (12, 16), (16, 20), (20, 32)]
        .iter()
        .filter_map(|&(from, to)| hex.get(from..to))
        .collect::<Vec<_>>()
        .join("-")
}
