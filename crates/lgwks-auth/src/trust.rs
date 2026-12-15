//! The verifier's side (ADR 0102): admitted issuers, revocation lists that
//! fail closed, and the identity a checked credential names.
//!
//! A revocation list is a COSE_Sign1 envelope over CWT claims: the signer's
//! name, not-before (its issued-at), expiry, and the revoked serials in a
//! private claim. A verifier checks a holder's credential only while it holds
//! an unexpired list from the root and from the credential's issuer, so a
//! verifier that stops fetching lists refuses instead of trusting.

use crate::credential::{Credential, Issuer};
use crate::entropy::Entropy;
use crate::envelope::{
    self, Check, Opened, ROOT_ALG, ROOT_NAME, SERIAL_BYTES, Serial, Signer, Window, malformed,
};
use crate::error::{AuthError, ensure, fail};
use crate::root::{RootSigningKey, RootVerifyingKey};
use crate::sign::VerifyingKey;
use lgwks_deps::coset::CborSerializable as _;
use lgwks_deps::coset::cbor::value::Value;
use lgwks_deps::coset::cwt::{ClaimName, ClaimsSet};
use lgwks_deps::coset::{CoseSign1, Header};
use lgwks_deps::sha3::{Digest as _, Sha3_256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The issuer bound, driven with a table filled past what root signatures
/// could afford.
#[cfg(test)]
mod sim_capacity;

/// Who a checked credential names.
mod identity;
pub use identity::Identity;

/// The composite signature context of a revocation list.
const REVOCATIONS_CONTEXT: &[u8] = b"lgwks-auth revocations v1";
/// The private-use CWT claim that lists the revoked serials.
const REVOKED_CLAIM: i64 = -65_601;
/// The most serials one list names.
pub(crate) const MAX_REVOKED: usize = 65_536;
/// The most bytes a list envelope may hold: 65,536 serials at 17 bytes each,
/// a root signature, and room for the headers.
pub(crate) const MAX_REVOCATIONS_BYTES: usize = 1_280 * 1024;
/// The most issuers one verifier admits.
pub(crate) const MAX_ISSUERS: usize = 1_024;
/// The most pruned issuers one verifier remembers, as many as one list names.
pub(crate) const MAX_RETIRED: usize = MAX_REVOKED;
/// The longest an issuer's list lives: a withheld newer list can hide a
/// revocation for at most this long (RFC 5280 §5.1.2.5 nextUpdate).
const MAX_ISSUER_LIST_SECONDS: u64 = 31 * 86_400;
/// The longest the root's list lives; the root key stays offline, so it
/// signs rarely, as a root CA's CRL is yearly.
const MAX_ROOT_LIST_SECONDS: u64 = 366 * 86_400;
/// How far ahead of the verifier's clock a list may start.
const MAX_SKEW_SECONDS: u64 = 300;

/// A signed list of revoked serials, valid for a window.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([1; 32]);
/// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
/// let list = root.revoke(&[[7; 16]], week, &mut entropy)?;
/// let again = lgwks_auth::Revocations::from_bytes(&list.to_bytes())?;
/// assert_eq!(again.window(), week);
/// assert!(again.names([7; 16]));
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Revocations {
    /// The envelope's bytes as they arrived.
    bytes: Vec<u8>,
    /// The parsed envelope.
    envelope: CoseSign1,
    /// The signer's name.
    signer: String,
    /// When the list is valid.
    window: Window,
    /// The revoked serials.
    serials: BTreeSet<Serial>,
}

impl Revocations {
    /// Parses a list envelope. The signature is checked by
    /// [`Trust::update`], not here.
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 1.25 MiB or 65,536 serials;
    /// [`AuthError::Window`] for an issuer's list that lives past 31 days or
    /// the root's past 366; [`AuthError::Encoding`] or [`AuthError::Length`]
    /// when malformed.
    ///
    /// ```
    /// assert!(lgwks_auth::Revocations::from_bytes(b"").is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        let Opened { envelope, payload } =
            envelope::open(bytes, MAX_REVOCATIONS_BYTES, "revocation list")?;
        envelope::bare(&envelope, "revocation list")?;
        let set = ClaimsSet::from_slice(&payload).map_err(malformed("revocation claims"))?;
        let plain = set.subject.is_none() && set.audience.is_none() && set.cwt_id.is_none();
        ensure(plain, AuthError::Encoding("revocation claims"))?;
        let window = envelope::window(set.not_before.as_ref(), set.expiration_time.as_ref())?;
        let issued = envelope::seconds(set.issued_at.as_ref(), "iat")?;
        ensure(issued == window.not_before(), AuthError::Encoding("iat"))?;
        let signer = set.issuer.ok_or_else(|| fail(AuthError::Encoding("iss")))?;
        let mut rest = set.rest.into_iter();
        let (Some((label, Value::Array(items))), None) = (rest.next(), rest.next()) else {
            lgwks_std::trace::debug!(target: "lgwks_auth", "list claims hold no lone serial array");
            return Err(fail(AuthError::Encoding("revoked serials")));
        };
        ensure(
            label == ClaimName::PrivateUse(REVOKED_CLAIM),
            AuthError::Encoding("revoked serials"),
        )?;
        ensure(
            items.len() <= MAX_REVOKED,
            AuthError::TooLarge {
                field: "revoked serials",
                limit: MAX_REVOKED,
            },
        )?;
        let mut serials = BTreeSet::new();
        for item in items {
            let Value::Bytes(serial) = item else {
                lgwks_std::trace::debug!(target: "lgwks_auth", "a revoked serial is not a bstr");
                return Err(fail(AuthError::Encoding("revoked serial")));
            };
            serials.insert(envelope::fixed::<SERIAL_BYTES>(
                Some(&serial),
                "revoked serial",
            )?);
        }
        let root = envelope::algorithm(&envelope) == Some(ROOT_ALG);
        let kid_ok = if root {
            envelope.protected.header.key_id.is_empty() && signer == ROOT_NAME
        } else {
            envelope::issuer_name("iss", &signer)?;
            envelope.protected.header.key_id.len() == SERIAL_BYTES
        };
        ensure(kid_ok, AuthError::Encoding("revocation key id"))?;
        lives(window, root)?;
        Ok(Self {
            bytes: bytes.to_vec(),
            envelope,
            signer: envelope::name("iss", &signer)?,
            window,
            serials,
        })
    }

    /// The envelope's bytes: a tagged COSE_Sign1 (CBOR tag 18).
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// let list = root.revoke(&[], week, &mut entropy)?;
    /// assert!(!list.to_bytes().is_empty());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// When the list is valid; a verifier refuses after it expires.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// let list = root.revoke(&[], week, &mut entropy)?;
    /// assert_eq!(list.window(), week);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn window(&self) -> Window {
        self.window
    }

    /// Whether the list names `serial`.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// let list = root.revoke(&[[7; 16]], week, &mut entropy)?;
    /// assert!(list.names([7; 16]) && !list.names([8; 16]));
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn names(&self, serial: [u8; SERIAL_BYTES]) -> bool {
        self.serials.contains(&serial)
    }
}

