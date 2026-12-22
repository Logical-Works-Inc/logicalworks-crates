//! Gold retrieval on the shipped model through `Index::add` and `Index::search`.
//!
//! Requirement: #1317 and ADR 0121's recall reversal line. The oracle is the
//! checked-in corpus and whole-passage regexes, never a relation table. MRR
//! gives each labelled question equal weight, with zero for an absent passage.

mod common;
#[path = "common/timing.rs"]
mod timing;

use std::collections::BTreeSet;
use std::io::Write;
use std::time::Duration;

use common::{Scratch, scratch};
use lgwks_rag::{DEFAULT_MODEL, Doc, Embedder, Hit, Index, RagError, StaticEmbedder};
use lgwks_std::json::{self, Deserialize};
use lgwks_std::pattern::{BoundedRegex, PatternConfig, Regex};
use lgwks_std::seeded::Seeded;

/// Top five results are the issue's smallest recall window.
const TOP_FIVE: usize = 5;

/// Ten results give every labelled passage a reciprocal-rank reward.
const TOP_TEN: usize = 10;

/// Five passes produce one hundred labelled query latency samples.
const QUERY_ROUNDS: usize = 5;

/// The issue names twenty labelled questions.
const EXPECTED_QUESTIONS: usize = 20;

/// Corpus size is capped before any embedding or storage allocation.
const MAX_CORPUS_DOCS: usize = 64;

/// Allow one of the twenty gold questions to miss at rank one.
const RECALL_AT_1_FLOOR: f64 = 0.95;
/// Allow one of the twenty gold questions to miss within the top five.
const RECALL_AT_5_FLOOR: f64 = 0.95;
/// Allow one full reciprocal-rank loss over the hundred measured queries.
const MRR_FLOOR: f64 = 0.95;

/// A typed fixture refusal through the public model-error variant.
fn model(cause: impl std::fmt::Display) -> RagError {
    RagError::Model {
        cause: cause.to_string(),
    }
}

/// The checked-in gold documents and questions.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Gold {
    /// Every passage that the index may return.
    corpus: Vec<Passage>,
    /// Positive labels and queries with no relevant passage.
    questions: Vec<QuestionSpec>,
}

/// One document in the gold corpus.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Passage {
    /// A unique document key, never part of the quality oracle.
    id: String,
    /// The title passed through the public indexing path.
    title: String,
    /// One bounded passage of user-visible text.
    text: String,
}

/// One question before its expected regex is compiled.
#[derive(Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct QuestionSpec {
    /// The query sent unchanged to `Index::search`.
    query: String,
    /// The only relevant passage; null declares an unlabelled negative.
    expected_passage: Option<String>,
}

/// A question with a bounded, compiled expected-passage oracle.
struct Question {
    /// The query sent unchanged to `Index::search`.
    query: String,
    /// A whole-passage regex, or no relevant passage.
    expected: Option<BoundedRegex>,
}

/// Validated inputs: one relevant corpus passage per positive question.
struct PreparedGold {
    /// A bounded, unique set of documents.
    corpus: Vec<Passage>,
    /// The compiled question set.
    questions: Vec<Question>,
}

/// Counts across all passes, with the same denominator for every metric.
#[derive(Debug, Default)]
struct Recall {
    /// The labelled query samples that actually ran.
    labelled: u32,
    /// How many relevant passages appeared first.
    first: u32,
    /// How many relevant passages appeared within the top five.
    fifth: u32,
    /// The sum of reciprocal ranks, including zeros for misses.
    reciprocal_ranks: f64,
    /// Negative query samples that actually ran.
    unrelated: u32,
    /// Negative samples with at least one returned hit.
    unrelated_with_hits: u32,
    /// Every end-to-end search, including failed relevance checks.
    latency: Vec<Duration>,
}

/// A wrong-vector negative control with stable vectors for the same text.
#[derive(Debug)]
struct RandomVectors;

impl Embedder for RandomVectors {
    /// The control never shares the shipped model's vector space.
    fn id(&self) -> &'static str {
        "random-vectors-v1"
    }

    /// The shipped model's published width.
    fn dim(&self) -> usize {
        512
    }

    /// Fixed-seed, token-independent vectors: normalization cannot make them relevant.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
        texts
            .iter()
            .map(|text| {
                let digest = lgwks_std::hash::blake3(text.as_bytes());
                let Some(&seed) = digest.as_bytes().first_chunk::<8>() else {
                    let error = model("a BLAKE3 digest needs eight seed bytes");
                    lgwks_std::trace::warn!(%error, "random-vector seed extraction refused");
                    return Err(error);
                };
                let mut stream = Seeded::from_seed(u64::from_le_bytes(seed));
                let mut vector = vec![0.0_f32; self.dim()];
                vector.iter_mut().for_each(|value| {
                    let [low, high, ..] = stream.next_u64().to_le_bytes();
                    *value = f32::from(i16::from_le_bytes([low, high]));
                });
                Ok(vector)
            })
            .collect()
    }
}

