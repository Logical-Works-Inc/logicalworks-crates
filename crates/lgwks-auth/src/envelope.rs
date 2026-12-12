//! The COSE_Sign1 envelope every credential, revocation list and sign-in
//! proof travels in (RFC 9052), the validity window they carry, and the CWT
//! field helpers they share (RFC 8392).

use crate::entropy::Entropy;
use crate::error::{AuthError, ensure, fail};
use crate::root::{RootSignature, RootSigningKey, RootVerifyingKey};
use crate::sign::{Signature, SigningKey, VerifyingKey};
use lgwks_deps::coset::cwt::Timestamp;
use lgwks_deps::coset::{
    Algorithm, CoseError, CoseSign1, Header, ProtectedHeader, TaggedCborSerializable as _,
};
use lgwks_deps::sha3::{Digest as _, Sha3_256};

/// COSE private-use algorithm id for composite ML-DSA-87 + ECDSA-P384, until
/// IANA assigns one (RFC 9053 §16.4 reserves values below -65536).
pub(crate) const COMPOSITE_ALG: i64 = -65_601;
/// COSE private-use algorithm id for a root signature (the composite plus
/// SLH-DSA-SHAKE-256s).
pub(crate) const ROOT_ALG: i64 = -65_602;
/// The issuer name a root-signed envelope carries.
pub(crate) const ROOT_NAME: &str = "root";
/// The longest issuer, subject or audience name.
const MAX_NAME_BYTES: usize = 255;
/// A credential serial's width.
pub(crate) const SERIAL_BYTES: usize = 16;

/// A credential serial.
pub(crate) type Serial = [u8; SERIAL_BYTES];

/// When something is valid: from `not_before` up to, not including, `expires`,
/// in seconds since the Unix epoch.
///
/// ```
/// let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
/// assert_eq!(week.expires() - week.not_before(), 604_800);
/// assert!(lgwks_auth::Window::new(5, 5).is_err());
/// # Ok::<(), lgwks_auth::AuthError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// The first second it is valid.
    not_before: u64,
    /// The first second it is no longer valid.
    expires: u64,
}

impl Window {
    /// A window that opens at `not_before` and closes at `expires`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Encoding`] unless `not_before < expires` and both fit a
    /// CBOR integer the envelope can carry.
    ///
    /// ```
    /// assert!(lgwks_auth::Window::new(10, 9).is_err());
    /// ```
    pub fn new(not_before: u64, expires: u64) -> Result<Self, AuthError> {
        let fits = i64::try_from(expires).is_ok();
        ensure(
            not_before < expires && fits,
            AuthError::Encoding("validity window"),
        )?;
        Ok(Self {
            not_before,
            expires,
        })
    }

    /// The first second the window holds.
    ///
    /// ```
    /// # let window = lgwks_auth::Window::new(1, 2)?;
    /// assert_eq!(window.not_before(), 1);
    /// # Ok::<(), lgwks_auth::AuthError>(())
    /// ```
    #[must_use]
    pub const fn not_before(&self) -> u64 {
        self.not_before
    }

    /// The first second the window no longer holds.
    ///
    /// ```
    /// # let window = lgwks_auth::Window::new(1, 2)?;
    /// assert_eq!(window.expires(), 2);
    /// # Ok::<(), lgwks_auth::AuthError>(())
    /// ```
    #[must_use]
    pub const fn expires(&self) -> u64 {
        self.expires
    }

    /// Whether `now` is inside the window.
    pub(crate) const fn holds(&self, now: u64) -> bool {
        self.not_before <= now && now < self.expires
    }
}

/// Who signs an envelope.
pub(crate) enum Signer<'key> {
    /// The root key.
    Root(&'key RootSigningKey),
    /// A composite key: an issuer's, or a holder's for a sign-in proof.
    Composite(&'key SigningKey),
}

/// Who an envelope must verify under.
pub(crate) enum Check<'key> {
    /// The root's public key.
    Root(&'key RootVerifyingKey),
    /// A composite public key.
    Composite(&'key VerifyingKey),
}

/// A CBOR refusal, logged with its cause, as an encoding error on `field`.
pub(crate) fn malformed(field: &'static str) -> impl FnOnce(CoseError) -> AuthError {
    move |cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, field, "cbor");
        fail(AuthError::Encoding(field))
    }
}

/// Signs `payload` into a tagged COSE_Sign1 envelope under `context`, with
/// `kid` in the protected header and `unprotected` beside it.
pub(crate) fn seal(
    signer: &Signer<'_>,
    kid: Vec<u8>,
    payload: Vec<u8>,
    context: &[u8],
    unprotected: Header,
    entropy: &mut Entropy,
) -> Result<Vec<u8>, AuthError> {
    let alg = match *signer {
        Signer::Root(_) => ROOT_ALG,
        Signer::Composite(_) => COMPOSITE_ALG,
    };
    let protected = ProtectedHeader {
        original_data: None,
        header: Header {
            alg: Some(Algorithm::PrivateUse(alg)),
            key_id: kid,
            ..Header::default()
        },
    };
    let unsigned = CoseSign1 {
        protected,
        unprotected,
        payload: Some(payload),
        signature: Vec::new(),
    };
    let tbs = unsigned.tbs_data(b"");
    let signature = match *signer {
        Signer::Root(key) => key.sign_any(&tbs, context, entropy)?.to_bytes(),
        Signer::Composite(key) => key
            .sign_with(&tbs, context, &mut entropy.begin()?)?
            .to_bytes(),
    };
    CoseSign1 {
        signature,
        ..unsigned
    }
    .to_tagged_vec()
    .map_err(malformed("cose envelope"))
}

