//! The one error type every `lgwks_rag` call returns.

use std::fmt;

/// Why a retrieval call was refused.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Index, RagError, SealKey, StaticEmbedder};
/// # fn run(index: &Index<StaticEmbedder>, blob: &[u8], key: &SealKey) {
/// match index.import_profile(blob, key) {
///     Ok(()) => println!("profile synced"),
///     Err(RagError::Sealed) => println!("wrong key or altered bytes"),
///     Err(RagError::Stale { held, offered }) => println!("kept {held} events over {offered}"),
///     Err(other) => println!("{other}"),
/// }
/// # }
/// ```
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
    /// The device file belongs to another tenant: its profile and its 0.1
    /// documents are that tenant's.
    TenantMismatch {
        /// The tenant the file was opened for first.
        stored: String,
        /// The tenant the caller opened it for.
        loaded: String,
    },
    /// A sealed profile failed authentication: wrong key, or altered bytes.
    Sealed,
    /// A sealed profile opened, but fewer events shaped it than the one held:
    /// an older blob, which a sync server can replay. Importing it would lose
    /// what was learned since.
    Stale {
        /// Events that shaped the profile on this device.
        held: u64,
        /// Events that shaped the offered profile.
        offered: u64,
    },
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
            Self::TenantMismatch {
                ref stored,
                ref loaded,
            } => write!(
                formatter,
                "device file belongs to tenant {stored} and was opened for {loaded}; give each tenant its own file"
            ),
            Self::Sealed => write!(
                formatter,
                "sealed profile failed authentication: wrong key or altered bytes"
            ),
            Self::Stale { held, offered } => write!(
                formatter,
                "sealed profile is older than the one held: {offered} events against {held}"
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

/// A refusal as a `Result`, logged at `debug` with the error it carries, so a
/// refused call leaves a record. The error text names a bound or a path, never
/// a document's or a profile's content.
pub(crate) fn refuse<T>(error: RagError) -> Result<T, RagError> {
    lgwks_std::trace::debug!(%error, "lgwks_rag: refused");
    Err(error)
}
