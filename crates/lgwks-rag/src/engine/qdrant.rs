//! A Qdrant server over its REST API, through `lgwks_std::http`.
//!
//! One collection per model holds every tenant; custom sharding gives each
//! tenant its own shard, keyed by the tenant name, so a tenant's partial
//! snapshot carries only its own points (ADR 0126). A point is one passage:
//! a dense vector, a `bm25` sparse vector Qdrant computes from the text, and a
//! payload naming its document.

use std::collections::BTreeMap;
use std::time::Duration;

use lgwks_std::http::{Options, RedirectPolicy, Response};
use lgwks_std::json::{self, Deserialize, Value, json};

use crate::RagError;
use crate::error::refuse;

/// The BM25 model Qdrant runs on the server (Qdrant 1.15.3 and later).
const BM25: &str = "qdrant/bm25";

/// Qdrant's RRF constant for the paper's 60: Qdrant counts ranks from 0, so
/// its `k` is one more (qdrant.tech, "How to tune hybrid search").
const RRF_K: u32 = 61;

/// The least cosine a passage needs to enter the dense list: one pointing away
/// from the query, or sharing nothing with it, never ranks.
const DENSE_FLOOR: f32 = 1e-6;

/// Bytes a Qdrant reply may hold: a full pool of 512-wide vectors and text.
const MAX_REPLY_BYTES: usize = 67_108_864;

/// Points sent in one upsert, bounding one request body.
const UPSERT_BATCH: usize = 256;

/// Points one scroll page reads.
const SCROLL_PAGE: usize = 1_024;

/// Scroll pages one document may take: its passages are bounded by the 4 MiB
/// document limit, far under this many pages.
const MAX_SCROLL_PAGES: usize = 4_096;

/// The Qdrant server one tenant's passages live on.
pub(crate) struct Qdrant {
    /// The checked base URL, no trailing slash.
    base: String,
    /// The `api-key` header value, read once; never printed.
    key: Option<String>,
    /// The tenant: its shard key and its only scope.
    tenant: String,
    /// The collection, named for the model once one binds.
    collection: String,
}

impl std::fmt::Debug for Qdrant {
    /// The server, tenant and collection; never the key.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Qdrant")
            .field("base", &self.base)
            .field("tenant", &self.tenant)
            .field("collection", &self.collection)
            .field("keyed", &self.key.is_some())
            .finish()
    }
}

/// One passage as stored: its point id, text and vector.
pub(crate) struct Passage<'text> {
    /// The point id, stable for the same document, content and position.
    pub(crate) id: String,
    /// Where it sits in its document.
    pub(crate) ord: usize,
    /// The passage text, which Qdrant also turns into BM25.
    pub(crate) text: &'text str,
    /// Its unit-length dense vector.
    pub(crate) vector: Vec<f32>,
}

/// One passage a query found, as Qdrant's query reply carries it.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
pub(crate) struct Found {
    /// The document, its title and the passage text.
    pub(crate) payload: Payload,
    /// Its dense vector, for the profile's rerank.
    pub(crate) vector: Vectors,
    /// Qdrant's fused RRF score.
    pub(crate) score: f32,
}

/// The payload fields a query asks for.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
pub(crate) struct Payload {
    /// The document the passage belongs to.
    pub(crate) doc: String,
    /// That document's title.
    pub(crate) title: String,
    /// The passage text.
    pub(crate) text: String,
}

/// The named vectors a query asks for.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
pub(crate) struct Vectors {
    /// The dense vector.
    pub(crate) dense: Vec<f32>,
}

/// A query reply: `{"result": {"points": [...]}}`.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct QueryReply {
    /// The result object.
    result: QueryResult,
}

/// The points of a query reply.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct QueryResult {
    /// Best first.
    points: Vec<Found>,
}

impl Qdrant {
    /// A client for `tenant` on the server at `base`, before a model binds.
    pub(crate) const fn new(base: String, key: Option<String>, tenant: String) -> Self {
        Self {
            base,
            key,
            tenant,
            collection: String::new(),
        }
    }

