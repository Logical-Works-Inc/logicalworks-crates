//! Web search through one pluggable provider, behind a shared cache so a repeat
//! query is never paid for twice, plus cited AI answers written from the
//! results.
//!
//! The provider is open: describe any JSON search API as a [`ProviderSpec`]
//! (SearXNG and Brave shapes are built in) and run it with [`HttpProvider`], or
//! implement [`Provider`] directly. The cache holds no user identity: its key
//! is the namespace (an app or locale) and the normalized query, so the server
//! that runs it learns what was searched, never who asked. Personal ranking
//! happens on the device, in `lgwks_rag`.
//!
//! ```no_run
//! use std::sync::Arc;
//! use lgwks_search::{ChatModel, HttpProvider, Policy, ProviderSpec, Search, SearchError};
//!
//! fn run(searxng: &str, llm: &str) -> Result<(), SearchError> {
//!     let provider = HttpProvider::new(ProviderSpec::searxng(searxng)?)?;
//!     let search = Search::open("search.db".as_ref(), Arc::new(provider), Policy::default())?;
//!     let results = search.web("rust sqlite fts5")?;
//!     let model = ChatModel::new(llm, "local-model", None)?;
//!     let answer = search.answer(&model, "what is fts5")?;
//!     assert!(answer.citations().len() <= results.hits().len());
//!     Ok(())
//! }
//! ```

mod answer;
mod cache;
mod error;
mod provider;
mod spec;
#[cfg(test)]
mod tests;

pub use answer::{Answer, ChatModel, Model};
pub use cache::{Clock, Outcome, Policy, Search, Source, Stats};
pub use error::SearchError;
pub use provider::{Provider, WebHit};
pub use spec::{HttpProvider, ProviderSpec};
