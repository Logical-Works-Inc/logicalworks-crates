//! Sign-in by challenge and proof (ADR 0102).
//!
//! The verifier makes a challenge: a CWT claims set with its audience, a
//! window and a 32-byte nonce in the CWT ID. The holder signs the challenge's
//! exact bytes in a COSE_Sign1 envelope with the key its credential names,
//! and carries the credential in an unprotected header. The verifier consumes
//! the challenge it made, so one challenge signs in once.

use crate::credential::{Credential, MAX_CREDENTIAL_BYTES};
use crate::entropy::Entropy;
use crate::envelope::{self, Check, Opened, Signer, Window, malformed};
use crate::error::{AuthError, ensure, fail};
use crate::sign::SigningKey;
use crate::trust::{Identity, Trust};
use lgwks_deps::coset::cbor::value::Value;
use lgwks_deps::coset::cwt::ClaimsSet;
use lgwks_deps::coset::{CborSerializable as _, CoseSign1, Header, Label};
use std::fmt;

/// The composite signature context of a sign-in proof.
const SIGN_IN_CONTEXT: &[u8] = b"lgwks-auth sign-in v1";
/// The private-use header label that carries the holder's credential.
const CREDENTIAL_LABEL: i64 = -65_601;
/// A challenge nonce's width.
const NONCE_BYTES: usize = 32;
/// The most bytes a challenge may hold.
const MAX_CHALLENGE_BYTES: usize = 1_024;
/// The most bytes a proof may hold: a credential, the challenge and a signature.
const MAX_PROOF_BYTES: usize = MAX_CREDENTIAL_BYTES + 16 * 1024;

/// One sign-in attempt, made by the verifier and answered once.
///
/// It is not `Clone`: [`Trust::sign_in`] takes it by value, so a process
/// cannot spend one twice. A verifier that stores it across a restart must
/// delete it when it is spent.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::os()?;
/// let window = lgwks_auth::Window::new(1_800_000_000, 1_800_000_300)?;
/// let challenge = lgwks_auth::Challenge::new("https://forge.example", window, &mut entropy)?;
/// let again = lgwks_auth::Challenge::from_bytes(&challenge.to_bytes())?;
/// assert_eq!(again.audience(), "https://forge.example");
/// assert_eq!(again.window(), window);
/// # Ok(()) }
/// ```
pub struct Challenge {
    /// The CWT bytes the holder signs.
    bytes: Vec<u8>,
    /// Who is asking.
    audience: String,
    /// When an answer counts.
    window: Window,
}

impl Challenge {
    /// A fresh challenge from `audience`, answerable inside `window`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Encoding`] for a bad audience name;
    /// [`AuthError::Entropy`] when the OS refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// let window = lgwks_auth::Window::new(1_800_000_100, 1_800_000_400)?;
    /// let challenge = lgwks_auth::Challenge::new("forge", window, &mut entropy)?;
    /// assert_eq!(challenge.audience(), "forge");
    /// # Ok(()) }
    /// ```
    pub fn new(audience: &str, window: Window, entropy: &mut Entropy) -> Result<Self, AuthError> {
        let audience = envelope::name("audience", audience)?;
        let nonce = entropy.begin()?.array::<NONCE_BYTES>();
        let bytes = ClaimsSet {
            audience: Some(audience.clone()),
            expiration_time: Some(envelope::stamp(window.expires())?),
            not_before: Some(envelope::stamp(window.not_before())?),
            issued_at: Some(envelope::stamp(window.not_before())?),
            cwt_id: Some(nonce.to_vec()),
            ..ClaimsSet::default()
        }
        .to_vec()
        .map_err(malformed("challenge"))?;
        Ok(Self {
            bytes,
            audience,
            window,
        })
    }

