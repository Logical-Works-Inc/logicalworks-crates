//! Root signatures: composite ML-DSA-87 + ECDSA-P384, plus SLH-DSA-SHAKE-256s.
//!
//! A root key signs what everything else trusts (other keys, releases), so it
//! rests on three hardness assumptions: module lattices, the P-384 discrete
//! log, and SHAKE256 alone (FIPS 205). A root signature verifies only when all
//! three do (ADR 0098, decision 4). Both parts sign a root-domain message that
//! carries the root key's fingerprint, and the SLH-DSA part also covers the
//! composite part's bytes, so the SLH-DSA part cannot be lifted out. The
//! composite part alone is an ordinary composite signature over that
//! root-domain message: never load a root key's first 2,689 bytes as a plain
//! [`crate::VerifyingKey`], or a stripped root signature verifies under two
//! assumptions instead of three.
//!
//! Layout: key `composite (2,689) || slh-dsa (64)`; signature
//! `composite (4,635 to 4,731) || slh-dsa (29,792)`.

use crate::entropy::Entropy;
use crate::error::{AuthError, ensure, fail, need, split};
use crate::sign::{
    MAX_SIGNATURE_BYTES, ML_DSA_SIGNATURE_BYTES, Prehash, Signature, SigningKey,
    VERIFYING_KEY_BYTES, VerifyingKey, unreserved,
};
use lgwks_deps::sha2::{Digest, Sha512};
use lgwks_deps::slh_dsa::{
    Shake256s, Signature as SlhSignature, SigningKey as SlhSigningKey,
    VerifyingKey as SlhVerifyingKey,
};
use lgwks_deps::zeroize::Zeroizing;
use std::fmt;

/// Domain separator of root messages; no other signature in the crate signs it.
const ROOT_DOMAIN: &[u8] = b"lgwks_auth/root/v1\0";
/// SLH-DSA-SHAKE-256s public key width (FIPS 205 Table 2).
const SLH_PUBLIC_BYTES: usize = 64;
/// SLH-DSA-SHAKE-256s private key width.
const SLH_SECRET_BYTES: usize = 128;
/// SLH-DSA-SHAKE-256s signature width (FIPS 205 Table 2).
const SLH_SIGNATURE_BYTES: usize = 29_792;
/// SLH-DSA-SHAKE-256s hedging randomness width, `n`.
const SLH_RANDOM_BYTES: usize = 32;
/// The composite private key width.
const COMPOSITE_SECRET_BYTES: usize = 96;
/// Root verifying key width.
const ROOT_PUBLIC_BYTES: usize = VERIFYING_KEY_BYTES + SLH_PUBLIC_BYTES;
/// Root signing key width.
const ROOT_SECRET_BYTES: usize = COMPOSITE_SECRET_BYTES + SLH_SECRET_BYTES;

/// A root signing key: a composite key and an SLH-DSA-SHAKE-256s key.
///
/// ```no_run
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::os()?;
/// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// let signature = root.sign(b"release 1.0", b"releases", &mut entropy)?;
/// root.verifying_key().verify(b"release 1.0", b"releases", &signature)?;
/// # Ok(()) }
/// ```
pub struct RootSigningKey {
    /// The composite half.
    composite: SigningKey,
    /// The hash-based half; it wipes itself on drop.
    slh: SlhSigningKey<Shake256s>,
}

impl RootSigningKey {
    /// A fresh root key from the stream.
    ///
    /// # Errors
    ///
    /// [`AuthError::Engine`] when the composite key generation refuses.
    ///
    /// ```no_run
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([50; 32]);
    /// assert!(lgwks_auth::RootSigningKey::generate(&mut entropy).is_ok());
    /// ```
    pub fn generate(entropy: &mut Entropy) -> Result<Self, AuthError> {
        let mut draws = entropy.begin()?;
        let composite = SigningKey::generate_from(&mut draws)?;
        let slh = SlhSigningKey::<Shake256s>::new(&mut draws);
        Ok(Self { composite, slh })
    }

