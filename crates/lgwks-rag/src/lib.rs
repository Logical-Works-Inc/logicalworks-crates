//! `lgwks_rag` is retrieval over a person's own data, on their own device.
//!
//! One [`Index`] is one SQLite file. A document goes in whole and is stored as
//! passages ([`passages`]); a query runs two retrievers and fuses them by
//! reciprocal rank (RRF, Cormack, Clarke and Buettcher, SIGIR 2009):
//!
//! - lexical: SQLite FTS5 with BM25, so exact names, codes and rare words win;
//! - dense: a Model2Vec static embedding ([`StaticEmbedder`]), so a paraphrase
//!   finds the passage that shares no word with the query.
//!
//! The profile is what makes results personal. It is a running centroid of
//! what this person opened, kept in the same file, and it reranks both local
//! hits and any outside list ([`Index::rank`], e.g. web results) on the device.
//! It leaves only sealed: [`Index::export_profile`] encrypts it with
//! ChaCha20-Poly1305 under a [`SealKey`] only the person's devices hold, so a
//! sync server stores bytes it cannot read.
//!
//! ```no_run
//! use lgwks_rag::{DEFAULT_MODEL, Doc, Index, StaticEmbedder};
//! # fn run(hub: &str) -> Result<(), lgwks_rag::RagError> {
//! // `hub`: the HTTPS base of a Hugging Face-layout model hub or mirror.
//! let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
//! let index = Index::open("me.sqlite".as_ref(), embedder)?;
//! index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
//! let hits = index.search("when does my plane go", 5)?;
//! # drop(hits); Ok(()) }
//! ```

mod chunk;
mod embed;
mod error;
mod index;
mod profile;
#[cfg(test)]
mod tests;

pub use chunk::passages;
pub use embed::{DEFAULT_MODEL, Embedder, StaticEmbedder};
pub use error::RagError;
pub use index::{Doc, Hit, Index};
pub use profile::SealKey;
