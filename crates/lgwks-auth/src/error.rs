//! The one error every operation of this crate returns.
//!
//! A refusal names the field or the step that failed, never a secret. Every
//! verification failure is the same variant, so a caller cannot learn which
//! component of a composite refused.

use std::fmt;

/// Why an operation of this crate refused.
///
/// ```
/// use lgwks_auth::AuthError;
/// let refusal = AuthError::ContextTooLong(256);
/// assert!(refusal.to_string().contains("256"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthError {
    /// A fixed-width field has the wrong number of bytes.
    Length {
        /// The field that was malformed.
        field: &'static str,
        /// The width the construction requires.
        expected: usize,
        /// The width that arrived.
        actual: usize,
    },
    /// A field has an allowed width but is not a valid encoding.
    Encoding(&'static str),
    /// A signature or a sealed message did not verify. One variant for every
    /// component, so a refusal is not an oracle.
    Verification,
    /// The operating system's entropy source refused.
    Entropy,
    /// A context string is longer than the 255 bytes FIPS 204 allows.
    ContextTooLong(usize),
    /// A payload is past the bound this crate accepts.
    TooLarge {
        /// The field past its bound.
        field: &'static str,
        /// The bound in bytes.
        limit: usize,
    },
    /// An engine refused a step it should complete; the step is named.
    Engine(&'static str),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Length {
                field,
                expected,
                actual,
            } => write!(f, "{field} has {actual} bytes, expected {expected}"),
            Self::Encoding(field) => write!(f, "{field} is not a valid encoding"),
            Self::Verification => f.write_str("verification failed"),
            Self::Entropy => f.write_str("the operating system's entropy source refused"),
            Self::ContextTooLong(len) => write!(f, "context has {len} bytes, at most 255"),
            Self::TooLarge { field, limit } => write!(f, "{field} is past its {limit}-byte bound"),
            Self::Engine(step) => write!(f, "the engine refused at {step}"),
        }
    }
}

impl std::error::Error for AuthError {}

/// Logs a refusal at the site that returns it, then hands it back.
///
/// Every `Err` this crate returns passes here, so an operator sees what refused
/// and where; the log carries the variant only, never key or message bytes.
pub(crate) fn fail(error: AuthError) -> AuthError {
    lgwks_std::trace::warn!(target: "lgwks_auth", %error, "refused");
    error
}

/// Refuses with `error`, logged, unless `holds`.
pub(crate) fn ensure(holds: bool, error: AuthError) -> Result<(), AuthError> {
    if holds { Ok(()) } else { Err(fail(error)) }
}

/// Checks a field's width, refusing with [`AuthError::Length`].
pub(crate) fn need(field: &'static str, expected: usize, actual: usize) -> Result<(), AuthError> {
    ensure(
        expected == actual,
        AuthError::Length {
            field,
            expected,
            actual,
        },
    )
}

/// Splits `bytes` at `at`, refusing with [`AuthError::Length`] when short.
pub(crate) fn split<'bytes>(
    field: &'static str,
    bytes: &'bytes [u8],
    at: usize,
) -> Result<(&'bytes [u8], &'bytes [u8]), AuthError> {
    bytes.split_at_checked(at).ok_or_else(|| {
        fail(AuthError::Length {
            field,
            expected: at,
            actual: bytes.len(),
        })
    })
}
