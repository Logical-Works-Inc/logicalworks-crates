//! Simulations of how the index scores, bounds and reranks, at the exact
//! edges where an off-by-one or a swapped operator would change what a user
//! sees.
//!
//! Requirement (ADR 0001): reciprocal rank fusion with k = 60 (Cormack, Clarke
//! and Buettcher, SIGIR 2009) plus a small profile lift; every bound refuses
//! one past its limit and accepts the limit itself.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{model_files, open, scratch, tiny_model};
use lgwks_rag::{Doc, Embedder, Hit, RagError, StaticEmbedder, passages};

/// Equal within float rounding.
fn close(left: f32, right: f32) -> bool {
    (left - right).abs() < 1e-6
}

#[test]
fn sim_rank_scores_follow_reciprocal_rank_fusion() -> Result<(), RagError> {
    let dir_rrf = scratch("rrf")?;
    let index = open(&dir_rrf)?;
    index.add(&Doc::new("a", "Alpha title", "alpha beta"))?;
    let hits = index.search("alpha beta", 5)?;
    assert_eq!(hits.len(), 1, "one document");
    assert_eq!(
        hits.first().map(Hit::title),
        Some("Alpha title"),
        "its title"
    );
    let plain = hits.first().map(Hit::score);
    assert!(
        plain.is_some_and(|score| close(score, 2.0 / 61.0)),
        "first in both lists, no profile: 1/61 + 1/61, got {plain:?}"
    );
    index.learn("alpha beta")?;
    let lifted = index.search("alpha beta", 5)?.first().map(Hit::score);
    assert!(
        lifted.is_some_and(|score| score > 2.0 / 61.0 && score < 2.0 / 61.0 + 0.011),
        "a matching profile lifts by at most its weight, got {lifted:?}"
    );
    Ok(())
}

#[test]
fn sim_rank_dense_pool_holds_only_related_passages_up_to_its_size() -> Result<(), RagError> {
    let dir_dense_pool = scratch("dense-pool")?;
    let index = open(&dir_dense_pool)?;
    index.add(&Doc::new("z", "Zulu", "zulu"))?;
    index.add(&Doc::new("a", "Alpha", "alpha"))?;
    let ids: Vec<String> = index
        .search("alpha", 5)?
        .iter()
        .map(|hit| hit.doc_id().to_owned())
        .collect();
    assert_eq!(
        ids,
        ["a"],
        "a passage sharing nothing with the query never ranks"
    );
    // The dense pool for top 1 is 64 passages: exactly 64 related ones fill
    // it to the edge, and the cut must not run past the end.
    for number in 0..63 {
        index.add(&Doc::new(
            &format!("n{number}"),
            "",
            &format!("alpha n{number}"),
        ))?;
    }
    assert_eq!(
        index.search("alpha", 1)?.len(),
        1,
        "a full pool cut to top 1"
    );
    Ok(())
}

#[test]
fn sim_rank_bounds_hold_at_their_edges() -> Result<(), RagError> {
    let dir = scratch("rank-edges")?;
    let index = open(&dir)?.max_passages(1);
    assert!(format!("{index:?}").contains("wordhash-v1"), "{index:?}");
    let limit = 4_194_304;
    assert!(
        index.add(&Doc::new("big", "", &"x".repeat(limit)))? > 0,
        "4 MiB fits"
    );
    assert!(index.remove("big")?, "removed");
    let over = index.add(&Doc::new(
        "bigger",
        "",
        &"x".repeat(limit.saturating_add(1)),
    ));
    assert!(matches!(over, Err(RagError::Input { .. })), "one byte over");
    // The removed passage no longer counts against the limit of one.
    assert!(
        index.add(&Doc::new("next", "Next", "after removal"))? > 0,
        "room again"
    );
    let refused = index.search("q", 0).map(|hits| hits.len());
    assert!(
        matches!(refused, Err(ref error) if error.to_string().contains("top must be 1 to 100")),
        "{refused:?}"
    );
    assert_eq!(
        passages("aaa bbb", 7, 0),
        ["aaa bbb"],
        "a passage of exactly the budget is one passage"
    );
    Ok(())
}

#[test]
fn sim_rank_rerank_skips_work_without_a_profile_and_keeps_order() -> Result<(), RagError> {
    let dir_rerank = scratch("rerank")?;
    let index = open(&dir_rerank)?;
    let items = || vec!["zulu one", "zulu two", "alpha"];
    let calls = AtomicUsize::new(0);
    let text = |item: &&str| {
        calls.fetch_add(1, Ordering::SeqCst);
        (*item).to_owned()
    };
    assert_eq!(
        index.rank(items(), text)?,
        items(),
        "no profile, same order"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "and nothing embedded");
    index.learn("alpha")?;
    assert_eq!(
        index.rank(items(), |item| (*item).to_owned())?,
        ["alpha", "zulu one", "zulu two"],
        "the liked item rises; the others keep their order"
    );
    Ok(())
}

