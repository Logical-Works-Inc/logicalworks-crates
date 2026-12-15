//! Credentials: who holds a key, signed by whoever vouches for them (ADR 0102).
//!
//! A credential's payload is a CWT claims set (RFC 8392): issuer, subject,
//! not-before, expiry, issued-at, a 16-byte serial, and the holder's
//! composite public key as a proof-of-possession key (RFC 8747 `cnf`). The
//! root signs an issuer's credential; an issuer's composite key signs a
//! holder's, whose protected header names the issuer credential's serial.

use crate::entropy::Entropy;
use crate::envelope::{
    self, Check, Opened, ROOT_ALG, ROOT_NAME, SERIAL_BYTES, Serial, Signer, Window, malformed,
};
use crate::error::{AuthError, ensure, fail};
use crate::root::RootSigningKey;
use crate::sign::{SigningKey, VerifyingKey};
use lgwks_deps::coset::cbor::value::Value;
use lgwks_deps::coset::cwt::{ClaimName, ClaimsSet};
use lgwks_deps::coset::{
    AsCborValue as _, CborSerializable as _, CoseKey, CoseSign1, Header, KeyType, Label, iana,
};
use std::fmt;

/// The text key type of a composite public key: COSE has no private range for
/// `kty`, and a text label is allowed (RFC 9052 §7.1).
const COMPOSITE_KTY: &str = "MLDSA87-ECDSA-P384";
/// The key parameter that carries the composite public key's bytes.
const KEY_PARAM: i64 = -1;
/// The `cnf` member that holds a COSE_Key (RFC 8747 §3.2).
const CNF_COSE_KEY: i64 = 1;
/// The composite signature context of a credential.
const CREDENTIAL_CONTEXT: &[u8] = b"lgwks-auth credential v1";
/// The most bytes a credential envelope may hold; a root-signed one is under 40 KiB.
pub(crate) const MAX_CREDENTIAL_BYTES: usize = 64 * 1024;

/// The `cnf` claim holding `key` as a private-use COSE_Key.
fn confirmation(key: &VerifyingKey) -> Result<Value, AuthError> {
    let cose_key = CoseKey {
        kty: KeyType::Text(COMPOSITE_KTY.to_owned()),
        params: vec![(Label::Int(KEY_PARAM), Value::Bytes(key.to_bytes()))],
        ..CoseKey::default()
    };
    let inner = cose_key.to_cbor_value().map_err(malformed("cnf key"))?;
    Ok(Value::Map(vec![(
        Value::Integer(CNF_COSE_KEY.into()),
        inner,
    )]))
}

/// The composite key a `cnf` claim holds.
fn confirmed_key(value: Value) -> Result<VerifyingKey, AuthError> {
    let Value::Map(entries) = value else {
        lgwks_std::trace::debug!(target: "lgwks_auth", "cnf is not a map");
        return Err(fail(AuthError::Encoding("cnf")));
    };
    let mut entries = entries.into_iter();
    let (Some((label, inner)), None) = (entries.next(), entries.next()) else {
        lgwks_std::trace::debug!(target: "lgwks_auth", "cnf holds other than one entry");
        return Err(fail(AuthError::Encoding("cnf")));
    };
    ensure(
        label == Value::Integer(CNF_COSE_KEY.into()),
        AuthError::Encoding("cnf"),
    )?;
    let cose_key = CoseKey::from_cbor_value(inner).map_err(malformed("cnf key"))?;
    ensure(
        cose_key.kty == KeyType::Text(COMPOSITE_KTY.to_owned()) && cose_key.params.len() == 1,
        AuthError::Encoding("cnf key"),
    )?;
    match cose_key.params.first() {
        Some(&(Label::Int(KEY_PARAM), Value::Bytes(ref bytes))) => VerifyingKey::from_bytes(bytes),
        _ => Err(fail(AuthError::Encoding("cnf key"))),
    }
}

/// The claims of a credential, parsed and range-checked.
#[derive(Clone)]
struct Claims {
    /// Who signed it: an issuer's name, or `root`.
    issuer: String,
    /// Who holds the key.
    subject: String,
    /// When it is valid.
    window: Window,
    /// Its serial, the CWT ID.
    serial: Serial,
    /// The holder's public key.
    key: VerifyingKey,
}

impl Claims {
    /// The CWT claims set's CBOR bytes.
    fn encode(&self) -> Result<Vec<u8>, AuthError> {
        ClaimsSet {
            issuer: Some(self.issuer.clone()),
            subject: Some(self.subject.clone()),
            audience: None,
            expiration_time: Some(envelope::stamp(self.window.expires())?),
            not_before: Some(envelope::stamp(self.window.not_before())?),
            issued_at: Some(envelope::stamp(self.window.not_before())?),
            cwt_id: Some(self.serial.to_vec()),
            rest: vec![(
                ClaimName::Assigned(iana::CwtClaimName::Cnf),
                confirmation(&self.key)?,
            )],
        }
        .to_vec()
        .map_err(malformed("credential claims"))
    }

