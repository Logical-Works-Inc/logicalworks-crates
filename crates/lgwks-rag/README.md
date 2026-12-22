# lgwks_rag

Search over a person's own data. `lgwks_rag` chunks, embeds and reranks. A
Qdrant server stores the passages and runs the hybrid query: a dense list and
Qdrant's own BM25, fused by reciprocal rank (RRF). You choose the engine and
the model. Nothing is chosen for you.

```rust
use lgwks_rag::{DEFAULT_MODEL, Doc, Engine, Index, RagError, StaticEmbedder};

fn run(hub: &str) -> Result<(), RagError> {
    let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
    let index = Index::open("me.sqlite".as_ref(), Engine::from_env("alice")?, embedder)?;
    index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
    let hits = index.search("when does my plane go", 5)?;
    println!("{} hits", hits.len());
    Ok(())
}
```

## Settings

| Setting | Value |
|---|---|
| `LGWKS_RAG_ENGINE` | `qdrant:<base URL>`, for example `qdrant:http://127.0.0.1:6333`. Required. |
| `LGWKS_RAG_ENGINE_KEY_ENV` | The name of the variable that holds the Qdrant API key. Optional. |

- Use `https`. Plain `http` is allowed only to `127.0.0.1`, `localhost` or `::1`.
- The key is read once. An error names the variable, never its value.
- Use Qdrant 1.16 or later. Server BM25 needs 1.15.3, and the RRF constant needs 1.16.

## What leaves the device

| Data | Where it goes |
|---|---|
| Passage text, title, document id, dense vector | The Qdrant server in `LGWKS_RAG_ENGINE` |
| Query text and its dense vector | The same server, for each search |
| The model weights | Downloaded once from the hub you pass to `StaticEmbedder::fetch` |
| The private profile | Nowhere, unless you call `Index::export_profile`. Then only as a sealed blob |

A Qdrant on loopback keeps all of it on the machine. A remote Qdrant holds the
text in the clear: run it where you would keep the data itself.

## Tenants

- `Engine::from_env(tenant)` names the tenant: 1 to 64 ASCII letters, digits, `-` and `_`.
- Each tenant is one shard key of the model's collection. A search reads only that shard.
- One collection holds one model. Its name is `lgwks_rag_`, the model id and a digest of the id.
- Two devices of one tenant see the same passages.
- A device file belongs to one tenant. Opening it for another tenant gives `RagError::TenantMismatch`. Give each tenant its own file.

## The private profile

- `Index::learn` records what the person opened. The profile is a running centroid in the device file.
- `Index::rank` reranks local hits and any outside list, such as web results, on the device.
- `Index::export_profile` seals the profile with ChaCha20-Poly1305 under a `SealKey`. Only the person's devices hold that key, so a sync server stores bytes it cannot read.

## Bounds

| Bound | Value |
|---|---|
| A document | 4 MiB |
| A title | 256 characters |
| Passages of one tenant | `Index::max_passages`. Handles on one device file count under its write lock |
| Hits per query | 1 to 100 |

## Models

`StaticEmbedder::fetch` downloads a Model2Vec model from any Hugging Face-layout
hub or mirror. It keeps a file only from a 200 reached over https at every hop.
`DEFAULT_MODEL` is `minishlab/potion-retrieval-32M`.
The loaded model file supplies the vector width, reported by `Embedder::dim`.
`static_embedder_runs_a_real_model2vec_layout` checks this with a local model.

## Rules

`INVARIANTS.md` lists each rule and the test that holds it. ADR 0126 holds the
reasoning.

## Publisher

Logical Works Incorporated publishes `lgwks_rag` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.