#[test]
fn static_embedder_ids_and_empty_tables() -> Result<(), RagError> {
    let dir = scratch("m2v-ids")?;
    let (left, right) = (dir.join("left"), dir.join("right"));
    tiny_model(&left, [9.0, 9.0, 1.0, 0.0, 0.0, 1.0])?;
    tiny_model(&right, [9.0, 9.0, 0.0, 1.0, 1.0, 0.0])?;
    let (left, right) = (StaticEmbedder::load(&left)?, StaticEmbedder::load(&right)?);
    assert_ne!(left.id(), right.id(), "other weights, other id");
    assert!(format!("{left:?}").contains(left.id()), "{left:?}");
    for shape in ["[0,2]", "[5,0]"] {
        let empty = dir.join(shape.replace([',', '[', ']'], ""));
        model_files(&empty, shape, &[])?;
        assert!(
            matches!(StaticEmbedder::load(&empty), Err(RagError::Model { ref cause }) if cause.contains("empty")),
            "a {shape} table is refused as empty"
        );
    }
    Ok(())
}

#[test]
fn sim_rank_two_handles_share_one_limit_and_one_view() -> Result<(), RagError> {
    // An app and a sync daemon open one file at once: the passage limit is
    // the file's, and each handle's dense search sees the other's commits.
    let dir = scratch("two-handles")?;
    let app = open(&dir)?.max_passages(2);
    let daemon = open(&dir)?.max_passages(2);
    app.add(&Doc::new("one", "One", "alpha"))?;
    daemon.add(&Doc::new("trip", "Trip", "our flight leaves at nine"))?;
    assert!(
        matches!(
            app.add(&Doc::new("three", "Three", "charlie")),
            Err(RagError::Input { .. })
        ),
        "the file holds its two passages, whichever handle wrote them"
    );
    // "plane" shares no word with the passage, so only the dense list, and
    // so only a fresh snapshot, can find it.
    let ids: Vec<String> = app
        .search("plane", 5)?
        .iter()
        .map(|hit| hit.doc_id().to_owned())
        .collect();
    assert_eq!(
        ids,
        ["trip"],
        "the app sees the daemon's passage by meaning"
    );
    assert!(daemon.remove("trip")?, "removed by the daemon");
    assert!(app.search("plane", 5)?.is_empty(), "and gone for the app");
    assert!(
        app.add(&Doc::new("three", "Three", "charlie"))? > 0,
        "room again"
    );
    Ok(())
}

#[test]
fn sim_rank_a_handle_never_loads_past_its_own_limit() -> Result<(), RagError> {
    // A small device's handle bounds its memory even when a bigger handle
    // filled the file: it refuses to load the third passage, not crash.
    let dir = scratch("small-handle")?;
    let big = open(&dir)?.max_passages(3);
    let small = open(&dir)?.max_passages(2);
    big.add(&Doc::new("one", "", "alpha"))?;
    big.add(&Doc::new("two", "", "alpha two"))?;
    assert_eq!(
        small.search("alpha", 5)?.len(),
        2,
        "two passages fit its limit"
    );
    big.add(&Doc::new("three", "", "alpha three"))?;
    assert!(
        matches!(small.search("alpha", 5), Err(RagError::Store { .. })),
        "three passages are past the small handle's limit"
    );
    Ok(())
}

#[test]
fn sim_rank_titles_are_capped_and_a_late_small_handle_refuses_a_full_file() -> Result<(), RagError>
{
    // A title is prefixed to every passage before embedding: past 256
    // characters it would crowd out the body and multiply memory per passage.
    let dir = scratch("late-small")?;
    let big = open(&dir)?;
    assert!(
        big.add(&Doc::new("t256", &"é".repeat(256), "alpha"))? > 0,
        "256 characters fit"
    );
    assert!(
        matches!(
            big.add(&Doc::new("t257", &"t".repeat(257), "alpha")),
            Err(RagError::Input { .. })
        ),
        "a 257-character title is refused"
    );
    big.add(&Doc::new("two", "", "alpha two"))?;
    big.add(&Doc::new("three", "", "alpha three"))?;
    // Opened after the file filled: its limit must hold from the first call.
    let small = open(&dir)?.max_passages(2);
    assert!(
        matches!(small.search("alpha", 5), Err(RagError::Store { .. })),
        "a handle never holds more passages than its limit"
    );
    Ok(())
}

/// A NUL inside a title or text never makes two documents hash alike: the
/// edited document is indexed again, not skipped as unchanged (an ambiguous
/// concatenation, the canonical-encoding rule of RFC 8785 section 3.2.2;
/// risk review round 6 of PR 13).
#[test]
fn sim_rank_a_nul_never_makes_two_documents_look_unchanged() -> Result<(), RagError> {
    let dir = scratch("nul-hash")?;
    let index = open(&dir)?;
    assert!(
        index.add(&Doc::new("doc", "a\0b", "c"))? > 0,
        "first version"
    );
    assert!(
        index.add(&Doc::new("doc", "a", "b\0c"))? > 0,
        "a moved NUL is a new version"
    );
    assert_eq!(
        index.add(&Doc::new("doc", "a", "b\0c"))?,
        0,
        "the same version is skipped"
    );
    Ok(())
}
