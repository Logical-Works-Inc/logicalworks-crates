//! `lgwks_rag` is retrieval over a person's own data, on an engine the
//! settings choose (ADR 0126).
//!
//! An [`Index`] chunks a document into passages ([`passages`]), embeds them
//! with the model the caller chose ([`Embedder`], e.g. [`StaticEmbedder`]),
//! and stores them in an [`Engine`]: a Qdrant server, where each tenant has its
//! own shard. A query runs Qdrant's hybrid search: a dense prefetch for
//! meaning and Qdrant's BM25 for exact names, codes and rare words, fused by
//! reciprocal rank (RRF, Cormack, Clarke and Buettcher, SIGIR 2009).
//!
//! The profile is what makes results personal. It is a running centroid of
//! what this person opened, kept in a file on the device, and it reranks both
//! the engine's hits and any outside list ([`Index::rank`], e.g. web results)
//! on the device. It leaves only sealed: [`Index::export_profile`] encrypts it
//! with ChaCha20-Poly1305 under a [`SealKey`] only the person's devices hold, so
//! a sync server stores bytes it cannot read.
//!
//! ```no_run
//! use lgwks_rag::{DEFAULT_MODEL, Doc, Engine, Index, StaticEmbedder};
//! # fn run(hub: &str) -> Result<(), lgwks_rag::RagError> {
//! // `hub`: the HTTPS base of a Hugging Face-layout model hub or mirror.
//! let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
//! // LGWKS_RAG_ENGINE=qdrant:<the server's base URL>
//! let index = Index::open("me.sqlite".as_ref(), Engine::from_env("alice")?, embedder)?;
//! index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
//! let hits = index.search("when does my plane go", 5)?;
//! # drop(hits); Ok(()) }
//! ```

mod chunk;
mod embed;
/// Where passages are stored and searched.
mod engine;
mod error;
mod index;
mod profile;
#[cfg(test)]
mod tests;

pub use chunk::passages;
pub use embed::{DEFAULT_MODEL, Embedder, StaticEmbedder};
pub use engine::{ENGINE_KEY_VAR, ENGINE_VAR, Engine};
pub use error::RagError;
pub use index::{Doc, Hit, Index};
pub use profile::SealKey;
