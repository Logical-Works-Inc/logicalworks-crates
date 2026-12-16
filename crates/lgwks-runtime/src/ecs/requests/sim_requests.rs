//! Seeded simulations of the world's request system (ADR 0006 R4).
//!
//! Source: the R4 falsifier, "two tenants never read each other's state", and
//! OWASP's broken-object-level-authorization class (API1:2023), where one
//! tenant's request reaches another's record. One seed drives the tenants, the
//! methods, the malformed names, the close point and the threads' streams; the
//! same seed gives the same trace hash, checked by running each seed twice.

use std::collections::BTreeMap;

use lgwks_std::seeded::Seeded;

use super::{
    MAX_TENANTS, Request, RequestCounts, RequestFeed, RequestRefused, Response, auto_workers,
};
use crate::cell::{shard_capacity, shard_of, worker_count};
use crate::journal::frame::SaturatingFrom;

/// Seeds each simulation runs.
const SEEDS: u64 = 1_000;

/// A per-tenant counter: `POST /count` adds one, `GET /count` reads it, and a
/// body of `boom` panics inside the handler while it holds the partition.
fn counter() -> RequestFeed {
    RequestFeed::new(|request: &Request<'_>, count: &mut u64| {
        assert!(request.body() != b"boom", "the handler panics on request");
        if request.method() == "POST" {
            *count = count.saturating_add(1);
        }
        Response::new(200, count.to_string().into_bytes())
    })
}

/// FNV-1a folded over `bytes` into `hash`.
fn fold(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// How one seeded run broke the model.
#[derive(Debug)]
enum SeedFailed {
    /// The seeded stream refused a draw.
    Draw(String),
    /// A request was answered after the feed closed.
    ClosedAnswered,
    /// A tenant read a count its own requests did not make.
    ReadAnother(String),
    /// A request was refused with the feed open.
    Refused(RequestRefused),
    /// The feed's counts disagree with the answers the run saw.
    Counts(RequestCounts, u64, u64),
    /// The feed holds a different number of tenants than were served.
    Tenants(usize, usize),
    /// An answer the shard model forbids: a refusal with room or an
    /// evictable tenant, or the wrong count.
    Diverged(String),
    /// The ceiling did not behave as the run requires.
    Ceiling(RequestCounts),
    /// Two runs of one seed traced different hashes.
    Replay(u64, u64),
}

impl From<RequestRefused> for SeedFailed {
    fn from(refusal: RequestRefused) -> Self {
        Self::Refused(refusal)
    }
}

impl std::fmt::Display for SeedFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Draw(ref cause) => write!(f, "draw: {cause}"),
            Self::ClosedAnswered => f.write_str("a closed feed answered"),
            Self::ReadAnother(ref tenant) => write!(f, "{tenant} read another tenant's count"),
            Self::Refused(refusal) => write!(f, "unexpected refusal {refusal}"),
            Self::Counts(counts, settled, refused) => {
                write!(f, "counts {counts:?} against {settled}/{refused}")
            }
            Self::Tenants(held, served) => write!(f, "{held} tenants held, {served} served"),
            Self::Diverged(ref tenant) => {
                write!(f, "{tenant} was answered against the shard model")
            }
            Self::Ceiling(counts) => write!(f, "the ceiling misbehaved: {counts:?}"),
            Self::Replay(first, again) => write!(f, "trace {first:x} then {again:x}"),
        }
    }
}

/// Log `failure` for `seed` and hand it back, so every failed seed leaves a
/// record.
fn failed<T>(seed: u64, failure: SeedFailed) -> Result<T, SeedFailed> {
    lgwks_std::trace::warn!(seed, %failure, "sim_requests: a seed failed");
    Err(failure)
}

