//! The one error type every `lgwks_rag` call returns.

use std::fmt;

/// Why a retrieval call was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RagError {
    /// The SQLite store refused an open, a migration or a statement.
    Store {
        /// What the store said.
        cause: String,
    },
    /// The embedding model could not be read or did not have a known shape.
    Model {
        /// What was wrong with it.
        cause: String,
    },
    /// Downloading a model file failed.
    Fetch {
        /// What the transfer said.
        cause: String,
    },
    /// The index was built by another model, so its vectors are not comparable.
    ModelMismatch {
        /// The model the file was built with.
        stored: String,
        /// The model the caller opened it with.
        loaded: String,
    },
    /// A sealed profile failed authentication: wrong key, or altered bytes.
    Sealed,
    /// The caller's input was out of bounds.
    Input {
        /// Which bound it broke.
        cause: String,
    },
}

impl fmt::Display for RagError {
    /// One line naming the refusal and its cause.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Store { ref cause } => write!(formatter, "rag store refused: {cause}"),
            Self::Model { ref cause } => write!(formatter, "rag model unusable: {cause}"),
            Self::Fetch { ref cause } => write!(formatter, "rag model download failed: {cause}"),
            Self::ModelMismatch {
                ref stored,
                ref loaded,
            } => write!(
                formatter,
                "index was built with {stored} and opened with {loaded}; open it with {stored} or rebuild it"
            ),
            Self::Sealed => write!(
                formatter,
                "sealed profile failed authentication: wrong key or altered bytes"
            ),
            Self::Input { ref cause } => write!(formatter, "rag input refused: {cause}"),
        }
    }
}

impl std::error::Error for RagError {}

impl RagError {
    /// A store refusal carrying the engine's report.
    pub(crate) fn store(cause: impl fmt::Display) -> Self {
        Self::Store {
            cause: cause.to_string(),
        }
    }

    /// A model refusal carrying what was wrong.
    pub(crate) fn model(cause: impl fmt::Display) -> Self {
        Self::Model {
            cause: cause.to_string(),
        }
    }

    /// A download refusal carrying what the transfer said.
    pub(crate) fn fetch(cause: impl fmt::Display) -> Self {
        Self::Fetch {
            cause: cause.to_string(),
        }
    }

    /// An input refusal naming the bound.
    pub(crate) fn input(cause: impl fmt::Display) -> Self {
        Self::Input {
            cause: cause.to_string(),
        }
    }
}
