//! A loopback double of the Qdrant REST calls `lgwks_rag` makes, so the
//! simulations run the index's real HTTP path with no server to install.
//!
//! It is a test fixture, declared as one: dense search is an exact cosine
//! ranking, the BM25 prefetch ranks passages by how many distinct query words
//! they hold, and fusion is Qdrant's RRF formula, 1/(k + rank) with ranks from
//! 0. The hosted job of #1329 runs the same calls against a real Qdrant.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use lgwks_std::json::{self, Deserialize, Value, json};

/// A refusal: the HTTP status line and Qdrant's error text.
type Refusal = (&'static str, String);

/// One stored point.
struct Point {
    /// Its dense vector.
    dense: Vec<f32>,
    /// The words its BM25 vector came from, lowercased.
    words: BTreeSet<String>,
    /// Its payload, as sent.
    payload: Value,
}

/// One collection: its width, and each shard key's points by id.
struct Collection {
    /// The dense width.
    dim: u64,
    /// Each shard key's points, by point id.
    shards: BTreeMap<String, BTreeMap<String, Point>>,
}

/// Every collection, by name.
type State = Arc<Mutex<BTreeMap<String, Collection>>>;

/// What a test makes the double do, and what it saw.
#[derive(Default)]
pub(crate) struct Faults {
    /// When set, every request is answered with this status line.
    pub(crate) status: Option<&'static str>,
    /// When set, only requests whose path holds it get `status`.
    pub(crate) only: Option<&'static str>,
    /// When set, the next `exists` check answers "absent", as it would to an
    /// opener racing another.
    pub(crate) hide_collection: bool,
    /// When set, the next `cluster` check names no shard, the same way.
    pub(crate) hide_shard: bool,
    /// The `api-key` header of every request, in order.
    pub(crate) keys: Vec<Option<String>>,
    /// How the points routes answer while set.
    pub(crate) shape: Shape,
    /// A device file to test, on each points delete, for a held write lock.
    pub(crate) lock_probe: Option<std::path::PathBuf>,
    /// For each probed delete, whether the file's write lock was held.
    pub(crate) locked: Vec<bool>,
}

/// Whether another connection holds `device`'s write lock: a writer that
/// asks for it with no wait finds it busy.
fn write_lock_held(device: &std::path::Path) -> std::io::Result<bool> {
    use lgwks_deps::storefront::rusqlite::{Connection, Error, ErrorCode};
    let connection = Connection::open(device).map_err(std::io::Error::other)?;
    connection
        .busy_timeout(std::time::Duration::ZERO)
        .map_err(std::io::Error::other)?;
    match connection.execute_batch("BEGIN IMMEDIATE; ROLLBACK;") {
        Ok(()) => Ok(false),
        Err(Error::SqliteFailure(failure, _)) if failure.code == ErrorCode::DatabaseBusy => {
            Ok(true)
        }
        Err(error) => Err(std::io::Error::other(error)),
    }
}

/// How the points routes answer: the shapes a real server may take that a
/// client must still handle.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shape {
    /// The most points one scroll page returns, below what the client asked.
    pub(crate) page_cap: Option<usize>,
    /// A scroll that always names a next page and never ends.
    pub(crate) endless_scroll: bool,
    /// An upsert that stores only its first point, then fails, as a server
    /// dying mid-batch would.
    pub(crate) cut_upsert: bool,
}

/// `PUT /collections/{name}`: only the dense width matters here.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Create {
    /// The named dense vector.
    vectors: CreateVectors,
}

/// The vectors of a create.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct CreateVectors {
    /// The dense vector's parameters.
    dense: CreateDense,
}

/// The dense vector's width.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct CreateDense {
    /// Its width.
    size: u64,
}

/// `PUT /collections/{name}/points`.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Upsert {
    /// The points.
    points: Vec<PointIn>,
}

/// One upserted point.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct PointIn {
    /// Its id.
    id: String,
    /// Its named vectors.
    vector: VectorsIn,
    /// Its payload.
    payload: Value,
}

/// The named vectors of an upserted point.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct VectorsIn {
    /// The dense vector.
    dense: Vec<f32>,
    /// The text Qdrant would turn into BM25.
    bm25: Document,
}