/// One seeded run over one thread: every answer checked against a per-tenant
/// model; the trace hash of every answer in order.
fn run(seed: u64) -> Result<u64, SeedFailed> {
    let mut stream = Seeded::from_seed(seed);
    let draw = |stream: &mut Seeded, bound: u64| {
        stream
            .below(bound)
            .map_err(|error| SeedFailed::Draw(error.to_string()))
    };
    let tenants = draw(&mut stream, 64)?.saturating_add(1);
    let operations = draw(&mut stream, 400)?.saturating_add(1);
    let close_at = draw(&mut stream, operations.saturating_mul(2))?;
    let feed = counter();
    let mut model: BTreeMap<String, u64> = BTreeMap::new();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let (mut settled, mut refused) = (0_u64, 0_u64);
    let mut closed = false;
    for step in 0..operations {
        if step == close_at {
            feed.close();
            closed = true;
        }
        let tenant = format!("tenant-{}", draw(&mut stream, tenants)?);
        // One request in sixteen names a tenant no valid name can be.
        let name = if draw(&mut stream, 16)? == 0 {
            "bad/tenant"
        } else {
            tenant.as_str()
        };
        let method = if draw(&mut stream, 2)? == 0 {
            "POST"
        } else {
            "GET"
        };
        let Ok(request) = Request::new(name, method, "/count", b"") else {
            hash = fold(hash, b"refused-name");
            continue;
        };
        match feed.answer(&request) {
            Ok(_) if closed => return failed(seed, SeedFailed::ClosedAnswered),
            Ok(response) => {
                let count = model.entry(tenant.clone()).or_default();
                if method == "POST" {
                    *count = count.saturating_add(1);
                }
                let body = response.into_body();
                if body != count.to_string().into_bytes() {
                    return failed(seed, SeedFailed::ReadAnother(tenant));
                }
                settled = settled.saturating_add(1);
                hash = fold(hash, &body);
            }
            Err(RequestRefused::Closed) if closed => {
                refused = refused.saturating_add(1);
                hash = fold(hash, b"closed");
            }
            Err(other) => return failed(seed, SeedFailed::Refused(other)),
        }
    }
    let counts = feed.counts();
    if counts.settled != settled || counts.refused != refused {
        return failed(seed, SeedFailed::Counts(counts, settled, refused));
    }
    if counts.tenants != model.len() {
        return failed(seed, SeedFailed::Tenants(counts.tenants, model.len()));
    }
    Ok(hash)
}

#[test]
fn sim_tenants_read_only_their_own_state_and_replay_by_seed() -> Result<(), String> {
    for seed in 0..SEEDS {
        let first = run(seed).map_err(|failure| format!("seed {seed}: {failure}"))?;
        let again = run(seed).map_err(|failure| format!("seed {seed}: {failure}"))?;
        if first != again {
            return Err(format!("seed {seed}: trace {first:x} then {again:x}"));
        }
    }
    Ok(())
}

#[test]
fn sim_threads_on_shared_tenants_lose_no_update() -> Result<(), String> {
    // 16 threads is the host's cap on real parallelism here; each sends
    // 6,250 posts, 100,000 in all, over tenants the threads share.
    const THREADS: u64 = 16;
    const EACH: u64 = 6_250;
    for seed in 0..8_u64 {
        let feed = counter();
        let tenants = Seeded::from_seed(seed)
            .below(32)
            .map_err(|error| error.to_string())?
            .saturating_add(1);
        let sent: Vec<BTreeMap<u64, u64>> = std::thread::scope(|scope| {
            // Every thread is started before any is joined, so they run at once.
            let mut workers = Vec::new();
            for thread in 0..THREADS {
                let feed = feed.clone();
                workers.push(scope.spawn(move || {
                    let mut stream =
                        Seeded::from_seed(seed.wrapping_mul(THREADS).wrapping_add(thread));
                    let mut sent: BTreeMap<u64, u64> = BTreeMap::new();
                    for _ in 0..EACH {
                        let Ok(tenant) = stream.below(tenants) else {
                            break;
                        };
                        let name = format!("t{tenant}");
                        if let Ok(request) = Request::new(&name, "POST", "/count", b"")
                            && feed.answer(&request).is_ok()
                        {
                            let count = sent.entry(tenant).or_default();
                            *count = count.saturating_add(1);
                        }
                    }
                    sent
                }));
            }
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .collect()
        });
        let mut expected: BTreeMap<u64, u64> = BTreeMap::new();
        for one in &sent {
            for (&tenant, &count) in one {
                let total = expected.entry(tenant).or_default();
                *total = total.saturating_add(count);
            }
        }
        for (tenant, count) in expected {
            let name = format!("t{tenant}");
            let request =
                Request::new(&name, "GET", "/count", b"").map_err(|error| error.to_string())?;
            let answer = feed.answer(&request).map_err(|error| error.to_string())?;
            let body = answer.into_body();
            if body != count.to_string().into_bytes() {
                return Err(format!(
                    "seed {seed}: {name} counted {body:?}, sent {count}"
                ));
            }
        }
        let counts = feed.counts();
        let reads = u64::try_from(counts.tenants).map_err(|error| error.to_string())?;
        if counts.settled != THREADS.saturating_mul(EACH).saturating_add(reads) {
            return Err(format!("seed {seed}: settled {:?}", feed.counts()));
        }
    }
    Ok(())
}

