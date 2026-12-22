//! Simulations of the index through its public API, on a loopback Qdrant double.
//!
//! Requirement (ADR 0001): hybrid retrieval finds a passage by exact word
//! (BM25) and by meaning (dense), fused by reciprocal rank (Cormack, Clarke and
//! Buettcher, SIGIR 2009); the profile reranks on the device and leaves it only
//! sealed (ChaCha20-Poly1305, RFC 8439), so a tampered or wrongly keyed blob is
//! refused rather than read.

mod common;
mod model;
#[path = "common/word_hash.rs"]
mod word_hash;

use common::{engine, io, scratch};
use lgwks_rag::{
    DEFAULT_MODEL, Doc, Embedder, Hit, Index, RagError, SealKey, StaticEmbedder, passages,
};
use model::tiny_model;
use word_hash::{WordHash, open};

#[test]
fn sim_rag_hybrid_finds_exact_and_paraphrase() -> Result<(), RagError> {
    let dir_hybrid = scratch("hybrid")?;
    let index = open(&dir_hybrid)?;
    index.add(&Doc::new(
        "trip",
        "Lisbon trip",
        "Our flight to Lisbon leaves at nine from gate B12.",
    ))?;
    index.add(&Doc::new(
        "bake",
        "Bread",
        "Knead the dough, rest it an hour, bake at 230 degrees.",
    ))?;
    index.add(&Doc::new(
        "tax",
        "Taxes",
        "File the T4 slips before April 30 with the CRA.",
    ))?;

    let exact: Vec<Hit> = index.search("B12", 3)?;
    assert_eq!(
        exact.first().map(|hit| hit.doc_id()),
        Some("trip"),
        "BM25 finds the gate code"
    );
    let meaning: Vec<Hit> = index.search("when does my plane go", 3)?;
    let ranked: Vec<(&str, f32)> = meaning
        .iter()
        .map(|hit| (hit.doc_id(), hit.score()))
        .collect();
    assert_eq!(
        meaning.first().map(|hit| hit.doc_id()),
        Some("trip"),
        "dense finds the paraphrase: {ranked:?}"
    );
    assert!(
        meaning.iter().all(|hit| hit.score() > 0.0),
        "fused scores are positive"
    );
    for hostile in [
        "\"unbalanced",
        "NEAR(a b",
        "*",
        "a OR OR b",
        "'; DROP TABLE chunks; --",
        "",
    ] {
        assert!(
            index.search(hostile, 3).is_ok(),
            "{hostile:?} is data, never syntax"
        );
    }
    assert!(
        matches!(index.search("x", 0), Err(RagError::Input { .. })),
        "k = 0 refused"
    );
    Ok(())
}

#[test]
fn sim_rag_add_is_idempotent_replace_and_remove_hold() -> Result<(), RagError> {
    let dir_idem = scratch("idem")?;
    let index = open(&dir_idem)?;
    let doc = Doc::new("n1", "Note", "alpha beta gamma");
    assert!(index.add(&doc)? > 0, "first add stores passages");
    assert_eq!(index.add(&doc)?, 0, "same content again stores nothing");
    index.add(&Doc::new("n1", "Note", "delta epsilon"))?;
    assert!(
        index
            .search("alpha", 5)?
            .iter()
            .all(|hit| !hit.passage().contains("alpha")),
        "replaced text is gone from both retrievers"
    );
    let found = index.search("delta", 5)?;
    assert!(
        matches!(found.as_slice(), [hit] if hit.doc_id() == "n1" && hit.passage().contains("delta")),
        "new text is found once: {found:?}"
    );
    assert!(index.remove("n1")?, "remove reports it held the doc");
    assert!(!index.remove("n1")?, "a second remove is a no-op");
    assert!(index.search("delta", 5)?.is_empty(), "removed doc is gone");
    let huge = "word ".repeat(2_000_000);
    assert!(
        matches!(
            index.add(&Doc::new("big", "Big", &huge)),
            Err(RagError::Input { .. })
        ),
        "oversized doc refused"
    );
    Ok(())
}

