//! Web search and AI answers against a live provider and model.
//!
//! The provider is Hacker News search (Algolia), plugged in as a JSON spec
//! with no code, to show that any JSON search API fits; `LIVE_SEARXNG=<base>`
//! swaps in our own SearXNG through the shipped preset. The answer model is
//! any OpenAI-compatible endpoint; its key is read from `LIVE_MODEL_KEY`.
//!
//! ```sh
//! cargo run --locked --example live -- web
//! LIVE_MODEL_KEY=... cargo run --locked --example live -- answer https://api.deepseek.com deepseek-chat
//! ```

use std::error::Error;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lgwks_search::{ChatModel, HttpProvider, Policy, ProviderSpec, Search, SearchError, Source};

/// A boxed error, so every failure reaches the caller.
type Run = Result<(), Box<dyn Error>>;

/// Hacker News search, described as data. `tags=story` keeps comments out:
/// they carry no title or URL, so every one would be dropped as a hit.
const HN_SPEC: &str = r#"{"id":"hn-algolia","endpoint":"https://hn.algolia.com/api/v1/search",
 "query_field":"query","count_field":"hitsPerPage","results":"/hits","params":{"tags":"story"},
 "title":"title","url":"url","snippet":"story_text"}"#;

/// The live provider: our own SearXNG when `LIVE_SEARXNG` holds its base
/// URL (the shipped preset), else Hacker News search as a JSON spec.
fn provider() -> Result<HttpProvider, SearchError> {
    let spec = match std::env::var("LIVE_SEARXNG") {
        Ok(base) => ProviderSpec::searxng(&base)?,
        Err(std::env::VarError::NotPresent) => ProviderSpec::from_json(HN_SPEC)?,
        Err(error) => {
            lgwks_std::trace::warn!(%error, "live: LIVE_SEARXNG is not readable");
            return Err(SearchError::Config {
                cause: format!("LIVE_SEARXNG: {error}"),
            });
        }
    };
    HttpProvider::new(spec)
}

/// Write one line to stdout, reporting a closed pipe as an error.
fn say(line: std::fmt::Arguments<'_>) -> std::io::Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")
}

/// p50, p95 and p99 of `samples` in milliseconds.
fn percentiles(label: &str, samples: &mut [Duration]) -> std::io::Result<()> {
    samples.sort();
    let last = samples.len().saturating_sub(1);
    let at = |per: usize| match samples.get(
        samples
            .len()
            .saturating_mul(per)
            .saturating_div(100)
            .min(last),
    ) {
        Some(sample) => sample.as_secs_f64() * 1_000.0,
        None => f64::NAN,
    };
    say(format_args!(
        "{label}: n={} p50={:.3}ms p95={:.3}ms p99={:.3}ms",
        samples.len(),
        at(50),
        at(95),
        at(99)
    ))
}

/// Twenty topics asked five times each, then 32 threads on one fresh query.
fn web(dir: &Path) -> Run {
    let provider = Arc::new(provider()?);
    let search = Search::open(&dir.join("web.sqlite"), provider, Policy::default())?;
    let topics = [
        "sqlite",
        "rust async",
        "postgres",
        "kubernetes",
        "webassembly",
        "llm inference",
        "vector database",
        "zig compiler",
        "linux kernel",
        "tls 1.3",
        "raft consensus",
        "garbage collection",
        "react server components",
        "erlang beam",
        "risc-v",
        "nix flakes",
        "openbsd",
        "duckdb",
        "htmx",
        "local first software",
    ];
    let (mut paid, mut free) = (Vec::new(), Vec::new());
    for round in 0..5 {
        for topic in topics {
            let started = Instant::now();
            let outcome = search.web(topic)?;
            let took = started.elapsed();
            if round == 0 && topic == "sqlite" {
                for hit in outcome.hits().iter().take(3) {
                    say(format_args!("  hit: {} <{}>", hit.title(), hit.url()))?;
                }
            }
            if outcome.source() == Source::Provider {
                paid.push(took);
            } else {
                free.push(took);
            }
        }
    }
    percentiles("miss (live provider)", &mut paid)?;
    percentiles("hit (cache)", &mut free)?;
    let results: Vec<Result<Source, SearchError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..32)
            .map(|_| scope.spawn(|| search.web("one fresh query for 32 threads")))
            .collect();
        handles
            .into_iter()
            .map(|handle| match handle.join() {
                Ok(outcome) => outcome.map(|found| found.source()),
                Err(_panic) => Err(SearchError::Input {
                    cause: "a search thread panicked".to_owned(),
                }),
            })
            .collect()
    });
    let mut calls = 0_usize;
    for result in &results {
        match *result {
            Ok(Source::Provider) => calls = calls.saturating_add(1),
            Ok(_) => {}
            Err(ref error) => say(format_args!("  thread error: {error}"))?,
        }
    }
    say(format_args!(
        "32 concurrent misses on one query: {calls} provider call(s)"
    ))?;
    let stats = search.stats()?;
    say(format_args!(
        "stats: provider_calls={} served={} hit_permille={:?}",
        stats.provider_calls(),
        stats.served(),
        stats.hit_permille()
    ))?;
    Ok(())
}