/// A server-side inference document.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Document {
    /// Its text.
    text: String,
}

/// `POST .../points/query`.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Query {
    /// The prefetches to fuse, when there are any.
    prefetch: Option<Vec<Prefetch>>,
    /// A dense vector, or the fusion over the prefetches.
    query: Scoring,
    /// The most points returned.
    limit: usize,
    /// The least score a point needs to be returned.
    score_threshold: Option<f32>,
}

/// One prefetch.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Prefetch {
    /// A dense vector or a BM25 document.
    query: Scoring,
    /// The most points it passes to the fusion.
    limit: usize,
    /// The least score a point needs to pass.
    score_threshold: Option<f32>,
}

/// What a query or prefetch scores by.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde", untagged)]
enum Scoring {
    /// Cosine against this vector.
    Dense(Vec<f32>),
    /// BM25 over this document's words.
    Text(Document),
    /// RRF over the prefetches.
    Rrf {
        /// Its constant.
        rrf: RrfParameters,
    },
}

impl Scoring {
    /// The fusion's parameters, when this scores by RRF.
    fn rrf(&self) -> Option<&RrfParameters> {
        match *self {
            Self::Rrf { ref rrf } => Some(rrf),
            Self::Dense(_) | Self::Text(_) => None,
        }
    }
}

/// RRF's constant.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct RrfParameters {
    /// `k` in 1/(k + rank).
    #[serde(rename = "k")]
    offset: f32,
}

/// A running double; dropping it stops and joins its thread.
pub(crate) struct FakeQdrant {
    /// Its base URL.
    url: String,
    /// Its socket address, to wake the accept on drop.
    address: std::net::SocketAddr,
    /// Set when it should stop.
    stop: Arc<AtomicBool>,
    /// The serving thread.
    thread: Option<thread::JoinHandle<std::io::Result<()>>>,
    /// What the test makes it do, and what it saw.
    pub(crate) faults: Arc<Mutex<Faults>>,
}

impl FakeQdrant {
    /// Start one double on a free loopback port.
    pub(crate) fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let state: State = Arc::default();
        let faults: Arc<Mutex<Faults>> = Arc::default();
        let stopping = Arc::clone(&stop);
        let seen = Arc::clone(&faults);
        let thread = thread::Builder::new()
            .name("lgwks-rag-fake-qdrant".to_owned())
            .spawn(move || -> std::io::Result<()> {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    serve(&mut stream?, &state, &seen)?;
                }
                Ok(())
            })?;
        Ok(Self {
            url: format!("http://{address}"),
            address,
            stop,
            thread: Some(thread),
            faults,
        })
    }

    /// Its base URL.
    pub(crate) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for FakeQdrant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // One connection wakes the accept so the thread sees the stop.
        let woke = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let joined = thread.join();
            if !std::thread::panicking() {
                let cleared = self.faults.lock().map(|faults| {
                    faults.status.is_none()
                        && faults.shape.page_cap.is_none()
                        && !faults.shape.endless_scroll
                        && !faults.shape.cut_upsert
                });
                assert!(
                    matches!(cleared, Ok(true)),
                    "a test left a fault set on the fake qdrant"
                );
                assert!(woke.is_ok(), "the fake qdrant could not be woken: {woke:?}");
                assert!(
                    matches!(joined, Ok(Ok(()))),
                    "the fake qdrant failed: {joined:?}"
                );
            }
        }
    }
}

/// The first `read` bytes of `buffer`.
fn filled(buffer: &[u8], read: usize) -> std::io::Result<&[u8]> {
    buffer
        .get(..read)
        .ok_or_else(|| std::io::Error::other("a read is never longer than its buffer"))
}