    /// Parses a claims set; every claim is required and no other is allowed.
    fn decode(payload: &[u8]) -> Result<Self, AuthError> {
        let set = ClaimsSet::from_slice(payload).map_err(malformed("credential claims"))?;
        ensure(set.audience.is_none(), AuthError::Encoding("aud"))?;
        let window = envelope::window(set.not_before.as_ref(), set.expiration_time.as_ref())?;
        let issued = envelope::seconds(set.issued_at.as_ref(), "iat")?;
        ensure(issued == window.not_before(), AuthError::Encoding("iat"))?;
        let serial = envelope::fixed::<SERIAL_BYTES>(set.cwt_id.as_deref(), "cti")?;
        let issuer = set.issuer.ok_or_else(|| fail(AuthError::Encoding("iss")))?;
        let subject = set
            .subject
            .ok_or_else(|| fail(AuthError::Encoding("sub")))?;
        let mut rest = set.rest.into_iter();
        let (Some((label, cnf)), None) = (rest.next(), rest.next()) else {
            lgwks_std::trace::debug!(target: "lgwks_auth", "claims hold other than one cnf");
            return Err(fail(AuthError::Encoding("credential claims")));
        };
        ensure(
            label == ClaimName::Assigned(iana::CwtClaimName::Cnf),
            AuthError::Encoding("cnf"),
        )?;
        Ok(Self {
            issuer: envelope::name("iss", &issuer)?,
            subject: envelope::name("sub", &subject)?,
            window,
            serial,
            key: confirmed_key(cnf)?,
        })
    }
}

/// A signed statement that a named subject holds a composite key, in a
/// COSE_Sign1 envelope over CWT claims.
///
/// Parsing proves nothing; [`Trust::check`](crate::Trust::check) verifies it.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([1; 32]);
/// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
/// let issuer = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
/// let again = lgwks_auth::Credential::from_bytes(&issuer.to_bytes())?;
/// assert_eq!(again.subject(), "billing");
/// assert_eq!(again.issuer(), "root");
/// assert_eq!(again.window(), year);
/// assert_eq!(again.key(), &key.verifying_key());
/// assert_eq!(again.serial(), issuer.serial());
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Credential {
    /// The envelope's bytes as they arrived.
    bytes: Vec<u8>,
    /// The parsed envelope.
    envelope: CoseSign1,
    /// The parsed claims.
    claims: Claims,
}

impl Credential {
    /// Parses a credential envelope. The signature is not checked here.
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 64 KiB; [`AuthError::Encoding`] or
    /// [`AuthError::Length`] for a malformed envelope or claim.
    ///
    /// ```
    /// assert!(lgwks_auth::Credential::from_bytes(b"not cbor").is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        let Opened { envelope, payload } =
            envelope::open(bytes, MAX_CREDENTIAL_BYTES, "credential")?;
        envelope::bare(&envelope, "credential")?;
        let claims = Claims::decode(&payload)?;
        let kid = &envelope.protected.header.key_id;
        let kid_ok = if envelope::algorithm(&envelope) == Some(ROOT_ALG) {
            envelope::issuer_name("sub", &claims.subject)?;
            kid.is_empty() && claims.issuer == ROOT_NAME
        } else {
            kid.len() == SERIAL_BYTES
        };
        ensure(kid_ok, AuthError::Encoding("credential key id"))?;
        Ok(Self {
            bytes: bytes.to_vec(),
            envelope,
            claims,
        })
    }

    /// The envelope's bytes: a tagged COSE_Sign1 (CBOR tag 18).
    ///
    /// ```
    /// assert!(lgwks_auth::Credential::from_bytes(&[0xD2]).is_err());
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// Who holds the key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(credential.subject(), "alice");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.claims.subject
    }

    /// Who signed it: an issuer's name, or `root`.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(credential.issuer(), "billing");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.claims.issuer
    }

    /// The 16-byte serial a revocation list names.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_ne!(credential.serial(), certified.serial());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn serial(&self) -> [u8; SERIAL_BYTES] {
        self.claims.serial
    }

    /// When it is valid.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(credential.window(), year);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn window(&self) -> Window {
        self.claims.window
    }

    /// The holder's public key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(credential.key(), &alice.verifying_key());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.claims.key
    }

    /// Whether the root signed it, which makes it an issuer's credential.
    pub(crate) fn root_signed(&self) -> bool {
        envelope::algorithm(&self.envelope) == Some(ROOT_ALG)
    }

    /// The serial of the issuer credential that signed it; empty for a root's.
    pub(crate) fn issuer_serial(&self) -> &[u8] {
        &self.envelope.protected.header.key_id
    }

    /// SHA3-256 of what its signature covers, which a sign-in proof binds.
    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        envelope::fingerprint(&self.envelope)
    }

    /// Verifies its signature under `check`.
    pub(crate) fn verify(&self, check: &Check<'_>) -> Result<(), AuthError> {
        envelope::verify(&self.envelope, check, CREDENTIAL_CONTEXT)
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("issuer", &self.claims.issuer)
            .field("subject", &self.claims.subject)
            .field("window", &self.claims.window)
            .finish_non_exhaustive()
    }
}