#[test]
fn sim_rag_reopen_persists_and_refuses_another_model() -> Result<(), RagError> {
    let dir = scratch("reopen")?;
    open(&dir)?.add(&Doc::new(
        "k",
        "Keys",
        "The spare key is under the blue pot.",
    ))?;
    let again = open(&dir)?;
    assert_eq!(again.search("spare key", 1)?.len(), 1, "survives a restart");
    let other = Index::open(
        &dir.join("me.sqlite"),
        engine(&dir)?,
        WordHash::named("other-model"),
    );
    assert!(
        matches!(other, Err(RagError::ModelMismatch { .. })),
        "vectors from another model are refused"
    );
    // Another device file may hold another model: it gets its own collection,
    // even when its id differs from the last only by a mapped character.
    for (file, model) in [
        ("other", "other-model"),
        ("under", "wordhash_v1"),
        ("slash", "wordhash/v1"),
    ] {
        let elsewhere = Index::open(
            &dir.join(format!("{file}.sqlite")),
            engine(&dir)?,
            WordHash::named(model),
        )?;
        assert!(
            elsewhere.search("spare key", 5)?.is_empty(),
            "{model} reads its own collection, never another model's"
        );
        elsewhere.add(&Doc::new(model, "Keys", "The spare key is in the car."))?;
    }
    Ok(())
}

#[test]
fn sim_rag_profile_reranks_locally_and_syncs_only_sealed() -> Result<(), RagError> {
    let dir_profile = scratch("profile")?;
    let index = open(&dir_profile)?;
    let web = vec![
        "Stock market news today",
        "Best pasta recipes for dinner",
        "Weather in Toronto",
    ];
    let neutral = index.rank(web.clone(), |item| (*item).to_owned())?;
    assert_eq!(neutral, web, "no profile, order unchanged");
    for _ in 0..5 {
        index.learn("cooking recipe dinner food")?;
    }
    let personal = index.rank(web.clone(), |item| (*item).to_owned())?;
    assert_eq!(
        personal.first(),
        Some(&"Best pasta recipes for dinner"),
        "the cook sees food first"
    );

    let key = SealKey::from_bytes([7; 32]);
    let blob = index.export_profile(&key)?;
    assert!(
        !blob.windows(4).any(|window| window == b"food"),
        "no plaintext in the blob"
    );
    let dir_profile_import = scratch("profile-import")?;
    let fresh = open(&dir_profile_import)?;
    fresh.import_profile(&blob, &key)?;
    assert_eq!(
        fresh.rank(web, |item| (*item).to_owned())?,
        personal,
        "sync carries the profile"
    );

    let wrong = fresh.import_profile(&blob, &SealKey::from_bytes([8; 32]));
    assert!(matches!(wrong, Err(RagError::Sealed)), "wrong key refused");
    let (first, second) = (SealKey::generate()?, SealKey::generate()?);
    let sealed = index.export_profile(&first)?;
    assert!(
        matches!(
            fresh.import_profile(&sealed, &second),
            Err(RagError::Sealed)
        ),
        "two generated keys differ, so one cannot open the other's blob"
    );
    fresh.import_profile(&sealed, &first)?;
    assert_ne!(
        index.export_profile(&first)?,
        sealed,
        "each seal takes a fresh nonce, so equal profiles never seal alike"
    );
    // A sync server replaying the five-event blob after the device learned a
    // sixth event is refused, and the profile keeps the sixth.
    fresh.learn("cooking recipe dinner food")?;
    let replayed = fresh.import_profile(&blob, &key);
    assert!(
        matches!(
            replayed,
            Err(RagError::Stale {
                held: 6,
                offered: 5
            })
        ),
        "a replayed older blob is refused, got {replayed:?}"
    );
    for position in [0, blob.len().midpoint(0), blob.len().saturating_sub(1)] {
        let mut tampered = blob.clone();
        if let Some(byte) = tampered.get_mut(position) {
            *byte ^= 0x01;
        }
        assert!(
            fresh.import_profile(&tampered, &key).is_err(),
            "a flipped byte at {position} is refused"
        );
    }
    assert!(
        format!("{key:?}").contains("redacted"),
        "the key never prints"
    );
    Ok(())
}