    /// Parses a root key: the composite key, then the SLH-DSA key.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// assert!(lgwks_auth::RootSigningKey::from_bytes(&[0_u8; 10]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need("root signing key", ROOT_SECRET_BYTES, bytes.len())?;
        let (composite, slh) = split("root signing key", bytes, COMPOSITE_SECRET_BYTES)?;
        let slh = SlhSigningKey::<Shake256s>::try_from(slh).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "slh-dsa key");
            fail(AuthError::Encoding("slh-dsa signing key"))
        })?;
        Ok(Self {
            composite: SigningKey::from_bytes(composite)?,
            slh,
        })
    }

    /// The root key's bytes, wiped when dropped.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([51; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// assert_eq!(root.to_bytes().len(), 224);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(ROOT_SECRET_BYTES));
        out.extend_from_slice(&self.composite.to_bytes());
        out.extend_from_slice(Zeroizing::new(self.slh.to_bytes()).as_slice());
        out
    }

    /// The matching root public key.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([52; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// assert_eq!(root.verifying_key().to_bytes().len(), 2_753);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn verifying_key(&self) -> RootVerifyingKey {
        RootVerifyingKey {
            composite: self.composite.verifying_key(),
            slh: self.slh.as_ref().clone(),
        }
    }

    /// Signs `message` under `context` with all three algorithms, each
    /// hedged with fresh entropy.
    ///
    /// # Errors
    ///
    /// [`AuthError::ContextTooLong`] past 255 bytes; [`AuthError::Engine`]
    /// when a component signer refuses.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([53; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let signature = root.sign(b"key 9", b"", &mut entropy)?;
    /// assert!(signature.to_bytes().len() > 29_792);
    /// # Ok(()) }
    /// ```
    pub fn sign(
        &self,
        message: &[u8],
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<RootSignature, AuthError> {
        self.sign_prehash(&Prehash::of(message), context, entropy)
    }

    /// Signs a message fed in pieces to `message`; byte for byte what
    /// [`Self::sign`] makes over the whole message from the same entropy
    /// (#1184).
    ///
    /// # Errors
    ///
    /// As [`Self::sign`].
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([57; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let mut release = lgwks_auth::Prehash::new();
    /// release.update(b"part 1").update(b"part 2");
    /// assert!(root.sign_prehash(&release, b"", &mut entropy).is_ok());
    /// # Ok(()) }
    /// ```
    pub fn sign_prehash(
        &self,
        message: &Prehash,
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<RootSignature, AuthError> {
        unreserved(context)?;
        self.sign_prehash_any(message, context, entropy)
    }

    /// Signs under any context, the crate's reserved ones included.
    pub(crate) fn sign_any(
        &self,
        message: &[u8],
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<RootSignature, AuthError> {
        self.sign_prehash_any(&Prehash::of(message), context, entropy)
    }

    /// Signs a prehashed message under any context.
    fn sign_prehash_any(
        &self,
        message: &Prehash,
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<RootSignature, AuthError> {
        let public = self.verifying_key();
        let inner = inner(&public, message);
        let mut draws = entropy.begin()?;
        let composite = self.composite.sign_with(&inner, context, &mut draws)?;
        let outer = outer(&inner, &composite);
        let random = Zeroizing::new(draws.array::<SLH_RANDOM_BYTES>());
        let slh = self
            .slh
            .try_sign_with_context(&outer, context, Some(random.as_slice()))
            .map_err(|cause| {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "slh-dsa sign");
                fail(AuthError::Engine("slh-dsa-shake-256s sign"))
            })?;
        Ok(RootSignature { composite, slh })
    }
}

impl fmt::Debug for RootSigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RootSigningKey")
            .field("suite", &"MLDSA87-ECDSA-P384-SHA512+SLH-DSA-SHAKE-256s")
            .finish_non_exhaustive()
    }
}

/// A root public key: the composite key, then the SLH-DSA key.
///
/// ```
/// assert!(lgwks_auth::RootVerifyingKey::from_bytes(&[0_u8; 2_753]).is_err());
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct RootVerifyingKey {
    /// The composite half.
    composite: VerifyingKey,
    /// The hash-based half.
    slh: SlhVerifyingKey<Shake256s>,
}

impl RootVerifyingKey {
    /// Parses a root public key.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// assert!(lgwks_auth::RootVerifyingKey::from_bytes(&[]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need("root verifying key", ROOT_PUBLIC_BYTES, bytes.len())?;
        let (composite, slh) = split("root verifying key", bytes, VERIFYING_KEY_BYTES)?;
        let slh = SlhVerifyingKey::<Shake256s>::try_from(slh).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "slh-dsa public key");
            fail(AuthError::Encoding("slh-dsa verifying key"))
        })?;
        Ok(Self {
            composite: VerifyingKey::from_bytes(composite)?,
            slh,
        })
    }

    /// The root public key's bytes.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([54; 32]);
    /// let public = lgwks_auth::RootSigningKey::generate(&mut entropy)?.verifying_key();
    /// assert_eq!(lgwks_auth::RootVerifyingKey::from_bytes(&public.to_bytes())?, public);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        [
            self.composite.to_bytes().as_slice(),
            self.slh.to_bytes().as_slice(),
        ]
        .concat()
    }

    /// Verifies a root signature. All three algorithms are checked every
    /// time, and any one failing refuses.
    ///
    /// # Errors
    ///
    /// [`AuthError::ContextTooLong`] past 255 bytes; otherwise
    /// [`AuthError::Verification`], whichever part refused.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([55; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let signature = root.sign(b"a", b"", &mut entropy)?;
    /// assert!(root.verifying_key().verify(b"b", b"", &signature).is_err());
    /// # Ok(()) }
    /// ```
    pub fn verify(
        &self,
        message: &[u8],
        context: &[u8],
        signature: &RootSignature,
    ) -> Result<(), AuthError> {
        self.verify_prehash(&Prehash::of(message), context, signature)
    }

    /// Verifies a root signature over a message fed in pieces to `message`,
    /// the same check as [`Self::verify`] (#1184).
    ///
    /// # Errors
    ///
    /// As [`Self::verify`].
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([58; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let signature = root.sign(b"ab", b"", &mut entropy)?;
    /// let mut release = lgwks_auth::Prehash::new();
    /// release.update(b"a").update(b"b");
    /// root.verifying_key().verify_prehash(&release, b"", &signature)?;
    /// # Ok(()) }
    /// ```
    pub fn verify_prehash(
        &self,
        message: &Prehash,
        context: &[u8],
        signature: &RootSignature,
    ) -> Result<(), AuthError> {
        unreserved(context).and_then(|()| self.verify_prehash_any(message, context, signature))
    }

    /// Verifies under any context, the crate's reserved ones included.
    pub(crate) fn verify_any(
        &self,
        message: &[u8],
        context: &[u8],
        signature: &RootSignature,
    ) -> Result<(), AuthError> {
        self.verify_prehash_any(&Prehash::of(message), context, signature)
    }

    /// Verifies a prehashed message under any context.
    fn verify_prehash_any(
        &self,
        message: &Prehash,
        context: &[u8],
        signature: &RootSignature,
    ) -> Result<(), AuthError> {
        let inner = inner(self, message);
        let checked = self
            .composite
            .verify_any(&inner, context, &signature.composite);
        let composite = held(checked)?;
        let outer = outer(&inner, &signature.composite);
        let slh = match self
            .slh
            .try_verify_with_context(&outer, context, &signature.slh)
        {
            Ok(()) => true,
            Err(cause) => {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "slh-dsa verify");
                false
            }
        };
        if composite & slh {
            Ok(())
        } else if composite {
            Err(fail(AuthError::Verification))
        } else {
            // `composite.verify_any` already refused through `fail`, so
            // logging again would double-count one refusal.
            Err(AuthError::Verification)
        }
    }
}

