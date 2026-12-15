# lgwks_rag invariants

The rules of `lgwks_rag`, one short line each: rule · why · enforced by. They are part of the register
[`INVARIANTS.md`](../../INVARIANTS.md) opens, and ADR 0121 holds the reasoning.

- **INV-RAG-1** BM25 and dense lists fuse by reciprocal rank: a score is the sum of 1/(60 + rank) plus at most 0.01 of profile lift. · why: exact codes and paraphrases both rank · enforced by: `sim_rag_hybrid_finds_exact_and_paraphrase`, `sim_rank_scores_follow_reciprocal_rank_fusion`
- **INV-RAG-2** Query text is always quoted FTS5 data, never syntax. · why: injection · enforced by: `sim_rag_hybrid_finds_exact_and_paraphrase`
- **INV-RAG-3** An index opened with another model is refused. · why: vectors are not comparable · enforced by: `sim_rag_reopen_persists_and_refuses_another_model`
- **INV-RAG-4** The profile leaves only as an authenticated sealed blob. · why: the company never reads it · enforced by: `sim_rag_profile_reranks_locally_and_syncs_only_sealed`
- **INV-RAG-5** A model download is kept only from a 200 over https at every hop; a cached model that will not load is fetched once more. · why: weight swap by downgrade, cut downloads · enforced by: `downloads_need_https_at_every_hop_and_a_200`, `static_embedder_runs_a_real_model2vec_layout`
- **INV-RAG-6** A 4 MiB document, a full dense pool and a freed slot hold at the exact edge; a title is at most 256 characters. · why: memory bounds · enforced by: `sim_rank_bounds_hold_at_their_edges`, `sim_rank_dense_pool_holds_only_related_passages_up_to_its_size`, `sim_rank_titles_are_capped_and_a_late_small_handle_refuses_a_full_file`
- **INV-RAG-7** Handles on one file share one limit under BEGIN IMMEDIATE, see each other's commits, never load past their own limit, and lose no profile event. · why: an app and a sync daemon at once · enforced by: `sim_rank_two_handles_share_one_limit_and_one_view`, `sim_rank_a_handle_never_loads_past_its_own_limit`, `concurrent_learns_on_two_handles_lose_no_event`
