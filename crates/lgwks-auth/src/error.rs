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
    /// A credential, list or challenge is checked outside its validity window.
    Window(&'static str),
    /// A credential's serial is on its signer's revocation list.
    Revoked,
    /// A credential or list names an issuer the verifier has not admitted.
    UnknownIssuer,
    /// The verifier holds no unexpired revocation list for a signer, so it
    /// refuses rather than trust a credential it cannot check.
    StaleRevocations,
    /// A revocation list is older than the one the verifier holds.
    Rollback,
    /// Two parts that must agree do not; the part is named.
    Mismatch(&'static str),
    /// A caller's context starts `lgwks-auth `, which the crate's own
    /// envelopes sign under.
    ReservedContext,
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
            Self::Window(what) => write!(f, "the {what} is outside its validity window"),
            Self::Revoked => f.write_str("the credential is revoked"),
            Self::UnknownIssuer => f.write_str("the issuer is not admitted"),
            Self::StaleRevocations => f.write_str("no unexpired revocation list is held"),
            Self::Rollback => f.write_str("the revocation list is older than the one held"),
            Self::Mismatch(what) => write!(f, "the {what} does not match"),
            Self::ReservedContext => f.write_str("contexts starting `lgwks-auth ` are reserved"),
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
    if holds {
        Ok(())
    } else {
        lgwks_std::trace::debug!(?error, "ensure: returns an error");
        Err(fail(error))
    }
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