/// A parsed envelope and its payload.
pub(crate) struct Opened {
    /// The envelope.
    pub(crate) envelope: CoseSign1,
    /// Its payload.
    pub(crate) payload: Vec<u8>,
}

/// Parses a tagged COSE_Sign1 envelope of at most `limit` bytes that carries a
/// payload. A `crit` header refuses, as this crate understands no extension
/// (RFC 9052 §3.1).
pub(crate) fn open(bytes: &[u8], limit: usize, field: &'static str) -> Result<Opened, AuthError> {
    ensure(bytes.len() <= limit, AuthError::TooLarge { field, limit })?;
    let envelope = CoseSign1::from_tagged_slice(bytes).map_err(malformed(field))?;
    let critical =
        envelope.protected.header.crit.is_empty() && envelope.unprotected.crit.is_empty();
    ensure(critical, AuthError::Encoding(field))?;
    let payload = envelope
        .payload
        .clone()
        .ok_or_else(|| fail(AuthError::Encoding(field)))?;
    Ok(Opened { envelope, payload })
}

/// Refuses an envelope whose unprotected header carries anything: those bytes
/// are outside the signature, so a copy could differ from the one signed.
pub(crate) fn bare(envelope: &CoseSign1, field: &'static str) -> Result<(), AuthError> {
    ensure(envelope.unprotected.is_empty(), AuthError::Encoding(field))
}

/// SHA3-256 of what the signature covers: the protected header and the
/// payload. Two copies that differ only in signature bytes share it.
pub(crate) fn fingerprint(envelope: &CoseSign1) -> [u8; 32] {
    Sha3_256::digest(envelope.tbs_data(b"")).into()
}

/// The private-use algorithm id an envelope names, if any.
pub(crate) const fn algorithm(envelope: &CoseSign1) -> Option<i64> {
    match envelope.protected.header.alg {
        Some(Algorithm::PrivateUse(id)) => Some(id),
        _ => None,
    }
}

/// Verifies `envelope` under `check` and `context`. The algorithm the header
/// names must be the one `check` verifies, so a root envelope never verifies
/// as a composite one or the reverse.
pub(crate) fn verify(
    envelope: &CoseSign1,
    check: &Check<'_>,
    context: &[u8],
) -> Result<(), AuthError> {
    let wanted = match *check {
        Check::Root(_) => ROOT_ALG,
        Check::Composite(_) => COMPOSITE_ALG,
    };
    ensure(algorithm(envelope) == Some(wanted), AuthError::Verification)?;
    envelope.verify_signature(b"", |signature, tbs| match *check {
        Check::Root(key) => key.verify_any(tbs, context, &RootSignature::from_bytes(signature)?),
        Check::Composite(key) => key.verify_any(tbs, context, &Signature::from_bytes(signature)?),
    })
}

/// Refuses a name that is empty, past 255 bytes, or holds anything but ASCII
/// letters, digits and `.`, `-`, `_`, `@`, `+`, `:`, `/`: an identifier or a
/// URI, with no spaces, controls, bidi marks, zero-width characters or
/// look-alike letters from another script, so a printed name cannot pose as
/// another. A display name in any script belongs to the application.
pub(crate) fn name(field: &'static str, value: &str) -> Result<String, AuthError> {
    let safe = |ch: char| {
        ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '@' | '+' | ':' | '/')
    };
    let clean = !value.is_empty() && value.len() <= MAX_NAME_BYTES && value.chars().all(safe);
    ensure(clean, AuthError::Encoding(field))?;
    Ok(value.to_owned())
}

/// A name an issuer may take: [`name`]'s rules, and never `root` in any case.
pub(crate) fn issuer_name(field: &'static str, value: &str) -> Result<String, AuthError> {
    ensure(
        !value.eq_ignore_ascii_case(ROOT_NAME),
        AuthError::Encoding(field),
    )?;
    name(field, value)
}

/// A whole-second CWT timestamp.
pub(crate) fn stamp(seconds: u64) -> Result<Timestamp, AuthError> {
    i64::try_from(seconds)
        .map(Timestamp::WholeSeconds)
        .map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "timestamp width");
            fail(AuthError::Encoding("timestamp"))
        })
}

/// Seconds from a CWT timestamp; a missing, fractional or negative one refuses.
pub(crate) fn seconds(stamp: Option<&Timestamp>, field: &'static str) -> Result<u64, AuthError> {
    match stamp {
        Some(&Timestamp::WholeSeconds(value)) => u64::try_from(value).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, field, "timestamp sign");
            fail(AuthError::Encoding(field))
        }),
        _ => {
            lgwks_std::trace::debug!(?field, "seconds: returns an error");
            Err(fail(AuthError::Encoding(field)))
        }
    }
}

/// The window a claims set's `nbf` and `exp` name.
pub(crate) fn window(
    not_before: Option<&Timestamp>,
    expires: Option<&Timestamp>,
) -> Result<Window, AuthError> {
    Window::new(seconds(not_before, "nbf")?, seconds(expires, "exp")?)
}

/// A fixed-width byte field; a missing one refuses.
pub(crate) fn fixed<const N: usize>(
    bytes: Option<&[u8]>,
    field: &'static str,
) -> Result<[u8; N], AuthError> {
    let bytes = bytes.ok_or_else(|| fail(AuthError::Encoding(field)))?;
    <[u8; N]>::try_from(bytes).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, field, "width");
        fail(AuthError::Length {
            field,
            expected: N,
            actual: bytes.len(),
        })
    })
}