#[test]
fn sim_rag_concurrent_readers_beside_a_writer() -> Result<(), RagError> {
    let dir_concurrent = scratch("concurrent")?;
    let index = open(&dir_concurrent)?;
    index.add(&Doc::new("seed", "Seed", "seed passage about a river"))?;
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            (0..50).try_for_each(|step| {
                index
                    .add(&Doc::new(
                        &format!("d{step}"),
                        "Doc",
                        &format!("river number {step} flows"),
                    ))
                    .map(|stored| assert!(stored > 0, "each doc stores a passage"))
            })
        });
        let readers: Vec<_> = std::iter::repeat_with(|| scope.spawn(|| index.search("river", 10)))
            .take(8)
            .collect();
        for reader in readers {
            assert!(matches!(reader.join(), Ok(Ok(_))), "readers never fail");
        }
        assert!(matches!(writer.join(), Ok(Ok(()))), "writer finishes");
    });
    assert_eq!(
        index.search("river", 100)?.len(),
        51,
        "every doc is searchable"
    );
    Ok(())
}

#[test]
fn passages_break_on_whitespace_with_overlap() {
    assert_eq!(
        passages("one two three four five", 10, 5),
        ["one two", "two three", "three four", "four five"],
        "overlap carries the last word"
    );
    assert!(passages("   ", 10, 2).is_empty(), "blank gives nothing");
    assert_eq!(
        passages("supercalifragilistic", 5, 2),
        ["supercalifragilistic"],
        "a long word is never cut"
    );
    assert_eq!(
        passages("héllo wörld", 5, 0),
        ["héllo", "wörld"],
        "widths count characters, not bytes"
    );
}

#[test]
fn static_embedder_runs_a_real_model2vec_layout() -> Result<(), RagError> {
    let cache = scratch("m2v")?;
    // `fetch` keeps `owner/name` under `owner/name`; files already there are
    // loaded without touching the network.
    let dir = cache.join("test").join("tiny");
    std::fs::create_dir_all(&dir).map_err(io)?;
    for (hub, model, why) in [
        ("http://hub.example", DEFAULT_MODEL, "plain http"),
        (
            "https://user@hub.example",
            DEFAULT_MODEL,
            "credentials in the URL",
        ),
        ("https://", DEFAULT_MODEL, "no host"),
        (
            "https://hub.example",
            "../escape",
            "a path out of the cache",
        ),
        ("https://hub.example", "owner/..", "a dot-dot name"),
        (
            "https://hub.example",
            "owner/na$me",
            "a shell character in the name",
        ),
        ("https://hub.example", "own er/name", "a space in the owner"),
        ("https://hub.example", "no-slash", "not owner/name"),
    ] {
        assert!(
            matches!(
                StaticEmbedder::fetch(hub, model, &cache),
                Err(RagError::Input { .. })
            ),
            "{why} is refused before any download"
        );
    }
    // Rows: [UNK] = (9, 9), hello = (1, 0), world = (0, 1).
    tiny_model(&dir, [9.0, 9.0, 1.0, 0.0, 0.0, 1.0])?;
    let fetched = StaticEmbedder::fetch("https://hub.invalid", "test/tiny", &cache)?;
    assert_eq!(fetched.dim(), 2, "a cached model loads with no download");
    let model = StaticEmbedder::load(&dir)?;
    assert_eq!(model.dim(), 2, "dimension read from the tensor shape");
    assert_eq!(
        model.id(),
        fetched.id(),
        "the id is the weights' hash, whatever the route"
    );
    // A weights file cut short by a crash is never trusted: fetch goes back
    // to the hub for it (unreachable here) instead of failing forever on load.
    let cut = cache.join("test").join("cut");
    std::fs::create_dir_all(&cut).map_err(io)?;
    tiny_model(&cut, [9.0, 9.0, 1.0, 0.0, 0.0, 1.0])?;
    std::fs::write(cut.join("model.safetensors"), b"\x08\0\0").map_err(io)?;
    assert!(
        matches!(
            StaticEmbedder::fetch("https://hub.invalid", "test/cut", &cache),
            Err(RagError::Fetch { .. })
        ),
        "a cut cached file sends fetch back to the hub"
    );
    // The unknown word comes first, so skipping it must not end the text;
    // special tokens never enter the mean, or the loud rows would show.
    let vectors = model.embed(&["Hello world", "unknownword hello", ""])?;
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let close = |left: f32, right: f32| (left - right).abs() < 1e-5;
    assert!(
        matches!(vectors.as_slice(), [both, _, _] if both.iter().all(|value| close(*value, half))),
        "mean of two rows, normalized: {vectors:?}"
    );
    assert!(
        matches!(vectors.get(1).map(Vec::as_slice), Some(&[first, second]) if close(first, 1.0) && close(second, 0.0)),
        "the unk token is dropped: {vectors:?}"
    );
    assert!(
        matches!(vectors.as_slice(), [_, _, empty] if empty.iter().all(|value| close(*value, 0.0))),
        "empty text is the zero vector: {vectors:?}"
    );
    std::fs::write(
        dir.join("model.safetensors"),
        b"\xff\xff\xff\xff\xff\xff\xff\xffjunk",
    )
    .map_err(io)?;
    assert!(
        matches!(StaticEmbedder::load(&dir), Err(RagError::Model { .. })),
        "a hostile header length is refused"
    );
    Ok(())
}