/// One question answered twice: written by the model, then from the cache.
fn answer(dir: &Path, base: &str, model: &str) -> Run {
    let provider = provider()?;
    let search = Search::open(&dir.join("answer.sqlite"), provider, Policy::default())?;
    let model = ChatModel::new(base, model, Some("LIVE_MODEL_KEY"))?;
    for round in 0..2 {
        let started = Instant::now();
        let answer = search.answer(
            &model,
            "What do people say about running SQLite in production?",
        )?;
        say(format_args!(
            "answer {round}: source={:?} {:.1}ms citations={}",
            answer.source(),
            started.elapsed().as_secs_f64() * 1_000.0,
            answer.citations().len()
        ))?;
        if round == 0 {
            say(format_args!(
                "  text: {}",
                answer.text().chars().take(700).collect::<String>()
            ))?;
            for cite in answer.citations() {
                say(format_args!("  cites: {}", cite.url()))?;
            }
        }
    }
    Ok(())
}

/// Questions and the crate that answers each, for the retrieval leg.
const LABELLED: [(&str, &str); 20] = [
    ("parse command line arguments", "clap"),
    ("serialize rust structs to json", "serde_json"),
    ("async runtime for network services", "tokio"),
    ("regular expression matching", "regex"),
    ("random number generators", "rand"),
    ("date and time handling", "chrono"),
    (
        "derive the std error trait for custom error types",
        "thiserror",
    ),
    ("sqlite database bindings", "rusqlite"),
    ("data parallelism with parallel iterators", "rayon"),
    ("base64 encoding and decoding", "base64"),
    ("a lightweight logging facade", "log"),
    ("generate universally unique identifiers", "uuid"),
    ("gzip and deflate compression streams", "flate2"),
    ("sha-256 cryptographic hashing", "sha2"),
    ("a tls library written in rust", "rustls"),
    (
        "concurrent lock free data structures and channels",
        "crossbeam",
    ),
    ("create temporary files and directories", "tempfile"),
    ("byte buffers for networking code", "bytes"),
    ("common http request and response types", "http"),
    ("hash map with a faster hasher", "hashbrown"),
];

/// Peak resident memory on Linux, from /proc.
fn peak_rss() -> String {
    match std::fs::read_to_string("/proc/self/status") {
        Ok(status) => match status.lines().find(|line| line.starts_with("VmHWM")) {
            Some(line) => line
                .split_whitespace()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" "),
            None => "VmHWM missing".to_owned(),
        },
        Err(error) => format!("unread ({error})"),
    }
}

/// One `(crate dir name, README text)` per crate in the cargo registry, at most 2,000.
fn corpus() -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let registry = std::path::PathBuf::from(std::env::var("CARGO_HOME")?).join("registry/src");
    let mut docs: Vec<(String, String)> = Vec::new();
    for mirror in std::fs::read_dir(registry)? {
        for krate in std::fs::read_dir(mirror?.path())? {
            let path = krate?.path();
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            match std::fs::read_to_string(path.join("README.md")) {
                Ok(text) if text.len() > 200 => {
                    docs.push((name, text.chars().take(16_000).collect()))
                }
                // A stub README is too short to be a document.
                Ok(_) => {}
                // No README, or one that is not UTF-8: that crate has no document.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                    ) => {}
                Err(error) => {
                    lgwks_std::trace::warn!(%error, "live: a README could not be read");
                    return Err(error.into());
                }
            }
        }
    }
    docs.sort();
    docs.dedup_by(|left, right| left.0 == right.0);
    docs.truncate(2_000);
    Ok(docs)
}