    /// Parses a stored challenge.
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 1 KiB; [`AuthError::Encoding`] or
    /// [`AuthError::Length`] when malformed.
    ///
    /// ```
    /// assert!(lgwks_auth::Challenge::from_bytes(&[0xA0]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        ensure(
            bytes.len() <= MAX_CHALLENGE_BYTES,
            AuthError::TooLarge {
                field: "challenge",
                limit: MAX_CHALLENGE_BYTES,
            },
        )?;
        let set = ClaimsSet::from_slice(bytes).map_err(malformed("challenge"))?;
        let plain = set.issuer.is_none() && set.subject.is_none() && set.rest.is_empty();
        ensure(plain, AuthError::Encoding("challenge"))?;
        let window = envelope::window(set.not_before.as_ref(), set.expiration_time.as_ref())?;
        let issued = envelope::seconds(set.issued_at.as_ref(), "iat")?;
        ensure(issued == window.not_before(), AuthError::Encoding("iat"))?;
        envelope::fixed::<NONCE_BYTES>(set.cwt_id.as_deref(), "nonce")?;
        let audience = set
            .audience
            .ok_or_else(|| fail(AuthError::Encoding("aud")))?;
        Ok(Self {
            bytes: bytes.to_vec(),
            audience: envelope::name("aud", &audience)?,
            window,
        })
    }

    /// The CWT bytes the holder signs.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let five_minutes = lgwks_auth::Window::new(1_800_000_100, 1_800_000_400)?;
    /// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// let stored = lgwks_auth::Challenge::from_bytes(&challenge.to_bytes())?;
    /// assert_eq!(stored.audience(), challenge.audience());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// Who is asking. A holder answers only an audience it means to sign in to.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let five_minutes = lgwks_auth::Window::new(1_800_000_100, 1_800_000_400)?;
    /// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// assert_eq!(challenge.audience(), "forge");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// When an answer counts.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let five_minutes = lgwks_auth::Window::new(1_800_000_100, 1_800_000_400)?;
    /// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// assert_eq!(challenge.window(), five_minutes);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn window(&self) -> Window {
        self.window
    }
}

impl fmt::Debug for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Challenge")
            .field("audience", &self.audience)
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

/// A holder's signed answer to one challenge, carrying its credential.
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
/// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
/// # trust.admit(&certified)?;
/// # let now = 1_800_000_100;
/// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
/// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
/// # let five_minutes = lgwks_auth::Window::new(now, now + 300)?;
/// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
/// # let proof = lgwks_auth::Proof::create(&alice, &credential, &challenge, "forge", now, &mut entropy)?;
/// let sent = lgwks_auth::Proof::from_bytes(&proof.to_bytes())?;
/// assert_eq!(trust.sign_in(challenge, &sent, now + 1)?.subject(), "alice");
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Proof {
    /// The envelope's bytes as they arrived.
    bytes: Vec<u8>,
    /// The parsed envelope.
    envelope: CoseSign1,
    /// The challenge bytes it signs.
    payload: Vec<u8>,
    /// The holder's credential.
    credential: Credential,
}

impl Proof {
    /// Signs `challenge` with `key`, which `credential` must name, only when
    /// the challenge names `audience`, the verifier the holder means to sign
    /// in to, and is open at `now`. A phishing verifier that passes on
    /// another's challenge gets a refusal, not a proof.
    ///
    /// # Errors
    ///
    /// [`AuthError::Mismatch`] when `credential` names another key or the
    /// challenge another audience; [`AuthError::Window`] outside the
    /// challenge's window; [`AuthError::Entropy`] when the OS refuses.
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
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let five_minutes = lgwks_auth::Window::new(now, now + 300)?;
    /// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// let proof = lgwks_auth::Proof::create(&alice, &credential, &challenge, "forge", now, &mut entropy)?;
    /// assert_eq!(trust.sign_in(challenge, &proof, now + 1)?.subject(), "alice");
    /// # Ok(()) }
    /// ```
    pub fn create(
        key: &SigningKey,
        credential: &Credential,
        challenge: &Challenge,
        audience: &str,
        now: u64,
        entropy: &mut Entropy,
    ) -> Result<Self, AuthError> {
        ensure(
            key.verifying_key() == *credential.key(),
            AuthError::Mismatch("holder key"),
        )?;
        ensure(
            challenge.audience == audience,
            AuthError::Mismatch("challenge audience"),
        )?;
        ensure(challenge.window.holds(now), AuthError::Window("challenge"))?;
        let unprotected = Header {
            rest: vec![(
                Label::Int(CREDENTIAL_LABEL),
                Value::Bytes(credential.to_bytes()),
            )],
            ..Header::default()
        };
        let bytes = envelope::seal(
            &Signer::Composite(key),
            credential.fingerprint().to_vec(),
            challenge.to_bytes(),
            SIGN_IN_CONTEXT,
            unprotected,
            entropy,
        )?;
        Self::from_bytes(&bytes)
    }