impl fmt::Debug for Revocations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Revocations")
            .field("signer", &self.signer)
            .field("window", &self.window)
            .field("serials", &self.serials.len())
            .finish()
    }
}

/// Refuses a list window longer than its signer's bound: 366 days for the
/// root's, 31 for an issuer's.
fn lives(window: Window, root: bool) -> Result<(), AuthError> {
    let longest = if root {
        MAX_ROOT_LIST_SECONDS
    } else {
        MAX_ISSUER_LIST_SECONDS
    };
    let lifetime = window.expires().saturating_sub(window.not_before());
    ensure(
        lifetime <= longest,
        AuthError::Window("revocation list lifetime"),
    )
}

/// Signs a list of `serials` for `window`.
fn revoke(
    signer: &Signer<'_>,
    name: &str,
    kid: Vec<u8>,
    serials: &[[u8; SERIAL_BYTES]],
    window: Window,
    entropy: &mut Entropy,
) -> Result<Revocations, AuthError> {
    ensure(
        serials.len() <= MAX_REVOKED,
        AuthError::TooLarge {
            field: "revoked serials",
            limit: MAX_REVOKED,
        },
    )?;
    lives(window, matches!(*signer, Signer::Root(_)))?;
    let unique: BTreeSet<Serial> = serials.iter().copied().collect();
    let items = unique
        .iter()
        .map(|serial| Value::Bytes(serial.to_vec()))
        .collect();
    let claims = ClaimsSet {
        issuer: Some(envelope::name("issuer", name)?),
        expiration_time: Some(envelope::stamp(window.expires())?),
        not_before: Some(envelope::stamp(window.not_before())?),
        issued_at: Some(envelope::stamp(window.not_before())?),
        rest: vec![(ClaimName::PrivateUse(REVOKED_CLAIM), Value::Array(items))],
        ..ClaimsSet::default()
    };
    let payload = claims.to_vec().map_err(malformed("revocation claims"))?;
    let bytes = envelope::seal(
        signer,
        kid,
        payload,
        REVOCATIONS_CONTEXT,
        Header::default(),
        entropy,
    )?;
    Revocations::from_bytes(&bytes)
}