    /// The tenant this client reads and writes.
    pub(crate) fn tenant(&self) -> &str {
        &self.tenant
    }

    /// Bind the collection for `model` with `dim`-wide vectors, creating it,
    /// its document index and this tenant's shard when they are missing. A
    /// collection of another width is refused.
    pub(crate) fn bind(&mut self, model: &str, dim: usize) -> Result<(), RagError> {
        // The readable part is lossy and cut, so the digest of the exact id is
        // what keeps `a/b` and `a_b` in two collections.
        let name: String = model
            .chars()
            .take(64)
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let digest = lgwks_std::hash::blake3(model.as_bytes()).to_hex();
        let tag = digest
            .get(..16)
            .ok_or_else(|| RagError::store("a short digest"))?;
        self.collection = format!("lgwks_rag_{name}_{tag}");
        let path = format!("/collections/{}", self.collection);
        if !self.exists()? {
            let created = self.send(
                Verb::Put,
                &path,
                &json!({
                    "vectors": {"dense": {"size": dim, "distance": "Cosine"}},
                    "sparse_vectors": {"bm25": {"modifier": "idf"}},
                    "sharding_method": "custom",
                    "shard_number": 1,
                }),
            );
            // Another opener may have created it first; only a missing one is an error.
            if let Err(error) = created
                && !self.exists()?
            {
                return refuse(error);
            }
        }
        let held = self.call(Verb::Get, &path, None)?;
        let width = held
            .get("config")
            .and_then(|config| config.get("params"))
            .and_then(|params| params.get("vectors"))
            .and_then(|vectors| vectors.get("dense"))
            .and_then(|dense| dense.get("size"))
            .and_then(Value::as_u64);
        if width != u64::try_from(dim).ok() {
            return refuse(RagError::ModelMismatch {
                stored: format!("{} with dense width {width:?}", self.collection),
                loaded: format!("{model} with dense width {dim}"),
            });
        }
        for field in ["doc", "hash"] {
            self.send(
                Verb::Put,
                &format!("{path}/index?wait=true"),
                &json!({"field_name": field, "field_schema": "keyword"}),
            )?;
        }
        if !self.has_shard()? {
            let created = self.send(
                Verb::Put,
                &format!("{path}/shards"),
                &json!({"shard_key": self.tenant}),
            );
            if let Err(error) = created
                && !self.has_shard()?
            {
                return refuse(error);
            }
        }
        Ok(())
    }

    /// Each content hash `doc`'s passages carry, with how many carry it. One
    /// hash whose count is the whole document is a finished version; more
    /// than one is a replace that has not finished, or two writers at once.
    pub(crate) fn versions(&self, doc: &str) -> Result<BTreeMap<String, usize>, RagError> {
        let mut held: BTreeMap<String, usize> = BTreeMap::new();
        let mut offset = Value::Null;
        for _page in 0..MAX_SCROLL_PAGES {
            let page = self.post(
                "points/scroll",
                &json!({
                    "shard_key": self.tenant,
                    "filter": {"must": [{"key": "doc", "match": {"value": doc}}]},
                    "limit": SCROLL_PAGE,
                    "offset": offset,
                    "with_payload": ["hash"],
                    "with_vector": false,
                }),
            )?;
            let points = page
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| RagError::store("qdrant's scroll reply has no points"))?;
            for point in points {
                let hash = point
                    .get("payload")
                    .and_then(|payload| payload.get("hash"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| RagError::store("a stored passage has no hash"))?;
                let count = held.entry(hash.to_owned()).or_insert(0);
                *count = count.saturating_add(1);
            }
            offset = match page.get("next_page_offset") {
                Some(next) if !next.is_null() => next.clone(),
                Some(_) | None => return Ok(held),
            };
        }
        refuse(RagError::store(format!(
            "document {doc} spans more than {MAX_SCROLL_PAGES} scroll pages"
        )))
    }