#[test]
fn sim_rag_bounds_and_removal_hold_at_the_edges() -> Result<(), RagError> {
    let dir_edges = scratch("edges")?;
    let index = open(&dir_edges)?;
    // Ids are 1 to 512 bytes: both ends exactly.
    assert!(
        index.add(&Doc::new(&"i".repeat(512), "Edge", "edge of the id range"))? > 0,
        "a 512-byte id is accepted"
    );
    for (id, why) in [
        (String::new(), "an empty id"),
        ("i".repeat(513), "a 513-byte id"),
    ] {
        assert!(
            matches!(
                index.add(&Doc::new(&id, "T", "text")),
                Err(RagError::Input { .. })
            ),
            "{why} is refused"
        );
    }
    // Removing one doc keeps every other doc's vectors: a dense-only
    // paraphrase still finds the survivor.
    index.add(&Doc::new(
        "trip",
        "Lisbon trip",
        "Our flight to Lisbon leaves at nine.",
    ))?;
    index.add(&Doc::new(
        "bake",
        "Bread",
        "Knead the dough and bake at 230 degrees.",
    ))?;
    assert!(index.remove("bake")?, "bake was held");
    let left: Vec<Hit> = index.search("when does my plane go", 5)?;
    assert_eq!(
        left.first().map(Hit::doc_id),
        Some("trip"),
        "the other doc's vectors survive a removal: {left:?}"
    );
    assert!(
        left.iter().all(|hit| hit.doc_id() != "bake"),
        "the removed doc is gone"
    );
    // Two items are enough to rerank.
    for _ in 0..5 {
        index.learn("cooking recipe dinner food")?;
    }
    let pair = vec!["Weather in Toronto", "Best pasta recipes for dinner"];
    assert_eq!(
        index.rank(pair, |item| (*item).to_owned())?,
        ["Best pasta recipes for dinner", "Weather in Toronto"],
        "a two-item list is reranked by the profile"
    );
    Ok(())
}