#[test]
fn sim_a_panicking_handler_is_contained_and_the_tenant_serves_again() -> Result<(), String> {
    for seed in 0..SEEDS {
        let feed = counter();
        let mut stream = Seeded::from_seed(seed);
        let before = stream.below(8).map_err(|error| error.to_string())?;
        let post =
            Request::new("acme", "POST", "/count", b"").map_err(|error| error.to_string())?;
        for _ in 0..before {
            feed.answer(&post).map_err(|error| error.to_string())?;
        }
        let boom =
            Request::new("acme", "POST", "/count", b"boom").map_err(|error| error.to_string())?;
        // The panic never crosses the cell boundary: it is contained, the
        // tenant is rebuilt from its log without the poisoned message, and
        // the submitter is answered 500.
        let panicked = feed.answer(&boom).map_err(|error| error.to_string())?;
        if panicked.status() != 500 {
            return Err(format!(
                "seed {seed}: the panic answered {}",
                panicked.status()
            ));
        }
        let after = feed.answer(&post).map_err(|error| error.to_string())?;
        let body = after.into_body();
        if body != before.saturating_add(1).to_string().into_bytes() {
            return Err(format!("seed {seed}: acme read {body:?} after the panic"));
        }
        if feed.counts().panicked != 1 {
            return Err(format!("seed {seed}: {:?}", feed.counts()));
        }
    }
    Ok(())
}

#[test]
fn sim_a_tenant_past_its_shard_is_answered_503_and_the_rest_still_serve() -> Result<(), SeedFailed>
{
    let feed = counter();
    let mut shards = Shards::new();
    let (landed, refused) = fill_stateful(&feed, &mut shards)?;
    // Some shard is full, or the fill would have landed every tenant.
    let Some(late) = (0..MAX_TENANTS)
        .map(|at| format!("late-{at}"))
        .find(|name| !shards.has_room(name))
    else {
        return failed(0, SeedFailed::Ceiling(feed.counts()));
    };
    let answer = ask(&feed, &late, "POST")?;
    let counts = feed.counts();
    if answer.status() != 503 || counts.refused != refused.saturating_add(1) {
        return failed(0, SeedFailed::Ceiling(counts));
    }
    let Some(known) = landed.first() else {
        return failed(0, SeedFailed::Ceiling(counts));
    };
    let name = format!("t{known}");
    if ask(&feed, &name, "GET")?.into_body() != b"1" || counts.tenants != landed.len() {
        return failed(0, SeedFailed::ReadAnother(name));
    }
    Ok(())
}

/// Answer one request of `method` for `tenant` on `feed`.
fn ask(feed: &RequestFeed, tenant: &str, method: &str) -> Result<Response, RequestRefused> {
    let request = Request::new(tenant, method, "/count", b"")?;
    feed.answer(&request)
}

