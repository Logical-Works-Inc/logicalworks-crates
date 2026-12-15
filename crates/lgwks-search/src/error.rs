//! The one error type every `lgwks_search` call returns.

use std::fmt;

/// Why a search call was refused.
///
/// # Examples
///
/// ```no_run
/// use lgwks_search::{HttpProvider, Search};
/// # fn run(search: &Search<HttpProvider>) -> Result<(), lgwks_search::SearchError> {
/// use lgwks_search::SearchError;
/// match search.web("rust sqlite fts5") {
///     Ok(outcome) => println!("{} results", outcome.hits().len()),
///     Err(SearchError::Budget { limit, .. }) => println!("today's {limit} provider calls are spent"),
///     Err(other) => return Err(other),
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchError {
    /// The query or a result was out of bounds or malformed.
    Input {
        /// Which bound it broke.
        cause: String,
    },
    /// A provider or model was configured unsafely or incompletely.
    Config {
        /// What is wrong with the configuration.
        cause: String,
    },
    /// The provider failed and no cached copy could stand in.
    Provider {
        /// What the provider said, never its key or full URL.
        cause: String,
    },
    /// Today's provider call budget is spent and no cached copy exists.
    Budget {
        /// The daily limit that was reached.
        limit: u32,
    },
    /// The SQLite cache refused.
    Store {
        /// What the store said.
        cause: String,
    },
    /// The answer model failed.
    Model {
        /// What the model endpoint said.
        cause: String,
    },
}

impl fmt::Display for SearchError {
    /// One line naming the refusal and its cause.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Input { ref cause } => write!(formatter, "search input refused: {cause}"),
            Self::Config { ref cause } => {
                write!(formatter, "search configuration refused: {cause}")
            }
            Self::Provider { ref cause } => write!(formatter, "search provider failed: {cause}"),
            Self::Budget { limit } => write!(
                formatter,
                "today's {limit} provider calls are spent and no cached copy exists"
            ),
            Self::Store { ref cause } => write!(formatter, "search cache refused: {cause}"),
            Self::Model { ref cause } => write!(formatter, "answer model failed: {cause}"),
        }
    }
}

impl std::error::Error for SearchError {}

/// Which text-carrying variant a constructor builds.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
    /// [`SearchError::Input`].
    Input,
    /// [`SearchError::Config`].
    Config,
    /// [`SearchError::Provider`].
    Provider,
    /// [`SearchError::Store`].
    Store,
    /// [`SearchError::Model`].
    Model,
}

impl Kind {
    /// The error of this kind carrying `cause` as text.
    pub(crate) fn of(self, cause: impl fmt::Display) -> SearchError {
        let cause = cause.to_string();
        match self {
            Self::Input => SearchError::Input { cause },
            Self::Config => SearchError::Config { cause },
            Self::Provider => SearchError::Provider { cause },
            Self::Store => SearchError::Store { cause },
            Self::Model => SearchError::Model { cause },
        }
    }

    /// `of` as a function value, for `map_err`.
    pub(crate) fn wrap<E: fmt::Display>(self) -> impl Fn(E) -> SearchError {
        move |cause| self.of(cause)
    }
}

/// A refusal as a `Result`, logged at `debug` with the error it carries, so a
/// refused call leaves a record. The error text names a variable or a bound,
/// never a key's value.
pub(crate) fn refuse<T>(error: SearchError) -> Result<T, SearchError> {
    lgwks_std::trace::debug!(%error, "lgwks_search: refused");
    Err(error)
}