#[test]
fn static_embedder_config_and_header_edges() -> Result<(), RagError> {
    let dir = scratch("m2v-edges")?;
    tiny_model(&dir, [0.0, 0.0, 1.0, 0.0, 0.0, 1.0])?;
    let close = |left: f32, right: f32| (left - right).abs() < 1e-5;
    let half = std::f32::consts::FRAC_1_SQRT_2;
    // Model2Vec's documented default: no `normalize` key means unit length.
    for (config, want, why) in [
        (
            r#"{"model_type":"model2vec"}"#,
            half,
            "absent normalize defaults to unit length",
        ),
        (
            r#"{"model_type":"model2vec","normalize":true}"#,
            half,
            "normalize true",
        ),
        (
            r#"{"model_type":"model2vec","normalize":false}"#,
            0.5,
            "normalize false keeps the mean",
        ),
    ] {
        std::fs::write(dir.join("config.json"), config).map_err(io)?;
        let vectors = StaticEmbedder::load(&dir)?.embed(&["hello world"])?;
        assert!(
            matches!(vectors.first().map(Vec::as_slice), Some(&[left, right]) if close(left, want) && close(right, want)),
            "{why}: {vectors:?}"
        );
    }
    std::fs::write(dir.join("config.json"), r#"{"normalize":"yes"}"#).map_err(io)?;
    assert!(
        matches!(StaticEmbedder::load(&dir), Err(RagError::Model { .. })),
        "a non-boolean normalize is refused"
    );
    std::fs::write(dir.join("config.json"), r#"{"normalize":true}"#).map_err(io)?;
    // A header length inside the 16 MiB cap but past the end of the file.
    let mut short = 1_000_u64.to_le_bytes().to_vec();
    short.extend_from_slice(b"{}");
    std::fs::write(dir.join("model.safetensors"), &short).map_err(io)?;
    assert!(
        matches!(StaticEmbedder::load(&dir), Err(RagError::Model { .. })),
        "a header length past the end of the file is refused, never sliced"
    );
    Ok(())
}

#[test]
fn sim_rag_passage_and_rank_limits_refuse_cleanly() -> Result<(), RagError> {
    // A small device bounds its index: three one-passage docs fill it.
    let dir_limits = scratch("limits")?;
    let index = open(&dir_limits)?.max_passages(3);
    for id in ["a", "b", "c"] {
        index.add(&Doc::new(id, "Note", "one short passage"))?;
    }
    assert!(
        matches!(
            index.add(&Doc::new("d", "Note", "one short passage")),
            Err(RagError::Input { .. })
        ),
        "a fourth passage is refused at the limit"
    );
    assert_eq!(
        index.add(&Doc::new("c", "Note", "a different short passage"))?,
        1,
        "replacing a doc at the limit is net zero, so it fits"
    );
    let hits: Vec<Hit> = index.search("short passage", 10)?;
    assert!(
        hits.iter().all(|hit| hit.doc_id() != "d"),
        "the refused doc left nothing behind: {hits:?}"
    );
    assert!(hits.len() <= 3, "three docs, at most three hits");
    let most: Vec<u32> = (0..1_000).collect();
    assert_eq!(
        index.rank(most, |item: &u32| item.to_string())?.len(),
        1_000,
        "1,000 items is the rank bound, accepted"
    );
    let over: Vec<u32> = (0..1_001).collect();
    assert!(
        matches!(
            index.rank(over, |item: &u32| item.to_string()),
            Err(RagError::Input { .. })
        ),
        "1,001 items is refused"
    );
    Ok(())
}

#[test]
fn sim_rag_refuses_an_oversized_query() -> Result<(), RagError> {
    let dir_long_query = scratch("long-query")?;
    let index = open(&dir_long_query)?;
    index.add(&Doc::new("a", "Note", "a short note"))?;
    assert!(
        index.search(&"q".repeat(4_096), 5).is_ok(),
        "4,096 characters is the query bound, accepted"
    );
    assert!(
        matches!(
            index.search(&"é".repeat(4_097), 5),
            Err(RagError::Input { .. })
        ),
        "4,097 characters is refused, counted as chars"
    );
    Ok(())
}