/// Read one request from `stream`, answer it, and close. A connection that
/// closes before a request (the drop's wake-up) is answered with nothing.
fn serve(stream: &mut TcpStream, state: &State, faults: &Mutex<Faults>) -> std::io::Result<()> {
    let mut received = Vec::new();
    let mut buffer = vec![0_u8; 65_536];
    let split = loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        received.extend_from_slice(filled(&buffer, read)?);
        if let Some(at) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break at.saturating_add(4);
        }
    };
    let (head, rest) = received.split_at(split);
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    let length = match head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
    {
        Some(value) => value
            .trim()
            .parse::<usize>()
            .map_err(std::io::Error::other)?,
        None => 0,
    };
    let mut body = rest.to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            lgwks_std::trace::debug!("fake qdrant: the body ended early");
            return Err(std::io::Error::other("the body ended early"));
        }
        body.extend_from_slice(filled(&buffer, read)?);
    }
    let mut words = head.split_whitespace();
    let (Some(verb), Some(target)) = (words.next(), words.next()) else {
        lgwks_std::trace::debug!("fake qdrant: a request line needs a verb and a target");
        return Err(std::io::Error::other(
            "a request line needs a verb and a target",
        ));
    };
    let path = match target.split_once('?') {
        Some((path, _query)) => path,
        None => target,
    };
    let (forced, shape) = {
        let mut faults = faults
            .lock()
            .map_err(|poisoned| std::io::Error::other(poisoned.to_string()))?;
        faults.keys.push(
            head.lines()
                .find_map(|line| line.strip_prefix("api-key: "))
                .map(|key| key.trim().to_owned()),
        );
        if path.ends_with("/points/delete")
            && let Some(device) = faults.lock_probe.clone()
        {
            let held = write_lock_held(&device)?;
            faults.locked.push(held);
        }
        let (status, only, shape) = (faults.status, faults.only, faults.shape);
        let forced = match status {
            Some(status) if only.is_none_or(|part| path.contains(part)) => {
                Some(Err((status, "a fault the test set".to_owned())))
            }
            Some(_) => None,
            None if path.ends_with("/exists") && faults.hide_collection => {
                faults.hide_collection = false;
                Some(Ok(json!({"exists": false})))
            }
            None if path.ends_with("/cluster") && faults.hide_shard => {
                faults.hide_shard = false;
                Some(Ok(json!({"local_shards": [], "remote_shards": []})))
            }
            None => None,
        };
        (forced, shape)
    };
    let answer = match forced {
        Some(answer) => answer,
        None => {
            let mut held = state
                .lock()
                .map_err(|poisoned| std::io::Error::other(poisoned.to_string()))?;
            route(&mut held, verb, path, &body, shape)
        }
    };
    let (status, reply) = match answer {
        Ok(result) => (
            "200 OK",
            json!({"result": result, "status": "ok", "time": 0.0}),
        ),
        Err((status, error)) => (status, json!({"status": {"error": error}, "time": 0.0})),
    };
    let text = json::to_string(&reply).map_err(std::io::Error::other)?;
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
}

/// `body` as `T`, or a 400.
fn parsed<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, Refusal> {
    json::from_slice(body).map_err(|error| ("400 Bad Request", error.to_string()))
}

/// Answer `verb` on `path` with `body`.
fn route(
    state: &mut BTreeMap<String, Collection>,
    verb: &str,
    path: &str,
    body: &[u8],
    shape: Shape,
) -> Result<Value, Refusal> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let missing = || ("404 Not Found", "no collection".to_owned());
    match (verb, parts.as_slice()) {
        ("get", &["collections", name, "exists"]) => {
            Ok(json!({"exists": state.contains_key(name)}))
        }
        ("put", &["collections", name]) => {
            if state.contains_key(name) {
                lgwks_std::trace::debug!("fake qdrant: collection already exists");
                return Err(("409 Conflict", "collection already exists".to_owned()));
            }
            let create: Create = parsed(body)?;
            state.insert(
                name.to_owned(),
                Collection {
                    dim: create.vectors.dense.size,
                    shards: BTreeMap::new(),
                },
            );
            Ok(json!(true))
        }
        ("get", &["collections", name]) => {
            let held = state.get(name).ok_or_else(missing)?;
            Ok(json!({"config": {"params": {"vectors": {"dense": {"size": held.dim}}}}}))
        }
        ("put", &["collections", name, "index"]) => {
            state.get(name).ok_or_else(missing)?;
            Ok(json!(true))
        }
        ("get", &["collections", name, "cluster"]) => {
            let held = state.get(name).ok_or_else(missing)?;
            let shards: Vec<Value> = held
                .shards
                .keys()
                .map(|key| json!({"shard_key": key, "state": "Active"}))
                .collect();
            Ok(json!({"local_shards": shards, "remote_shards": []}))
        }
        ("put", &["collections", name, "shards"]) => {
            let held = state.get_mut(name).ok_or_else(missing)?;
            let key = shard_key(&parsed::<Value>(body)?)?;
            if held.shards.contains_key(&key) {
                lgwks_std::trace::debug!("fake qdrant: shard key exists");
                return Err(("400 Bad Request", "shard key exists".to_owned()));
            }
            held.shards.insert(key, BTreeMap::new());
            Ok(json!(true))
        }
        (_, &["collections", name, "points", ref rest @ ..]) => {
            let held = state.get_mut(name).ok_or_else(missing)?;
            let request: Value = parsed(body)?;
            let key = shard_key(&request)?;
            let shard = held
                .shards
                .get_mut(&key)
                .ok_or_else(|| ("400 Bad Request", "shard key not found".to_owned()))?;
            points(shard, verb, rest, body, &request, shape)
        }
        _ => Err((
            "404 Not Found",
            format!("no route {verb} {path} in the fake"),
        )),
    }
}