/// The retrieval leg: the real Model2Vec model over real READMEs, stored in
/// the Qdrant `LGWKS_RAG_ENGINE` names, then the private profile reranking
/// live web results.
fn rag(dir: &Path, hub: &str) -> Run {
    use lgwks_rag::{DEFAULT_MODEL, Doc, Engine, Index, SealKey, StaticEmbedder};
    let started = Instant::now();
    let model = StaticEmbedder::fetch(hub, DEFAULT_MODEL, &dir.join("models"))?;
    say(format_args!(
        "model fetch and load: {:.1}s",
        started.elapsed().as_secs_f64()
    ))?;
    let index = Index::open(&dir.join("me.sqlite"), Engine::from_env("live")?, model)?;
    let docs = corpus()?;
    let started = Instant::now();
    let mut passages = 0_usize;
    for doc in &docs {
        passages = passages.saturating_add(index.add(&Doc::new(&doc.0, &doc.0, &doc.1))?);
    }
    let took = started.elapsed().as_secs_f64();
    say(format_args!(
        "indexed {} READMEs, {passages} passages, in {took:.1}s ({:.0} docs/s)",
        docs.len(),
        f64::from(u32::try_from(docs.len())?) / took
    ))?;
    let (mut present, mut found, mut samples) = (0_u32, 0_u32, Vec::new());
    for (question, want) in LABELLED {
        let prefix = format!("{want}-");
        let mut hits = Vec::new();
        for _ in 0..25 {
            let asked = Instant::now();
            hits = index.search(question, 10)?;
            samples.push(asked.elapsed());
        }
        let in_corpus = docs.iter().any(|doc| doc.0.starts_with(&prefix));
        let in_top = hits.iter().any(|hit| hit.doc_id().starts_with(&prefix));
        present = present.saturating_add(u32::from(in_corpus));
        found = found.saturating_add(u32::from(in_corpus && in_top));
        let mark = match (in_corpus, in_top) {
            (false, _) => "absent",
            (true, true) => "found",
            (true, false) => "MISS",
        };
        let top: Vec<&str> = hits.iter().take(3).map(|hit| hit.doc_id()).collect();
        say(format_args!("  [{mark}] {question:?} -> {top:?}"))?;
    }
    say(format_args!(
        "recall@10: {found}/{present} questions whose crate is in the corpus"
    ))?;
    percentiles("rag search, top 10", &mut samples)?;
    for _ in 0..5 {
        index.learn("async networking with tokio and tcp sockets")?;
    }
    let search = Search::open(&dir.join("rerank.sqlite"), provider()?, Policy::default())?;
    let web_hits = search.web("rust")?.hits().to_vec();
    let before: Vec<String> = web_hits
        .iter()
        .take(5)
        .map(|hit| hit.title().to_owned())
        .collect();
    let mine = index.rank(web_hits, |hit| format!("{} {}", hit.title(), hit.snippet()))?;
    let after: Vec<String> = mine
        .iter()
        .take(5)
        .map(|hit| hit.title().to_owned())
        .collect();
    say(format_args!("web hits before the profile: {before:?}"))?;
    say(format_args!("web hits after the profile:  {after:?}"))?;
    let key = SealKey::generate()?;
    let sealed = index.export_profile(&key)?;
    let refused = index
        .import_profile(&sealed, &SealKey::generate()?)
        .is_err();
    say(format_args!(
        "sealed profile: {} bytes; another key refused: {refused}",
        sealed.len()
    ))?;
    say(format_args!("peak RSS: {}", peak_rss()))?;
    Ok(())
}

fn main() -> Run {
    let tag = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
    let dir = std::env::temp_dir().join(format!("lgwks-search-live-{tag:016x}"));
    std::fs::create_dir_all(&dir)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = match *words.as_slice() {
        ["web"] => web(&dir),
        ["answer", base, model] => answer(&dir, base, model),
        ["rag", hub] => rag(&dir, hub),
        _ => Err("usage: live web | live answer <base-url> <model> | live rag <hub-url>".into()),
    };
    // The run's files go whether it passed or not; its own error wins.
    let removed = std::fs::remove_dir_all(&dir);
    run?;
    Ok(removed?)
}