/// Read the authored oracle and reject ambiguous labels before inference.
fn gold() -> Result<PreparedGold, RagError> {
    let Gold { corpus, questions } =
        json::from_str(include_str!("gold/recall.json")).map_err(model)?;
    if corpus.is_empty() || corpus.len() > MAX_CORPUS_DOCS {
        let error = model("gold corpus must hold 1 to 64 documents");
        lgwks_std::trace::warn!(%error, "recall gold corpus size refused");
        return Err(error);
    }
    let mut ids = BTreeSet::new();
    for passage in &corpus {
        if passage.id.is_empty()
            || !ids.insert(passage.id.as_str())
            || passage.text.trim().is_empty()
        {
            let error = model("gold documents need unique ids and nonempty text");
            lgwks_std::trace::warn!(%error, "recall gold document ids and text refused");
            return Err(error);
        }
    }
    let config = PatternConfig::with_limits(512, 1_048_576, 64, 1_600, 1_600);
    let mut prepared = Vec::new();
    for question in questions {
        let expected = question
            .expected_passage
            .as_deref()
            .map(|pattern| Regex::with_config(pattern, config))
            .transpose()
            .map_err(model)?;
        if let Some(pattern) = expected.as_ref() {
            let mut matching = 0_usize;
            for passage in &corpus {
                if pattern.is_match(&passage.text).map_err(model)? {
                    matching = matching.saturating_add(1);
                }
            }
            if matching != 1 {
                let error = model(format!(
                    "gold question {:?} matches {matching} passages instead of one",
                    question.query
                ));
                lgwks_std::trace::warn!(%error, "recall gold passage label is not unique");
                return Err(error);
            }
        }
        prepared.push(Question {
            query: question.query,
            expected,
        });
    }
    let positive = prepared
        .iter()
        .filter(|question| question.expected.is_some())
        .count();
    if positive != EXPECTED_QUESTIONS || prepared.len() > MAX_CORPUS_DOCS {
        let error = model("gold needs twenty labelled questions and at most 64 queries");
        lgwks_std::trace::warn!(%error, "recall gold question count refused");
        return Err(error);
    }
    Ok(PreparedGold {
        corpus,
        questions: prepared,
    })
}

/// Store every expected passage once through the public indexing path.
fn store_gold<E: Embedder>(index: &Index<E>, gold: &PreparedGold) -> Result<(), RagError> {
    for passage in &gold.corpus {
        let stored = index.add(&Doc::new(&passage.id, &passage.title, &passage.text))?;
        assert_eq!(
            stored, 1,
            "{}: the whole expected passage must be stored once",
            passage.id
        );
    }
    Ok(())
}

/// Open one owned tenant and share its corpus and bound with the shipped path.
fn open_gold<E: Embedder>(
    gold: &PreparedGold,
    embedder: E,
    name: &str,
) -> Result<(Scratch, Index<E>), RagError> {
    let scratch = scratch(name)?;
    let index = Index::open(
        &scratch.join("me.sqlite"),
        common::engine(&scratch)?,
        embedder,
    )?
    .max_passages(MAX_CORPUS_DOCS.saturating_mul(2));
    store_gold(&index, gold)?;
    Ok((scratch, index))
}

/// Count the first relevant passage in the returned, passage-ordered results.
fn relevant_rank(expected: &BoundedRegex, hits: &[Hit]) -> Result<Option<usize>, RagError> {
    for (position, hit) in hits.iter().enumerate() {
        if expected.is_match(hit.passage()).map_err(model)? {
            return Ok(Some(position.saturating_add(1)));
        }
    }
    Ok(None)
}

/// Execute and observe every gold query, without learning from the labels.
fn evaluate<E: Embedder>(index: &Index<E>, gold: &PreparedGold) -> Result<Recall, RagError> {
    let mut recall = Recall::default();
    let mut output = std::io::stdout().lock();
    for _round in 0..QUERY_ROUNDS {
        for question in &gold.questions {
            let (hits, elapsed) = timing::search(index, &question.query, TOP_TEN)?;
            recall.latency.push(elapsed);
            if hits.iter().any(|hit| !hit.score().is_finite()) {
                let error = model("a query returned a non-finite score");
                lgwks_std::trace::warn!(%error, query = %question.query, "retrieval returned non-finite scores");
                return Err(error);
            }
            let Some(expected) = question.expected.as_ref() else {
                recall.unrelated = recall.unrelated.saturating_add(1);
                if !hits.is_empty() {
                    recall.unrelated_with_hits = recall.unrelated_with_hits.saturating_add(1);
                }
                continue;
            };
            recall.labelled = recall.labelled.saturating_add(1);
            let rank = relevant_rank(expected, &hits)?;
            if rank.is_some_and(|position| position == 1) {
                recall.first = recall.first.saturating_add(1);
            }
            if rank.is_some_and(|position| position <= TOP_FIVE) {
                recall.fifth = recall.fifth.saturating_add(1);
            }
            recall.reciprocal_ranks += match rank {
                Some(position) => f64::from(u16::try_from(position).map_err(model)?).recip(),
                None => 0.0,
            };
            writeln!(output, "recall {:?}: rank={rank:?}", question.query).map_err(common::io)?;
        }
    }
    Ok(recall)
}