/// How many tenants each shard of the feed's host holds, by the host's own
/// route and split.
struct Shards {
    /// The workers the feed started.
    workers: usize,
    /// Tenants landed per shard.
    held: Vec<usize>,
}

impl Shards {
    /// Shards of a host started the way `counter` starts one, all empty.
    fn new() -> Self {
        let workers = auto_workers();
        Self {
            workers,
            held: vec![0; worker_count(workers)],
        }
    }

    /// Whether `tenant`'s shard has a slot left.
    fn has_room(&self, tenant: &str) -> bool {
        let shard = shard_of(tenant, self.workers);
        match self.held.get(shard) {
            Some(&held) => held < shard_capacity(MAX_TENANTS, self.workers, shard),
            None => false,
        }
    }

    /// Record that `tenant` landed.
    fn land(&mut self, tenant: &str) {
        if let Some(held) = self.held.get_mut(shard_of(tenant, self.workers)) {
            *held = held.saturating_add(1);
        }
    }
}

/// Post once to each of [`MAX_TENANTS`] tenants `t0`, `t1`, ...: a tenant lands
/// exactly when its shard has room, and is refused `503` when the shard is full
/// of tenants with state. Returns the tenants that landed and the refusals.
fn fill_stateful(feed: &RequestFeed, shards: &mut Shards) -> Result<(Vec<usize>, u64), SeedFailed> {
    let mut landed = Vec::new();
    let mut refused = 0_u64;
    for tenant in 0..MAX_TENANTS {
        let name = format!("t{tenant}");
        let room = shards.has_room(&name);
        match (room, ask(feed, &name, "POST")?.status()) {
            (true, 200) => {
                shards.land(&name);
                landed.push(tenant);
            }
            (false, 503) => refused = refused.saturating_add(1),
            _ => return failed(0, SeedFailed::Diverged(name)),
        }
    }
    Ok((landed, refused))
}

#[test]
fn a_full_host_evicts_empty_tenants_and_admits_a_new_one() -> Result<(), SeedFailed> {
    let feed = counter();
    // A GET leaves the count at its default, so every one of these tenants
    // holds nothing; the last thousand names find some shard full.
    let names = MAX_TENANTS.saturating_add(1_000);
    for tenant in 0..names {
        if ask(&feed, &format!("t{tenant}"), "GET")?.status() != 200 {
            return failed(0, SeedFailed::Diverged(format!("t{tenant}")));
        }
    }
    let served = ask(&feed, "one-more", "POST")?;
    let counts = feed.counts();
    if served.status() != 200 || served.into_body() != b"1" {
        return failed(0, SeedFailed::Ceiling(counts));
    }
    // Every name was admitted: it is held, or it was dropped for a newer one.
    let admitted = counts
        .tenants
        .saturating_add(usize::saturating_from(counts.evicted));
    if counts.evicted < 1_000 || counts.refused != 0 || admitted != names.saturating_add(1) {
        return failed(0, SeedFailed::Ceiling(counts));
    }
    Ok(())
}

#[test]
fn a_full_host_never_evicts_a_tenant_with_state() -> Result<(), SeedFailed> {
    let feed = counter();
    let mut shards = Shards::new();
    let (landed, refused) = fill_stateful(&feed, &mut shards)?;
    let counts = feed.counts();
    if counts.refused != refused || counts.evicted != 0 || counts.tenants != landed.len() {
        return failed(0, SeedFailed::Ceiling(counts));
    }
    for tenant in &landed {
        let name = format!("t{tenant}");
        if ask(&feed, &name, "GET")?.into_body() != b"1" {
            return failed(0, SeedFailed::ReadAnother(name));
        }
    }
    Ok(())
}

/// Ids the eviction simulation draws from: more than [`MAX_TENANTS`], so the
/// table fills and then holds a stream of newcomers.
const EVICT_IDS: u64 = 150_000;

/// Requests one eviction run sends; about one id in five of the space is new
/// past the ceiling.
const EVICT_OPS: u64 = 120_000;

