//! What a caller hands the index and what a search hands back: a [`Doc`] in, a
//! [`Hit`] out.

/// One document to index, keyed by a caller-chosen id.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Index, StaticEmbedder};
/// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
/// use lgwks_rag::Doc;
/// let stored = index.add(&Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9."))?;
/// println!("{stored} passages stored");
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Doc {
    /// The caller's key; adding the same id again replaces the document.
    pub(super) id: String,
    /// Prefixed to every passage before embedding, as passage context.
    pub(super) title: String,
    /// The full text.
    pub(super) text: String,
}

impl Doc {
    /// A document under `id`.
    ///
    /// # Examples
    ///
    /// ```
    /// let doc = lgwks_rag::Doc::new("note-1", "Trip", "Flights to Lisbon leave at 9.");
    /// # drop(doc);
    /// ```
    #[must_use]
    pub fn new(id: &str, title: &str, text: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            text: text.to_owned(),
        }
    }
}

/// One search result: the best passage of one document.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Index, StaticEmbedder};
/// # fn run(index: &Index<StaticEmbedder>) -> Result<(), lgwks_rag::RagError> {
/// for hit in index.search("when does my plane go", 5)? {
///     println!("{} {} {:.3}: {}", hit.doc_id(), hit.title(), hit.score(), hit.passage());
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Hit {
    /// The document's id.
    pub(super) doc_id: String,
    /// The document's title.
    pub(super) title: String,
    /// The matching passage.
    pub(super) passage: String,
    /// Fused score: RRF plus the profile lift; higher is better.
    pub(super) score: f32,
}

impl Hit {
    /// The id the caller added the document under, so a hit maps back to the
    /// caller's own record.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_rag::Hit) {
    /// println!("{:?}", value.doc_id());
    /// # }
    /// ```
    #[must_use]
    pub fn doc_id(&self) -> &str {
        &self.doc_id
    }

    /// The title the document was added with, at most 256 characters; empty
    /// when it was added without one.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_rag::Hit) {
    /// println!("{:?}", value.title());
    /// # }
    /// ```
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The chunk of the body that ranked, as it was stored: one chunk, never
    /// the whole document.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_rag::Hit) {
    /// println!("{:?}", value.passage());
    /// # }
    /// ```
    #[must_use]
    pub fn passage(&self) -> &str {
        &self.passage
    }

    /// Fused score; higher is better.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_rag::Hit) {
    /// println!("{:?}", value.score());
    /// # }
    /// ```
    #[must_use]
    pub const fn score(&self) -> f32 {
        self.score
    }
}