/// The `shard_key` a custom-sharded call must carry.
fn shard_key(request: &Value) -> Result<String, Refusal> {
    request
        .get("shard_key")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            (
                "400 Bad Request",
                "a custom-sharded call needs a shard key".to_owned(),
            )
        })
}

/// The lowercased words of `text`.
fn words(text: &str) -> BTreeSet<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Answer a points call on one shard.
fn points(
    shard: &mut BTreeMap<String, Point>,
    verb: &str,
    rest: &[&str],
    body: &[u8],
    request: &Value,
    shape: Shape,
) -> Result<Value, Refusal> {
    let filter = request.get("filter");
    match (verb, rest) {
        ("put", &[]) => {
            let upsert: Upsert = parsed(body)?;
            let kept = if shape.cut_upsert {
                1
            } else {
                upsert.points.len()
            };
            for point in upsert.points.into_iter().take(kept) {
                shard.insert(
                    point.id,
                    Point {
                        dense: point.vector.dense,
                        words: words(&point.vector.bm25.text),
                        payload: point.payload,
                    },
                );
            }
            if shape.cut_upsert {
                lgwks_std::trace::debug!("fake qdrant: the upsert was cut after one point");
                return Err(("503 Service Unavailable", "the upsert was cut".to_owned()));
            }
            Ok(json!({"status": "completed"}))
        }
        ("post", &["count"]) => {
            let count = shard.values().filter(|point| passes(point, filter)).count();
            Ok(json!({"count": count}))
        }
        ("post", &["scroll"]) => {
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|limit| usize::try_from(limit).ok())
                .ok_or_else(|| ("400 Bad Request", "a scroll needs a limit".to_owned()))?;
            if shape.endless_scroll {
                let next = "00000000-0000-0000-0000-000000000000";
                return Ok(json!({"points": [], "next_page_offset": next}));
            }
            let limit = match shape.page_cap {
                Some(cap) => limit.min(cap),
                None => limit,
            };
            let from = request.get("offset").and_then(Value::as_str);
            let mut found: Vec<(&String, &Point)> = shard
                .iter()
                .filter(|&(id, _point)| from.is_none_or(|from| id.as_str() >= from))
                .filter(|&(_id, point)| passes(point, filter))
                .take(limit.saturating_add(1))
                .collect();
            let next = if found.len() > limit {
                found.pop().map(|(id, _point)| id.clone())
            } else {
                None
            };
            let found: Vec<Value> = found
                .into_iter()
                .map(|(id, point)| json!({"id": id, "payload": point.payload}))
                .collect();
            Ok(json!({"points": found, "next_page_offset": next}))
        }
        ("post", &["delete"]) => {
            shard.retain(|_id, point| !passes(point, filter));
            Ok(json!({"status": "completed"}))
        }
        ("post", &["query"]) => Ok(json!({"points": query(shard, &parsed(body)?)?})),
        _ => Err((
            "404 Not Found",
            "no such points route in the fake".to_owned(),
        )),
    }
}