impl RootSigningKey {
    /// Signs the root's revocation list: the serials of issuer credentials
    /// it revokes. A verifier needs an unexpired one to check anything.
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 65,536 serials; [`AuthError::Entropy`]
    /// when the OS refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// let list = root.revoke(&[[7; 16]], week, &mut entropy)?;
    /// assert!(list.names([7; 16]));
    /// # Ok(()) }
    /// ```
    pub fn revoke(
        &self,
        serials: &[[u8; SERIAL_BYTES]],
        window: Window,
        entropy: &mut Entropy,
    ) -> Result<Revocations, AuthError> {
        revoke(
            &Signer::Root(self),
            ROOT_NAME,
            Vec::new(),
            serials,
            window,
            entropy,
        )
    }
}

impl Issuer {
    /// Signs this issuer's revocation list: the serials of holder
    /// credentials it revokes. Publish a fresh one before the last expires.
    ///
    /// # Errors
    ///
    /// [`AuthError::TooLarge`] past 65,536 serials; [`AuthError::Entropy`]
    /// when the OS refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([2; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// let list = issuer.revoke(&[], week, &mut entropy)?;
    /// assert!(!list.names([0; 16]));
    /// # Ok(()) }
    /// ```
    pub fn revoke(
        &self,
        serials: &[[u8; SERIAL_BYTES]],
        window: Window,
        entropy: &mut Entropy,
    ) -> Result<Revocations, AuthError> {
        revoke(
            &Signer::Composite(self.key()),
            self.credential().subject(),
            self.serial().to_vec(),
            serials,
            window,
            entropy,
        )
    }
}

/// An issuer the root vouched for.
struct Admitted {
    /// Its name.
    name: String,
    /// Its composite key.
    key: VerifyingKey,
    /// Its credential's window.
    window: Window,
    /// SHA3-256 of its key, so revoking one of its serials revokes the key
    /// under every serial the root certified it.
    key_digest: [u8; 32],
}

/// The newest list held from one signer.
struct Held {
    /// When it is valid.
    window: Window,
    /// The revoked serials.
    serials: BTreeSet<Serial>,
    /// SHA3-256 of what its signature covers, so a second list of the same
    /// instant is refused and a re-encoded copy of this one is not.
    digest: [u8; 32],
}

/// A verifier: one root key, the issuers it vouched for, and the newest
/// revocation list from each signer. Bounded at 1,024 issuers.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([3; 32]);
/// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
/// let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
/// let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
/// let issuer = lgwks_auth::Issuer::new(key, &certified)?;
/// let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
///
/// let mut trust = lgwks_auth::Trust::new(root.verifying_key());
/// trust.admit(&certified)?;
/// let now = 1_800_000_100;
/// trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
/// trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
/// let who = trust.check(&credential, now)?;
/// assert_eq!((who.issuer(), who.subject()), ("billing", "alice"));
/// assert_eq!(who.issuer_serial(), certified.serial());
/// assert_eq!(who.serial(), credential.serial());
/// assert_eq!(who.window(), year);
/// assert_eq!(who.key(), &alice.verifying_key());
/// # Ok(()) }
/// ```
pub struct Trust {
    /// The root key every chain ends at.
    root: RootVerifyingKey,
    /// Admitted issuers, by their credential's serial.
    issuers: BTreeMap<Serial, Admitted>,
    /// The root's newest list.
    root_list: Option<Held>,
    /// Each issuer's newest list, by its credential's serial.
    lists: BTreeMap<Serial, Held>,
    /// The key digest and serial of each pruned issuer, so a root list that
    /// names the serial still revokes the key. At most [`MAX_RETIRED`].
    retired: BTreeSet<([u8; 32], Serial)>,
}

