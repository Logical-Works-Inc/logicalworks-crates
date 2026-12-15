//! The provider seam and the one result type every provider returns.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::SearchError;
use crate::error::{Kind, refuse};

/// The longest title kept, in characters.
const MAX_TITLE_CHARS: usize = 300;

/// The longest snippet kept, in characters.
const MAX_SNIPPET_CHARS: usize = 1_000;

/// The longest URL accepted, in bytes.
const MAX_URL_BYTES: usize = 2_048;

/// One web result. It can only be built through [`WebHit::new`], so every hit
/// in the program has an http(s) URL and bounded, control-free text.
///
/// # Examples
///
/// ```
/// use lgwks_search::WebHit;
/// let hit = WebHit::new("SQLite FTS5", "https://sqlite.org/fts5.html", "Full-text search.")?;
/// assert_eq!(hit.title(), "SQLite FTS5");
/// assert_eq!(hit.url(), "https://sqlite.org/fts5.html");
/// assert_eq!(hit.snippet(), "Full-text search.");
/// assert!(WebHit::new("x", "javascript:alert(1)", "").is_err());
/// # Ok::<(), lgwks_search::SearchError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WebHit {
    /// The page title, cleaned and capped.
    title: String,
    /// The page URL, http or https.
    url: String,
    /// The provider's snippet, cleaned and capped.
    snippet: String,
}

impl WebHit {
    /// A hit, refusing a URL that is not plain http(s) and cleaning the text.
    ///
    /// # Errors
    ///
    /// [`SearchError::Input`] for a `javascript:`, `data:`, `file:` or other
    /// non-web URL, one with credentials, whitespace or control characters, or one over
    /// 2,048 bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_search::WebHit;
    /// let hit = WebHit::new("SQLite FTS5", "https://sqlite.org/fts5.html", "Full-text search.")?;
    /// assert_eq!(hit.title(), "SQLite FTS5");
    /// assert_eq!(hit.url(), "https://sqlite.org/fts5.html");
    /// assert_eq!(hit.snippet(), "Full-text search.");
    /// assert!(WebHit::new("x", "javascript:alert(1)", "").is_err());
    /// # Ok::<(), lgwks_search::SearchError>(())
    /// ```
    pub fn new(title: &str, url: &str, snippet: &str) -> Result<Self, SearchError> {
        let url = url.trim();
        let lower = url.get(..8).map(str::to_ascii_lowercase);
        let rest = match lower.as_deref() {
            Some("https://") => url.get(8..),
            Some(head) if head.starts_with("http://") => url.get(7..),
            Some(_) | None => None,
        };
        // An ASCII host only, with no userinfo: a Unicode host can be a
        // homograph, and `https://bank.example@evil.example` shows one host
        // but reaches the other (RFC 3986 section 7.6).
        let host_ok = rest.is_some_and(|tail| {
            tail.split(['/', '?', '#']).next().is_some_and(|authority| {
                !authority.is_empty() && authority.is_ascii() && !authority.contains('@')
            })
        });
        if !host_ok
            || url
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control() || is_hidden(ch))
        {
            return refuse(Kind::Input.of("a result URL must be a plain http(s) URL"));
        }
        let url = percent_encode_non_ascii(url)?;
        if url.len() > MAX_URL_BYTES {
            return refuse(Kind::Input.of("a result URL is over 2,048 bytes"));
        }
        Ok(Self {
            title: clean(title, MAX_TITLE_CHARS),
            url,
            snippet: clean(snippet, MAX_SNIPPET_CHARS),
        })
    }

    /// The headline the provider gave, with control and hidden characters
    /// turned to spaces and cut to 300 characters.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::WebHit) {
    /// println!("{:?}", value.title());
    /// # }
    /// ```
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Where the result points: a plain http(s) URL with an ASCII host and no
    /// credentials, non-ASCII bytes percent-encoded, at most 2,048 bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::WebHit) {
    /// println!("{:?}", value.url());
    /// # }
    /// ```
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The excerpt the provider gave, cleaned like the title and cut to 1,000
    /// characters; empty when the provider sent none.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn run(value: &lgwks_search::WebHit) {
    /// println!("{:?}", value.snippet());
    /// # }
    /// ```
    #[must_use]
    pub fn snippet(&self) -> &str {
        &self.snippet
    }
}