/// Whether `point` passes a `must` / `must_not` filter of keyword matches.
fn passes(point: &Point, filter: Option<&Value>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let holds = |condition: &Value| {
        let key = condition.get("key").and_then(Value::as_str);
        let matched = condition.get("match");
        let held = key.and_then(|key| point.payload.get(key));
        match (held, matched.and_then(|matched| matched.get("value"))) {
            (Some(held), Some(want)) => held == want,
            (Some(held), None) => matched
                .and_then(|matched| matched.get("any"))
                .and_then(Value::as_array)
                .is_some_and(|any| any.contains(held)),
            (None, _) => false,
        }
    };
    let list = |name: &str| match filter.get(name).and_then(Value::as_array) {
        Some(conditions) => conditions.clone(),
        None => Vec::new(),
    };
    list("must").iter().all(holds) && !list("must_not").iter().any(holds)
}

/// The dot product of two vectors.
fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter()
        .zip(right)
        .map(|(mine, theirs)| mine * theirs)
        .sum()
}

/// `count` as an `f32`, exact for the small counts a fixture holds.
fn small(count: usize) -> Result<f32, Refusal> {
    u16::try_from(count).map(f32::from).map_err(|overflow| {
        (
            "400 Bad Request",
            format!("{count} is past the fake's range: {overflow}"),
        )
    })
}

/// Point ids and scores, best first, ties by id.
fn ranked(scored: Vec<(f32, &String)>) -> Vec<(f32, String)> {
    let mut list = scored;
    list.sort_by(|left, right| right.0.total_cmp(&left.0).then(left.1.cmp(right.1)));
    list.into_iter()
        .map(|(score, id)| (score, id.clone()))
        .collect()
}

/// Every point by `scoring`: cosine for a vector, matched-word count for a
/// document (only points holding a word), as one ranked list.
fn list(
    shard: &BTreeMap<String, Point>,
    scoring: &Scoring,
    floor: Option<f32>,
) -> Result<Vec<(f32, String)>, Refusal> {
    match *scoring {
        Scoring::Dense(ref probe) => Ok(ranked(
            shard
                .iter()
                .map(|(id, point)| (dot(&point.dense, probe), id))
                .filter(|&(score, _id)| floor.is_none_or(|least| score >= least))
                .collect(),
        )),
        Scoring::Text(ref document) => {
            let wanted = words(&document.text);
            let mut scored = Vec::new();
            for (id, point) in shard {
                let hits = wanted.intersection(&point.words).count();
                if hits > 0 {
                    scored.push((small(hits)?, id));
                }
            }
            Ok(ranked(scored))
        }
        Scoring::Rrf { .. } => Err(("400 Bad Request", "rrf needs prefetches".to_owned())),
    }
}

/// A query: one ranked list, or prefetches fused by RRF.
fn query(shard: &BTreeMap<String, Point>, request: &Query) -> Result<Vec<Value>, Refusal> {
    let scored = match (request.prefetch.as_ref(), request.query.rrf()) {
        (None, _) => list(shard, &request.query, request.score_threshold)?,
        (Some(prefetches), Some(rrf)) => {
            let mut fused: BTreeMap<String, f32> = BTreeMap::new();
            for prefetch in prefetches {
                let ranked_list = list(shard, &prefetch.query, prefetch.score_threshold)?;
                for (rank, (_score, id)) in ranked_list.into_iter().take(prefetch.limit).enumerate()
                {
                    *fused.entry(id).or_insert(0.0) += (rrf.offset + small(rank)?).recip();
                }
            }
            let mut out: Vec<(f32, String)> =
                fused.into_iter().map(|(id, score)| (score, id)).collect();
            out.sort_by(|left, right| right.0.total_cmp(&left.0).then(left.1.cmp(&right.1)));
            out
        }
        (Some(_), None) => {
            lgwks_std::trace::debug!("fake qdrant: prefetches need a fusion");
            return Err(("400 Bad Request", "prefetches need a fusion".to_owned()));
        }
    };
    Ok(scored
        .into_iter()
        .take(request.limit)
        .filter_map(|(score, id)| {
            shard.get(&id).map(|point| {
                json!({"id": id, "score": score, "payload": point.payload, "vector": {"dense": point.dense}})
            })
        })
        .collect())
}