impl Trust {
    /// A verifier that trusts `root` and nothing else yet.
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
    /// let trust = lgwks_auth::Trust::new(root.verifying_key());
    /// assert!(trust.check(&credential, 1_800_000_100).is_err());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn new(root: RootVerifyingKey) -> Self {
        Self {
            root,
            issuers: BTreeMap::new(),
            root_list: None,
            lists: BTreeMap::new(),
            retired: BTreeSet::new(),
        }
    }

    /// Admits the issuer a root-signed `credential` names.
    ///
    /// # Errors
    ///
    /// [`AuthError::Mismatch`] for a credential the root did not sign;
    /// [`AuthError::Verification`] for a bad signature;
    /// [`AuthError::TooLarge`] past 1,024 issuers.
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
    /// let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// trust.admit(&certified)?;
    /// assert!(trust.admit(&credential).is_err());
    /// # Ok(()) }
    /// ```
    pub fn admit(&mut self, credential: &Credential) -> Result<(), AuthError> {
        ensure(
            credential.root_signed(),
            AuthError::Mismatch("issuer credential"),
        )?;
        credential.verify(&Check::Root(&self.root))?;
        let serial = credential.serial();
        ensure(
            self.issuers.contains_key(&serial) || self.issuers.len() < MAX_ISSUERS,
            AuthError::TooLarge {
                field: "admitted issuers",
                limit: MAX_ISSUERS,
            },
        )?;
        self.issuers.insert(
            serial,
            Admitted {
                name: credential.subject().to_owned(),
                key: credential.key().clone(),
                window: credential.window(),
                key_digest: Sha3_256::digest(credential.key().to_bytes()).into(),
            },
        );
        Ok(())
    }

    /// Admits the issuer `credential` names as [`Trust::admit`] does, and when
    /// the 1,024 slots are full, first forgets each issuer whose credential
    /// expired by `now`. Answers how many it forgot, so a verifier that
    /// rotates issuers is never wedged (#1270).
    ///
    /// A forgotten issuer's credentials are refused at `now` or later, as they
    /// were. Its serial and key digest stay behind, at most 65,536 of them,
    /// so a root list naming that serial still revokes the key under every
    /// serial the root certified it, an issuer admitted later included.
    ///
    /// # Errors
    ///
    /// As [`Trust::admit`]; [`AuthError::TooLarge`] when no issuer had
    /// expired by `now`, or 65,536 are already forgotten.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// assert_eq!(trust.admit_at(&certified, 1_800_000_100)?, 0);
    /// # Ok(()) }
    /// ```
    pub fn admit_at(&mut self, credential: &Credential, now: u64) -> Result<usize, AuthError> {
        match self.admit(credential) {
            Err(AuthError::TooLarge { .. }) => {
                let pruned = self.prune(now);
                self.admit(credential)?;
                Ok(pruned)
            }
            admitted => admitted.map(|()| 0),
        }
    }

    /// Forgets each admitted issuer whose credential expired by `now`, with
    /// its revocation list, keeping its serial and key digest in `retired`
    /// while there is room; answers how many.
    fn prune(&mut self, now: u64) -> usize {
        let room = MAX_RETIRED.saturating_sub(self.retired.len());
        let expired: Vec<Serial> = self
            .issuers
            .iter()
            .filter(|entry| entry.1.window.expires() <= now)
            .map(|entry| *entry.0)
            .take(room)
            .collect();
        for serial in &expired {
            if let Some(issuer) = self.issuers.remove(serial) {
                self.retired.insert((issuer.key_digest, *serial));
            }
            self.lists.remove(serial);
        }
        expired.len()
    }

    /// Loads a revocation list from the root or an admitted issuer, in place
    /// of the one held from that signer.
    ///
    /// # Errors
    ///
    /// [`AuthError::Window`] for a list that starts more than five minutes
    /// after `now`, which would freeze every check until then;
    /// [`AuthError::UnknownIssuer`] for an issuer not admitted;
    /// [`AuthError::Verification`] for a bad signature;
    /// [`AuthError::Rollback`] for a list older than the one held, or another
    /// list of the same instant.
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
    /// let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// trust.admit(&certified)?;
    /// trust.update(&root.revoke(&[], week, &mut entropy)?, 1_800_000_100)?;
    /// trust.update(&issuer.revoke(&[], week, &mut entropy)?, 1_800_000_100)?;
    /// assert!(trust.check(&credential, 1_800_000_100).is_ok());
    /// # Ok(()) }
    /// ```
    pub fn update(&mut self, list: &Revocations, now: u64) -> Result<(), AuthError> {
        ensure(
            list.window.not_before() <= now.saturating_add(MAX_SKEW_SECONDS),
            AuthError::Window("revocation list start"),
        )?;
        if envelope::algorithm(&list.envelope) == Some(ROOT_ALG) {
            envelope::verify(
                &list.envelope,
                &Check::Root(&self.root),
                REVOCATIONS_CONTEXT,
            )?;
            self.root_list = Some(step(self.root_list.as_ref(), list)?);
            return Ok(());
        }
        let kid = Some(list.envelope.protected.header.key_id.as_slice());
        let serial = envelope::fixed::<SERIAL_BYTES>(kid, "revocation key id")?;
        let admitted = self
            .issuers
            .get(&serial)
            .ok_or_else(|| fail(AuthError::UnknownIssuer))?;
        ensure(
            admitted.name == list.signer,
            AuthError::Mismatch("list issuer"),
        )?;
        let check = Check::Composite(&admitted.key);
        envelope::verify(&list.envelope, &check, REVOCATIONS_CONTEXT)?;
        let next = step(self.lists.get(&serial), list)?;
        self.lists.insert(serial, next);
        Ok(())
    }

    /// Checks a holder's credential at `now`: its issuer is admitted, both
    /// signatures verify, every window holds, both lists are unexpired, and
    /// neither names the issuer or the holder.
    ///
    /// # Errors
    ///
    /// [`AuthError::UnknownIssuer`], [`AuthError::Verification`],
    /// [`AuthError::Mismatch`], [`AuthError::Window`],
    /// [`AuthError::StaleRevocations`] or [`AuthError::Revoked`], in that
    /// order of checking.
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
    /// assert_eq!(trust.check(&credential, now)?.subject(), "alice");
    /// # Ok(()) }
    /// ```
    pub fn check(&self, credential: &Credential, now: u64) -> Result<Identity, AuthError> {
        let serial = match Serial::try_from(credential.issuer_serial()) {
            Ok(serial) => serial,
            Err(cause) => {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "root-signed as a holder");
                return Err(fail(AuthError::UnknownIssuer));
            }
        };
        let issuer = self
            .issuers
            .get(&serial)
            .ok_or_else(|| fail(AuthError::UnknownIssuer))?;
        credential.verify(&Check::Composite(&issuer.key))?;
        ensure(
            credential.issuer() == issuer.name,
            AuthError::Mismatch("issuer"),
        )?;
        ensure(
            credential.window().holds(now),
            AuthError::Window("credential"),
        )?;
        ensure(
            issuer.window.holds(now),
            AuthError::Window("issuer credential"),
        )?;
        let root_list = fresh(self.root_list.as_ref(), now)?;
        let key_revoked = self.issuers.iter().any(|(revoked, other)| {
            other.key_digest == issuer.key_digest && root_list.serials.contains(revoked)
        });
        // A pruned serial of the same key revokes it too.
        let digest = issuer.key_digest;
        let retired_revoked = self
            .retired
            .range((digest, [0; SERIAL_BYTES])..=(digest, [u8::MAX; SERIAL_BYTES]))
            .any(|pruned| root_list.serials.contains(&pruned.1));
        ensure(!key_revoked && !retired_revoked, AuthError::Revoked)?;
        let list = fresh(self.lists.get(&serial), now)?;
        ensure(
            !list.serials.contains(&credential.serial()),
            AuthError::Revoked,
        )?;
        Ok(Identity {
            issuer: issuer.name.clone(),
            issuer_serial: serial,
            subject: credential.subject().to_owned(),
            serial: credential.serial(),
            window: credential.window(),
            key: credential.key().clone(),
        })
    }
}

/// The list to hold after `list`, refusing a step back from `held`: an older
/// list, or a different one of the same instant.
fn step(held: Option<&Held>, list: &Revocations) -> Result<Held, AuthError> {
    let digest = envelope::fingerprint(&list.envelope);
    if let Some(held) = held {
        let newer = list.window.not_before() > held.window.not_before();
        let same = list.window.not_before() == held.window.not_before() && digest == held.digest;
        ensure(newer || same, AuthError::Rollback)?;
    }
    Ok(Held {
        window: list.window,
        serials: list.serials.clone(),
        digest,
    })
}

/// The held list, refused when missing or outside its window at `now`.
fn fresh(held: Option<&Held>, now: u64) -> Result<&Held, AuthError> {
    held.filter(|held| held.window.holds(now))
        .ok_or_else(|| fail(AuthError::StaleRevocations))
}

impl fmt::Debug for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trust")
            .field("issuers", &self.issuers.len())
            .field("lists", &self.lists.len())
            .finish_non_exhaustive()
    }
}