/// One shard of the reference model: the host's admission contract restated
/// over counts. A newcomer to a full shard replaces the oldest-admitted tenant
/// whose count is zero, and is refused when there is none.
struct ModelShard {
    /// The most tenants the shard holds.
    cap: usize,
    /// The admission number the next tenant takes.
    next: u64,
    /// Tenants by id: their admission number and count.
    live: BTreeMap<u64, (u64, u64)>,
    /// The tenants whose count is zero, by admission number.
    empty: BTreeMap<u64, u64>,
}

impl ModelShard {
    /// An empty shard of `cap` tenants.
    fn new(cap: usize) -> Self {
        Self {
            cap,
            next: 0,
            live: BTreeMap::new(),
            empty: BTreeMap::new(),
        }
    }

    /// The count `id` reads after the request, or `None` when it is refused.
    /// `evicted` counts the tenants dropped.
    fn serve(&mut self, id: u64, post: bool, evicted: &mut u64) -> Option<u64> {
        if !self.live.contains_key(&id) {
            if self.live.len() >= self.cap {
                let (_, victim) = self.empty.pop_first()?;
                self.live.remove(&victim);
                *evicted = evicted.saturating_add(1);
            }
            let seq = self.next;
            self.next = seq.saturating_add(1);
            self.live.insert(id, (seq, 0));
        }
        let entry = self.live.get_mut(&id)?;
        if post {
            entry.1 = entry.1.saturating_add(1);
        }
        let (seq, count) = *entry;
        if count == 0 {
            self.empty.insert(seq, id);
        } else {
            self.empty.remove(&seq);
        }
        Some(count)
    }
}

/// One seeded run at and past the ceiling: three requests in ten post, the rest
/// read. Every answer is the shard model's: a refusal exactly when the tenant's
/// shard is full of tenants with state, and the count otherwise. Returns the
/// trace hash and the evictions the host counted.
fn evicting_run(seed: u64) -> Result<(u64, u64), SeedFailed> {
    let mut stream = Seeded::from_seed(seed);
    let feed = counter();
    let workers = auto_workers();
    let mut shards: Vec<ModelShard> = (0..worker_count(workers))
        .map(|shard| ModelShard::new(shard_capacity(MAX_TENANTS, workers, shard)))
        .collect();
    let (mut evicted, mut refused) = (0_u64, 0_u64);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut draw = |bound: u64| {
        stream
            .below(bound)
            .map_err(|error| SeedFailed::Draw(error.to_string()))
    };
    for _ in 0..EVICT_OPS {
        let id = draw(EVICT_IDS)?;
        let post = draw(10)? < 3;
        let name = format!("t{id}");
        let answer = ask(&feed, &name, if post { "POST" } else { "GET" })?;
        let Some(shard) = shards.get_mut(shard_of(&name, workers)) else {
            return failed(seed, SeedFailed::Diverged(name));
        };
        let status = answer.status();
        let body = answer.into_body();
        match shard.serve(id, post, &mut evicted) {
            Some(count) if status == 200 && body == count.to_string().into_bytes() => {}
            None if status == 503 => refused = refused.saturating_add(1),
            _ => return failed(seed, SeedFailed::Diverged(name)),
        }
        hash = fold(fold(hash, &status.to_be_bytes()), &body);
    }
    let held: usize = shards.iter().map(|shard| shard.live.len()).sum();
    let counts = feed.counts();
    if counts.evicted != evicted || counts.refused != refused || counts.tenants != held {
        return failed(seed, SeedFailed::Ceiling(counts));
    }
    Ok((hash, counts.evicted))
}

#[test]
fn sim_eviction_never_loses_state_and_replays_by_seed() -> Result<(), SeedFailed> {
    for seed in 0..2_u64 {
        let (first, evicted) = evicting_run(seed)?;
        let (again, _) = evicting_run(seed)?;
        if first != again {
            return failed(seed, SeedFailed::Replay(first, again));
        }
        if evicted == 0 {
            return failed(seed, SeedFailed::Ceiling(RequestCounts::default()));
        }
    }
    Ok(())
}