/// Recall, reciprocal-rank and search latency measurements in their user units.
fn report(recall: &mut Recall) -> Result<(), RagError> {
    report_to(recall, &mut std::io::stdout().lock())
}

/// Write the observed counts and latency quantiles to the caller's output.
fn report_to(recall: &mut Recall, output: &mut impl Write) -> Result<(), RagError> {
    let count = f64::from(recall.labelled);
    let mrr = recall.reciprocal_ranks / count;
    writeln!(
        output,
        "recall: n={} recall@1={:.3} recall@5={:.3} MRR={:.3}",
        recall.labelled,
        f64::from(recall.first) / count,
        f64::from(recall.fifth) / count,
        mrr
    )
    .map_err(common::io)?;
    writeln!(
        output,
        "nothing-relevant: n={} with_hits={} (diagnostic; calibrated floor belongs to #1319)",
        recall.unrelated, recall.unrelated_with_hits
    )
    .map_err(common::io)?;
    recall.latency.sort();
    let at = |percentile: usize| {
        recall
            .latency
            .len()
            .saturating_mul(percentile)
            .saturating_div(100)
            .min(recall.latency.len().saturating_sub(1))
    };
    writeln!(
        output,
        "search latency: n={} p50={:?} p95={:?} p99={:?}",
        recall.latency.len(),
        recall.latency.get(at(50)),
        recall.latency.get(at(95)),
        recall.latency.get(at(99))
    )
    .map_err(common::io)
}

/// The same quality floors reject both a weaker real model and random vectors.
fn recall_floors(recall: &Recall) -> Result<(), RagError> {
    if recall.labelled != 100 || recall.unrelated != 15 || recall.latency.len() != 115 {
        let error = model(
            "recall gate did not record all one hundred labelled queries, fifteen unrelated queries and 115 timings",
        );
        lgwks_std::trace::warn!(%error, labelled = recall.labelled, unrelated = recall.unrelated, timings = recall.latency.len(), "recall measurements are incomplete");
        return Err(error);
    }
    let count = f64::from(recall.labelled);
    let first = f64::from(recall.first) / count;
    let fifth = f64::from(recall.fifth) / count;
    let mrr = recall.reciprocal_ranks / count;
    if first < RECALL_AT_1_FLOOR || fifth < RECALL_AT_5_FLOOR || mrr < MRR_FLOOR {
        let error = model(format!(
            "recall gate failed: recall@1={first:.3} recall@5={fifth:.3} MRR={mrr:.3}"
        ));
        lgwks_std::trace::warn!(%error, recall_at_one = first, recall_at_five = fifth, mrr, "retrieval quality floors refused");
        return Err(error);
    }
    Ok(())
}

/// A random-vector embedder must fail the real corpus gate, on every run.
#[test]
fn sim_random_vector_embedder_fails_recall_gate() -> Result<(), RagError> {
    let gold = gold()?;
    let (_scratch, index) = open_gold(&gold, RandomVectors, "recall-random")?;
    let mut recall = evaluate(&index, &gold)?;
    report(&mut recall)?;
    assert_eq!(recall.labelled, 100, "all twenty labels ran five times");
    assert_eq!(
        recall.unrelated, 15,
        "all three negative queries ran five times"
    );
    assert_eq!(
        recall.first, 30,
        "the six random first-place hits count five times"
    );
    assert_eq!(
        recall.fifth, 70,
        "a fifth-place hit counts, and a sixth-place miss does not"
    );
    assert!(
        (recall.reciprocal_ranks - 45.630_952_380_952_39).abs() < 1e-9,
        "the measured random ranks give MRR 0.456310: {}",
        recall.reciprocal_ranks
    );
    assert!(
        matches!(recall_floors(&recall), Err(RagError::Model { .. })),
        "random vectors must be refused by the actual recall floors"
    );
    Ok(())
}

