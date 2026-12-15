# ADR 0121: lgwks_search 0.1.0 and lgwks_rag 0.1.0 join the workspace

Status: **accepted**, 2026-12-14.
Approved-By: AskUserQuestion e79bb984-b98c-56fd-98fd-a297b5fec20d/toolu_01GoTbqdNUeCsj5tX4Am8Spp
Director answer: "Accept ADR 0121 (Recommended)"
Node: search
Decision: one cached API provider behind any JSON spec, and on-device FTS5 BM25 + Model2Vec RRF retrieval with a sealed profile, as two crates here.
Candidates: a self-hosted crawler (73,387 lines to own); one cached API (hit p50 27 µs against 782 ms live); swiftide or rig (a vector server or an async runtime); fastembed + ONNX (a C++ runtime per target); Model2Vec (35.06 MTEB retrieval on any CPU).
Reverses when: cache hit rate < 70% after a week; recall@10 < 0.8.

Stakeholders: the Director; every app that searches the web or its user's own data; the user whose profile stays
on their device.
Concerns: a paid search call made twice; a provider locked in; a personal index the company can read; Microsoft
retired the Bing Search APIs on 2025-08-11.
Requirements: R6, R11, R12
Viewpoint: the crate-and-capability viewpoint: each crate, the storefront features it selects, its bounds.
Elements and relations: `lgwks_search` and `lgwks_rag`; `lgwks_std` (`json`, `hash`, `http`, `random`, `trace`);
the `lgwks_deps` storefront (`sqlite`, `sealed-aead`, `ml-tokenizers`). The live example of `lgwks_search` uses
`lgwks_rag` as a dev-dependency only.

## Context

The Director cut the sentinel repository to two jobs and ordered both moved here as framework crates. Sentinel
held 73,387 Rust lines: a crawler, a SERP scraper and vendored trees. The cut left 6,658 lines in two crates that
use only `lgwks_std` and `lgwks_deps`. Sentinel ADR 0001 holds the research, and this record keeps it short.

## Decision

1. `lgwks_search` searches the web through any provider: a JSON `ProviderSpec` (SearXNG, Brave or any JSON API)
   or `impl Provider`. A shared SQLite cache sits in front of it, keyed by namespace and normalized query, never
   a user. A repeat query by anyone costs no provider call. `Search::answer` gives cited AI answers over any
   OpenAI-compatible model, and caches them.
2. `lgwks_rag` searches the user's own data on the device: SQLite FTS5 BM25 and Model2Vec static embeddings,
   fused by reciprocal rank. A private profile reranks on the device and leaves it only sealed with
   ChaCha20-Poly1305.
3. No provider is chosen. Any provider plugs in, with API security first: https unless loopback, the key from a
   named environment variable and never logged, no redirects, bounded bodies and deadlines.
4. Both crates declare no third-party edge. Both publish 0.1.0 to crates.io on their first merge.

## Alternatives rejected

- **Keep them in sentinel and depend by git.** A second home for framework code, outside every rail here.
- **Fork swiftide or rig.** Each needs a vector server or an async runtime, and adds edges.
- **fastembed with ONNX Runtime.** Better recall, but a C++ runtime per target. Revisit on the line below.
- **Name the RAG crate `lgwks_recall`.** It collides with Microsoft Recall.

## Consequences

- Measured on 2026-12-14 with `cargo run --example live`: a cache hit p50 27 µs against 782 ms live; 32
  concurrent misses on one query made 1 provider call; on-device search over 1,980 READMEs p50 23 ms, p99 62 ms,
  peak RSS 279 MB; recall@10 16 of 20.
- The server still sees query text. An OHTTP relay (RFC 9458) would hide who sent it, and none is built.

## Correspondence

Sentinel ADR 0001 holds the research and the provider answer. Refines ADR 0003: neither crate has a feature to gate.

## Verification

`crates/lgwks-search/INVARIANTS.md` and `crates/lgwks-rag/INVARIANTS.md` name each rule's test, and the
workspace suite runs them.