    /// Parses a proof. The signatures are checked by [`Trust::sign_in`].
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 80 KiB; [`AuthError::Encoding`] when
    /// malformed.
    ///
    /// ```
    /// assert!(lgwks_auth::Proof::from_bytes(b"").is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        let Opened { envelope, payload } = envelope::open(bytes, MAX_PROOF_BYTES, "proof")?;
        // The credential's label is the one unprotected entry a proof may carry,
        // and the lone-credential check below holds `rest` to it. Every other
        // field must be empty, judged on the whole header rather than a list
        // of its fields, so a field coset adds later is refused too.
        let mut beside = envelope.unprotected.clone();
        beside.rest.clear();
        if !beside.is_empty() {
            lgwks_std::trace::debug!(target: "lgwks_auth", "proof carries unprotected header");
            return Err(fail(AuthError::Encoding("proof unprotected header")));
        }
        let mut rest = envelope.unprotected.rest.iter();
        let (Some(&(Label::Int(CREDENTIAL_LABEL), Value::Bytes(ref carried))), None) =
            (rest.next(), rest.next())
        else {
            lgwks_std::trace::debug!(target: "lgwks_auth", "proof carries no lone credential");
            return Err(fail(AuthError::Encoding("proof credential")));
        };
        let credential = Credential::from_bytes(carried)?;
        Ok(Self {
            bytes: bytes.to_vec(),
            envelope,
            payload,
            credential,
        })
    }

    /// The envelope's bytes: a tagged COSE_Sign1 (CBOR tag 18).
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
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let five_minutes = lgwks_auth::Window::new(now, now + 300)?;
    /// # let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// # let proof = lgwks_auth::Proof::create(&alice, &credential, &challenge, "forge", now, &mut entropy)?;
    /// let sent = lgwks_auth::Proof::from_bytes(&proof.to_bytes())?;
    /// assert_eq!(sent.to_bytes(), proof.to_bytes());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }
}

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proof")
            .field("credential", &self.credential)
            .finish_non_exhaustive()
    }
}

impl Trust {
    /// Signs a holder in: `proof` answers exactly `challenge` inside its
    /// window, the key its credential names signed it over that credential's
    /// fingerprint, and the credential checks at `now`. The signature is
    /// checked before the chain, so only the key's holder learns whether a
    /// credential is revoked. The challenge is consumed either way.
    ///
    /// # Errors
    ///
    /// [`AuthError::Window`] for a challenge outside its window;
    /// [`AuthError::Mismatch`] for a proof of another challenge or another
    /// credential; [`AuthError::Verification`] for a bad proof signature;
    /// then every error of [`Trust::check`].
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([4; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, 1_800_000_000)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, 1_800_000_000)?;
    /// let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// let now = 1_800_000_100;
    /// let five_minutes = lgwks_auth::Window::new(now, now + 300)?;
    /// let challenge = lgwks_auth::Challenge::new("forge", five_minutes, &mut entropy)?;
    /// let proof =
    ///     lgwks_auth::Proof::create(&alice, &credential, &challenge, "forge", now, &mut entropy)?;
    /// let sent = lgwks_auth::Proof::from_bytes(&proof.to_bytes())?;
    /// let who = trust.sign_in(challenge, &sent, now + 1)?;
    /// assert_eq!(who.subject(), "alice");
    /// # Ok(()) }
    /// ```
    pub fn sign_in(
        &self,
        challenge: Challenge,
        proof: &Proof,
        now: u64,
    ) -> Result<Identity, AuthError> {
        let Challenge { bytes, window, .. } = challenge;
        ensure(window.holds(now), AuthError::Window("challenge"))?;
        ensure(proof.payload == bytes, AuthError::Mismatch("challenge"))?;
        let kid = proof.envelope.protected.header.key_id.as_slice();
        ensure(
            kid == proof.credential.fingerprint(),
            AuthError::Mismatch("proof key id"),
        )?;
        envelope::verify(
            &proof.envelope,
            &Check::Composite(proof.credential.key()),
            SIGN_IN_CONTEXT,
        )?;
        self.check(&proof.credential, now)
    }
}