/// The shipped model must find the labelled passages within the measured floors.
///
/// Measured through `lgwks-box` on 2026-12-21: twenty questions, five passes,
/// 100/100 at rank one and rank five, MRR 1.000. The model id was
/// `model2vec:dc0b3b2bad7365d9`. Search latency over 115 queries was p50
/// 8.543 ms, p95 13.070 ms, p99 14.496 ms. The 0.95 floors leave one
/// question's rank-one reward as margin.
/// Model source: <https://huggingface.co/minishlab/potion-retrieval-32M>.
/// RRF follows Cormack, Clarke and Buettcher, SIGIR 2009, `1/(60 + rank)`.
/// The test fetches the model into its own directory, which Drop removes.
#[test]
fn sim_shipped_embedder_meets_recall_floors() -> Result<(), RagError> {
    let gold = gold()?;
    let scratch = scratch("recall-model")?;
    let started = timing::Timer::start();
    let model = StaticEmbedder::fetch(
        "https://huggingface.co",
        DEFAULT_MODEL,
        &scratch.join("models"),
    )?;
    writeln!(
        std::io::stdout().lock(),
        "shipped model: {model:?}; fetch_and_load={:?}",
        started.elapsed()
    )
    .map_err(common::io)?;
    let index = Index::open(&scratch.join("me.sqlite"), common::engine(&scratch)?, model)?
        .max_passages(MAX_CORPUS_DOCS.saturating_mul(2));
    store_gold(&index, &gold)?;
    let mut recall = evaluate(&index, &gold)?;
    report(&mut recall)?;
    recall_floors(&recall)
}

/// Complete perfect metrics for testing one changed field at a time.
fn perfect_recall() -> Recall {
    Recall {
        labelled: 100,
        first: 100,
        fifth: 100,
        reciprocal_ranks: 100.0,
        unrelated: 15,
        latency: vec![Duration::ZERO; 115],
        ..Recall::default()
    }
}

/// Check each metric's boundary independently, so one failing floor cannot be hidden.
#[test]
fn sim_recall_floors_reject_each_regression_at_the_boundary() {
    let mut boundary = perfect_recall();
    boundary.first = 95;
    boundary.fifth = 95;
    boundary.reciprocal_ranks = 95.0;
    assert!(
        recall_floors(&boundary).is_ok(),
        "all three metrics exactly at the floor pass"
    );
    for (first, fifth, reciprocal_ranks, metric) in [
        (94, 100, 100.0, "recall at one"),
        (100, 94, 100.0, "recall at five"),
        (100, 100, 94.0, "mean reciprocal rank"),
    ] {
        let mut case = perfect_recall();
        case.first = first;
        case.fifth = fifth;
        case.reciprocal_ranks = reciprocal_ranks;
        assert!(
            matches!(recall_floors(&case), Err(RagError::Model { .. })),
            "{metric} below its floor must fail while both other metrics pass"
        );
    }
    for labelled in [99, 101] {
        let mut incomplete = perfect_recall();
        incomplete.labelled = labelled;
        incomplete.first = labelled;
        incomplete.fifth = labelled;
        incomplete.reciprocal_ranks = f64::from(labelled);
        assert!(
            matches!(recall_floors(&incomplete), Err(RagError::Model { .. })),
            "{labelled} samples cannot stand in for one hundred"
        );
    }
    for (unrelated, samples) in [(14, 115), (15, 114), (15, 116)] {
        let mut incomplete = perfect_recall();
        incomplete.unrelated = unrelated;
        incomplete.latency.resize(samples, Duration::ZERO);
        assert!(
            matches!(recall_floors(&incomplete), Err(RagError::Model { .. })),
            "{unrelated} negatives and {samples} timings cannot stand in for every query"
        );
    }
}

/// Check the printed denominators, unrelated count and sorted latency quantiles.
#[test]
fn sim_recall_report_counts_every_query_and_latency_quantile() -> Result<(), RagError> {
    let mut recall = perfect_recall();
    recall.first = 95;
    recall.fifth = 95;
    recall.reciprocal_ranks = 95.0;
    recall.unrelated_with_hits = 3;
    recall.latency = (1..=115).rev().map(Duration::from_millis).collect();
    let mut output = Vec::new();
    report_to(&mut recall, &mut output)?;
    let output = String::from_utf8(output).map_err(model)?;
    assert!(
        output.contains("recall: n=100 recall@1=0.950 recall@5=0.950 MRR=0.950\n"),
        "every labelled sample has the same denominator: {output}"
    );
    assert!(
        output.contains("nothing-relevant: n=15 with_hits=3"),
        "the printed negative count is observed, not copied from the labelled count: {output}"
    );
    assert!(
        output.contains("search latency: n=115 p50=Some(58ms) p95=Some(110ms) p99=Some(114ms)"),
        "latency includes all searches and the sorted floor-rank quantiles: {output}"
    );
    Ok(())
}
