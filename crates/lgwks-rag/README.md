# lgwks_rag

Search over a person's own data, on their own device. One index is one SQLite
file. A query runs two retrievers and fuses them by reciprocal rank (RRF):
SQLite FTS5 with BM25 for exact words, and Model2Vec static embeddings for
meaning. It runs on any CPU, with no model server.

```rust
use lgwks_rag::{DEFAULT_MODEL, Doc, Index, RagError, StaticEmbedder};

fn run(hub: &str) -> Result<(), RagError> {
    let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
    let index = Index::open("me.sqlite".as_ref(), embedder)?;
    index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
    let hits = index.search("when does my plane go", 5)?;
    println!("{} hits", hits.len());
    Ok(())
}
```

## The private profile

- `Index::learn` records what the person opened. The profile is a running centroid in the same file.
- `Index::rank` reranks local hits and any outside list, such as web results, on the device.
- `Index::export_profile` seals the profile with ChaCha20-Poly1305 under a `SealKey`. Only the person's devices hold that key, so a sync server stores bytes it cannot read.

## Bounds

| Bound | Value |
|---|---|
| A document | 4 MiB |
| A title | 256 characters |
| Passages in one file | `Index::max_passages`, shared by every handle on the file |
| Hits per query | 1 to 100 |

Two handles on one file, such as an app and a sync daemon, share one limit and
see each other's writes. No profile event is lost.

## Models

`StaticEmbedder::fetch` downloads a Model2Vec model from any Hugging Face-layout
hub or mirror. It keeps a file only from a 200 reached over https at every hop.
`DEFAULT_MODEL` is `minishlab/potion-retrieval-32M`.

## Rules

`INVARIANTS.md` lists each rule and the test that holds it. ADR 0121 holds the
reasoning.

## Publisher

Logical Works Incorporated publishes `lgwks_rag` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_bot`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.