/// What a new credential names.
struct Grant<'grant> {
    /// The signer's name.
    issuer: &'grant str,
    /// The signer's credential serial; empty for the root.
    kid: Vec<u8>,
    /// The holder's name.
    subject: &'grant str,
    /// The holder's key.
    key: &'grant VerifyingKey,
    /// When it is valid.
    window: Window,
}

/// Issues the credential `grant` describes, signed by `signer`.
fn issue(
    signer: &Signer<'_>,
    grant: Grant<'_>,
    entropy: &mut Entropy,
) -> Result<Credential, AuthError> {
    let claims = Claims {
        issuer: envelope::name("issuer", grant.issuer)?,
        subject: envelope::name("subject", grant.subject)?,
        window: grant.window,
        serial: entropy.begin()?.array::<SERIAL_BYTES>(),
        key: grant.key.clone(),
    };
    let bytes = envelope::seal(
        signer,
        grant.kid,
        claims.encode()?,
        CREDENTIAL_CONTEXT,
        Header::default(),
        entropy,
    )?;
    Credential::from_bytes(&bytes)
}

impl RootSigningKey {
    /// Certifies `name` as an issuer holding `key` for `window`. A verifier
    /// admits the issuer with [`Trust::admit`](crate::Trust::admit).
    ///
    /// # Errors
    ///
    /// [`AuthError::Encoding`] for an empty name, one past 255 bytes or one
    /// with a control character; [`AuthError::Entropy`] when the OS refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([8; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// let issuer = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// assert!(lgwks_auth::Issuer::new(key, &issuer).is_ok());
    /// # Ok(()) }
    /// ```
    pub fn certify(
        &self,
        name: &str,
        key: &VerifyingKey,
        window: Window,
        entropy: &mut Entropy,
    ) -> Result<Credential, AuthError> {
        let grant = Grant {
            issuer: ROOT_NAME,
            kid: Vec::new(),
            subject: &envelope::issuer_name("issuer name", name)?,
            key,
            window,
        };
        issue(&Signer::Root(self), grant, entropy)
    }
}

/// An issuer: a composite key and the root-signed credential that names it.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([9; 32]);
/// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
/// let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
/// let issuer = lgwks_auth::Issuer::new(key, &certified)?;
/// assert_eq!(issuer.serial(), certified.serial());
/// assert_eq!(issuer.credential().subject(), "billing");
/// let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
/// assert_eq!(credential.issuer(), "billing");
/// # Ok(()) }
/// ```
pub struct Issuer {
    /// The issuer's composite key.
    key: SigningKey,
    /// The root-signed credential that names it.
    credential: Credential,
}

impl Issuer {
    /// Pairs `key` with the root-signed `credential` that names it.
    ///
    /// # Errors
    ///
    /// [`AuthError::Mismatch`] when `credential` is not root-signed or names
    /// another key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([10; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let other = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// assert!(lgwks_auth::Issuer::new(other, &certified).is_err());
    /// # Ok(()) }
    /// ```
    pub fn new(key: SigningKey, credential: &Credential) -> Result<Self, AuthError> {
        ensure(
            credential.root_signed(),
            AuthError::Mismatch("issuer credential"),
        )?;
        ensure(
            key.verifying_key() == *credential.key(),
            AuthError::Mismatch("issuer key"),
        )?;
        Ok(Self {
            key,
            credential: credential.clone(),
        })
    }

    /// Issues a credential naming `subject` as the holder of `key`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Encoding`] for a bad subject name;
    /// [`AuthError::Entropy`] when the OS refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// let bob = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let granted = issuer.issue("bob", &bob.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(granted.subject(), "bob");
    /// # Ok(()) }
    /// ```
    pub fn issue(
        &self,
        subject: &str,
        key: &VerifyingKey,
        window: Window,
        entropy: &mut Entropy,
    ) -> Result<Credential, AuthError> {
        let grant = Grant {
            issuer: self.credential.subject(),
            kid: self.credential.serial().to_vec(),
            subject,
            key,
            window,
        };
        issue(&Signer::Composite(&self.key), grant, entropy)
    }

    /// The root-signed credential that names this issuer.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(issuer.credential().subject(), "billing");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn credential(&self) -> &Credential {
        &self.credential
    }

    /// The serial of this issuer's credential, which the root revokes.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// assert_eq!(issuer.serial(), certified.serial());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn serial(&self) -> [u8; SERIAL_BYTES] {
        self.credential.serial()
    }

    /// The issuer's composite key, for its revocation lists.
    pub(crate) const fn key(&self) -> &SigningKey {
        &self.key
    }
}

impl fmt::Debug for Issuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issuer")
            .field("name", &self.credential.subject())
            .finish_non_exhaustive()
    }
}