    /// How many passages this tenant holds, or `doc` holds when named.
    pub(crate) fn count(&self, doc: Option<&str>) -> Result<usize, RagError> {
        let body = match doc {
            Some(doc) => json!({
                "shard_key": self.tenant,
                "exact": true,
                "filter": {"must": [{"key": "doc", "match": {"value": doc}}]},
            }),
            None => json!({"shard_key": self.tenant, "exact": true}),
        };
        let counted = self.post("points/count", &body)?;
        let count = counted
            .get("count")
            .and_then(Value::as_u64)
            .ok_or_else(|| RagError::store("qdrant's count reply has no count"))?;
        usize::try_from(count).map_err(RagError::store)
    }

    /// Store `passages` of `doc` under `hash`, then drop the versions in
    /// `stale`, read before the upsert. Only those: a writer on another device
    /// may have stored its own version meanwhile, and both stay, folded to one
    /// document by a search, until the next add replaces them. Upsert first: a
    /// crash between the two also leaves both, never none.
    pub(crate) fn replace(
        &self,
        doc: &str,
        title: &str,
        hash: &str,
        stale: &[&str],
        passages: &[Passage<'_>],
    ) -> Result<(), RagError> {
        let path = format!("/collections/{}/points?wait=true", self.collection);
        for batch in passages.chunks(UPSERT_BATCH) {
            let points: Vec<Value> = batch
                .iter()
                .map(|passage| {
                    json!({
                        "id": passage.id,
                        "vector": {
                            "dense": passage.vector,
                            "bm25": {"text": passage.text, "model": BM25},
                        },
                        "payload": {
                            "doc": doc,
                            "title": title,
                            "text": passage.text,
                            "ord": passage.ord,
                            "hash": hash,
                        },
                    })
                })
                .collect();
            self.send(
                Verb::Put,
                &path,
                &json!({"shard_key": self.tenant, "points": points}),
            )?;
        }
        if stale.is_empty() {
            return Ok(());
        }
        self.post(
            "points/delete?wait=true",
            &json!({
                "shard_key": self.tenant,
                "filter": {
                    "must": [
                        {"key": "doc", "match": {"value": doc}},
                        {"key": "hash", "match": {"any": stale}},
                    ],
                },
            }),
        )
        .map(|_deleted| ())
    }

    /// Delete every passage of `doc`.
    pub(crate) fn remove(&self, doc: &str) -> Result<(), RagError> {
        self.post(
            "points/delete?wait=true",
            &json!({
                "shard_key": self.tenant,
                "filter": {"must": [{"key": "doc", "match": {"value": doc}}]},
            }),
        )
        .map(|_deleted| ())
    }

    /// The best `pool` passages for `text` and its vector `probe`: a dense
    /// prefetch and a BM25 prefetch fused by RRF, or the dense list alone when
    /// `text` holds no word.
    pub(crate) fn search(
        &self,
        text: &str,
        probe: &[f32],
        pool: usize,
    ) -> Result<Vec<Found>, RagError> {
        let fetch = ["doc", "title", "text"];
        let body = if text.chars().any(char::is_alphanumeric) {
            json!({
                "shard_key": self.tenant,
                "prefetch": [
                    {"query": probe, "using": "dense", "limit": pool, "score_threshold": DENSE_FLOOR},
                    {"query": {"text": text, "model": BM25}, "using": "bm25", "limit": pool},
                ],
                "query": {"rrf": {"k": RRF_K}},
                "limit": pool,
                "with_payload": fetch,
                "with_vector": ["dense"],
            })
        } else {
            json!({
                "shard_key": self.tenant,
                "query": probe,
                "using": "dense",
                "limit": pool,
                "score_threshold": DENSE_FLOOR,
                "with_payload": fetch,
                "with_vector": ["dense"],
            })
        };
        let path = format!("/collections/{}/points/query", self.collection);
        let response = self.exchange(Verb::Post, &path, Some(&body))?;
        let reply: QueryReply = json::from_slice(response.body())
            .map_err(|error| RagError::store(format!("{path}: {error}")))?;
        Ok(reply.result.points)
    }

    /// Whether the collection exists.
    fn exists(&self) -> Result<bool, RagError> {
        let path = format!("/collections/{}/exists", self.collection);
        self.call(Verb::Get, &path, None)?
            .get("exists")
            .and_then(Value::as_bool)
            .ok_or_else(|| RagError::store("qdrant's exists reply has no answer"))
    }

    /// Whether this tenant's shard key exists on the collection.
    fn has_shard(&self) -> Result<bool, RagError> {
        let path = format!("/collections/{}/cluster", self.collection);
        let cluster = self.call(Verb::Get, &path, None)?;
        let keyed = |list: &str| {
            cluster
                .get(list)
                .and_then(Value::as_array)
                .is_some_and(|shards| {
                    shards.iter().any(|shard| {
                        shard.get("shard_key").and_then(Value::as_str) == Some(self.tenant.as_str())
                    })
                })
        };
        Ok(keyed("local_shards") || keyed("remote_shards"))
    }

    /// POST `body` to `tail` under the collection.
    fn post(&self, tail: &str, body: &Value) -> Result<Value, RagError> {
        let path = format!("/collections/{}/{tail}", self.collection);
        self.call(Verb::Post, &path, Some(body))
    }

    /// Send `body` and keep only whether it was accepted.
    fn send(&self, verb: Verb, path: &str, body: &Value) -> Result<(), RagError> {
        self.exchange(verb, path, Some(body)).map(|_response| ())
    }

    /// One call and the `result` of its reply.
    fn call(&self, verb: Verb, path: &str, body: Option<&Value>) -> Result<Value, RagError> {
        let response = self.exchange(verb, path, body)?;
        let root: Value = json::from_slice(response.body())
            .map_err(|error| RagError::store(format!("{path}: {error}")))?;
        root.get("result")
            .cloned()
            .ok_or_else(|| RagError::store(format!("{path}: qdrant's reply has no result")))
    }

    /// One call: a 2xx reply, or a typed refusal naming the path and status
    /// with Qdrant's own error text, never the key or the body.
    fn exchange(&self, verb: Verb, path: &str, body: Option<&Value>) -> Result<Response, RagError> {
        let url = format!("{}{path}", self.base);
        let mut options = Options::default()
            .user_agent("lgwks_rag")
            .timeout(Duration::from_secs(30))
            .deadline(Duration::from_secs(120))
            .max_body_bytes(MAX_REPLY_BYTES)
            .redirect_policy(RedirectPolicy::NoFollow)
            .header("accept", "application/json");
        if let Some(ref key) = self.key {
            options = options.header("api-key", key.as_str());
        }
        let encoded = match body {
            Some(value) => Some(json::to_vec(value).map_err(RagError::store)?),
            None => None,
        };
        let sent = match (verb, encoded) {
            (Verb::Get, _) => lgwks_std::http::get_with(&url, &options),
            (Verb::Post, Some(bytes)) => {
                lgwks_std::http::post_with(&url, "application/json", &bytes, &options)
            }
            (Verb::Put, Some(bytes)) => {
                lgwks_std::http::put_with(&url, "application/json", &bytes, &options)
            }
            (Verb::Post | Verb::Put, None) => {
                return refuse(RagError::store("a write to qdrant needs a body"));
            }
        };
        let response = sent.map_err(|error| RagError::store(format!("{path}: {error}")))?;
        if (200..=299).contains(&response.status()) {
            return Ok(response);
        }
        let said = match json::from_slice::<Value>(response.body()) {
            Ok(root) => match root
                .get("status")
                .and_then(|status| status.get("error"))
                .and_then(Value::as_str)
            {
                Some(text) => text.chars().take(512).collect(),
                None => String::from("no error text"),
            },
            Err(error) => format!("no JSON: {error}"),
        };
        refuse(RagError::store(format!(
            "{path}: qdrant answered {}: {said}",
            response.status()
        )))
    }
}

/// The verbs Qdrant's REST API uses here.
#[derive(Clone, Copy)]
enum Verb {
    /// A read.
    Get,
    /// A search or a filtered write.
    Post,
    /// A create or an upsert.
    Put,
}
