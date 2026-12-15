# ADR 0126: lgwks_rag runs on Qdrant server and Qdrant Edge, synced per tenant

Status: **accepted**, 2026-12-15.
Approved-By: AskUserQuestion e79bb984-b98c-56fd-98fd-a297b5fec20d/toolu_01XDUrzFt2uimesq6NaC9scB
Director answer: "Accept ADR 0126 (Recommended)"
Node: rag
Decision: `lgwks_rag` 0.2.0 stores and searches through Qdrant: a server over REST, and Qdrant Edge in process on a device, synced per tenant; the models and the engine are settings.
Candidates: our own engine (2 to 4 days to a first merge, weeks to parity, kept forever: estimate); LanceDB 0.42.1 (one `connect(uri)`, 57 required direct dependencies, no offline device copy); Qdrant server plus Edge with our sync (88 direct dependencies, 43 already in the lock).
Reverses when: a sync simulation loses or resurrects a document, or our layer runs any metric under 0.99 of raw Qdrant on the same runner.

Stakeholders: the Director; every app that searches its user's own data; the user whose device works offline; the
operator who runs one Qdrant server for many tenants.
Concerns: a primitive we must maintain; a device that cannot search offline; a server copy and a device copy that
disagree; private text sent to a model the developer did not mean to use.
Requirements: R6, R11, R12
Viewpoint: the crate-and-capability viewpoint: each crate, the storefront features it selects, its bounds.
Elements and relations: `lgwks_rag`; a Qdrant server reached through `lgwks_std::http`; `qdrant-edge` through the
storefront's `edge` feature; `lgwks_search`, which reads the same model settings for its answer model.

## Context

The Director asked for compute kept apart from the work, any model by choice, and Google's reach: everything to
everyone in a millisecond. ADR 0121 built FTS5, a brute-force vector scan and RRF by hand: p50 23 ms, p99 62 ms
over 1,980 READMEs, recall@10 16 of 20, which is its own reversal line. The Director then ruled: "I don't want you
rebuilding primitives here. Rag is not a moat for us, but as a framework we need to provide something. So low
maintenance is key."

What would Apple do? Ship one setting and keep everything behind it invisible: the device works offline, the cloud
copy syncs on its own, and nobody picks a mode.

## Decision

1. The engine is a setting, `LGWKS_RAG_ENGINE`: `qdrant:<url>` for a server, `edge:<dir>` for in-process Qdrant
   Edge. Both run hybrid search the Qdrant way: a dense prefetch and Qdrant's BM25, fused by RRF.
2. A tenant is a shard key on the server. A device holds two Edge shards: a mirror that the tenant's partial
   snapshots refresh, and a local shard that takes writes offline. A write survives `kill -9` and uploads once
   under a stable point id. It leaves the local shard only after a snapshot shows it on the server. One
   `Index::search` merges both shards, and a delete stays hidden until the server confirms it.
3. Models are settings: `LGWKS_RAG_EMBED_*` (Model2Vec in process, or any OpenAI-compatible `/embeddings`) and
   `LGWKS_RAG_RERANK_*` (none, or a `/rerank` endpoint). `lgwks_search` reads the same kind for its answer model.
   No model is chosen silently. The README says what leaves the device for each choice.
4. Our chunker and the sealed private profile stay. Our FTS5 tables, vector scan and RRF are deleted.

## Alternatives rejected

- **Our own engine.** Qdrant holds about 650,000 lines of Rust and Lance about 2,000,000 (GitHub byte counts over
  35 bytes a line). A subset is days to build and ours to maintain forever.
- **LanceDB.** One library for a folder or a bucket, but a device holds no offline copy, and a bucket read costs
  tens of milliseconds without a local cache (estimate).
- **A key under `lgwks_auth`.** It holds post-quantum signing and identity, with no network or model code.

## Consequences

- The frontier is measured, not quoted: published Qdrant p99 at 1M vectors ranges from 4.8 ms to 25 ms across
  reports, so ticket 5 runs raw Qdrant and our layer on the same GitHub-hosted runner, and the target is 1.07 of it.
- `qdrant-edge` adds 45 direct dependencies the lock lacks (measured 2026-12-15), behind the `edge` feature.
- The sync layer, about 1,500 to 2,500 lines (estimate), is ours.

## Correspondence

Supersedes ADR 0121 decision 2 for `lgwks_rag`. Relates to ADR 0124: `edge` is a feature of the storefront.

## Verification

Each ticket lands its simulations in `crates/lgwks-rag/tests/`, and `crates/lgwks-rag/INVARIANTS.md` names them.
The hosted bench of ticket 5 holds the reversal line.