impl fmt::Debug for RootVerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RootVerifyingKey")
            .field("suite", &"MLDSA87-ECDSA-P384-SHA512+SLH-DSA-SHAKE-256s")
            .finish_non_exhaustive()
    }
}

/// A root signature: the composite signature, then the SLH-DSA one.
///
/// ```
/// assert!(lgwks_auth::RootSignature::from_bytes(&[0_u8; 100]).is_err());
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct RootSignature {
    /// The composite part.
    composite: Signature,
    /// The hash-based part.
    slh: SlhSignature<Shake256s>,
}

impl RootSignature {
    /// Parses a root signature.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed one.
    ///
    /// ```
    /// assert!(lgwks_auth::RootSignature::from_bytes(&[1_u8; 29_792]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        let shortest = ML_DSA_SIGNATURE_BYTES.saturating_add(SLH_SIGNATURE_BYTES);
        let longest = MAX_SIGNATURE_BYTES.saturating_add(SLH_SIGNATURE_BYTES);
        ensure(
            bytes.len() > shortest && bytes.len() <= longest,
            AuthError::Length {
                field: "root signature",
                expected: longest,
                actual: bytes.len(),
            },
        )?;
        let head = bytes.len().saturating_sub(SLH_SIGNATURE_BYTES);
        let (composite, slh) = split("root signature", bytes, head)?;
        let slh = SlhSignature::<Shake256s>::try_from(slh).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "slh-dsa signature");
            fail(AuthError::Encoding("slh-dsa signature"))
        })?;
        Ok(Self {
            composite: Signature::from_bytes(composite)?,
            slh,
        })
    }

    /// The root signature's bytes.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([56; 32]);
    /// let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// let signature = root.sign(b"x", b"", &mut entropy)?;
    /// assert_eq!(lgwks_auth::RootSignature::from_bytes(&signature.to_bytes())?, signature);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        [
            self.composite.to_bytes().as_slice(),
            self.slh.to_bytes().as_slice(),
        ]
        .concat()
    }
}

impl fmt::Debug for RootSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RootSignature").finish_non_exhaustive()
    }
}

/// A component's verdict as a flag: `Verification` is `false`, so every part
/// is still checked; any other refusal (a context too long) propagates.
fn held(verdict: Result<(), AuthError>) -> Result<bool, AuthError> {
    match verdict {
        Ok(()) => Ok(true),
        Err(AuthError::Verification) => Ok(false),
        Err(other) => Err(other),
    }
}

/// What the composite part signs: the root domain, the root key's
/// fingerprint, and the message digest.
fn inner(public: &RootVerifyingKey, message: &Prehash) -> Vec<u8> {
    let fingerprint = Sha512::digest(public.to_bytes());
    let digest = message.digest();
    [ROOT_DOMAIN, fingerprint.as_slice(), digest.as_slice()].concat()
}

/// What the SLH-DSA part signs: the inner message and the composite part's
/// digest, so the parts cannot be split and recombined.
fn outer(inner: &[u8], composite: &Signature) -> Vec<u8> {
    let digest = Sha512::digest(composite.to_bytes());
    [inner, digest.as_slice()].concat()
}