/// Any web search backend: a hosted API, a self-run SearXNG, an internal index.
///
/// Implement this for a backend a [`crate::ProviderSpec`] cannot describe.
/// A provider is called only on a cache miss, under the daily budget.
///
/// # Examples
///
/// ```
/// use lgwks_search::{Provider, SearchError, WebHit};
///
/// /// A fixed index: one page per query.
/// struct Fixed;
///
/// impl Provider for Fixed {
///     fn id(&self) -> &str {
///         "fixed"
///     }
///
///     fn search(&self, query: &str, _count: usize) -> Result<Vec<WebHit>, SearchError> {
///         Ok(vec![WebHit::new(query, "https://docs.example/", "")?])
///     }
/// }
///
/// assert_eq!(Fixed.search("rust", 10)?.len(), 1);
/// # Ok::<(), SearchError>(())
/// ```
pub trait Provider: Send + Sync {
    /// A stable name, recorded with what it returned.
    fn id(&self) -> &str;

    /// Up to `count` results for `query`.
    ///
    /// # Errors
    ///
    /// [`SearchError::Provider`] for an outage or refusal;
    /// [`SearchError::Config`] for a credential the backend rejects.
    fn search(&self, query: &str, count: usize) -> Result<Vec<WebHit>, SearchError>;
}

impl<P: Provider + ?Sized> Provider for Arc<P> {
    fn id(&self) -> &str {
        (**self).id()
    }

    fn search(&self, query: &str, count: usize) -> Result<Vec<WebHit>, SearchError> {
        (**self).search(query, count)
    }
}

impl<P: Provider + ?Sized> Provider for Box<P> {
    fn id(&self) -> &str {
        (**self).id()
    }

    fn search(&self, query: &str, count: usize) -> Result<Vec<WebHit>, SearchError> {
        (**self).search(query, count)
    }
}

/// `url` with each non-ASCII character written as its UTF-8 bytes in `%XX`
/// form (RFC 3987 section 3.1), so a stored URL is plain ASCII.
fn percent_encode_non_ascii(url: &str) -> Result<String, SearchError> {
    let mut out = String::with_capacity(url.len());
    for ch in url.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0_u8; 4];
            for byte in ch.encode_utf8(&mut buf).bytes() {
                write!(out, "%{byte:02X}").map_err(Kind::Input.wrap())?;
            }
        }
    }
    Ok(out)
}

/// `text` with control and hidden characters turned to spaces, whitespace
/// collapsed, and at most `max` characters kept.
pub(crate) fn clean(text: &str, max: usize) -> String {
    let spaced: String = text
        .chars()
        .map(|ch| {
            if ch.is_control() || is_hidden(ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    spaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// `text` with every control character but the line break, and every
/// [`is_hidden`] character, removed: the shape of a model's answer kept,
/// nothing a terminal or a reader could act on unseen.
pub(crate) fn clean_lines(text: &str) -> String {
    text.chars()
        .filter(|&ch| ch == '\n' || !(ch.is_control() || is_hidden(ch)))
        .collect()
}

/// Whether `ch` draws nothing yet can carry meaning to a reader or a model:
/// Unicode 16.0 General_Category Cf and Co, Default_Ignorable_Code_Point,
/// Noncharacter_Code_Point and Variation_Selector. Hidden text in a page is a
/// known route for prompt injection (Unicode tag smuggling, Goodside 2024).
pub(crate) fn is_hidden(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061c}'
            | '\u{06dd}'
            | '\u{070f}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08e2}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{e000}'..='\u{f8ff}'
            | '\u{fdd0}'..='\u{fdef}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
            | '\u{f0000}'..='\u{10ffff}'
    ) || u32::from(ch) & 0xfffe == 0xfffe
}
