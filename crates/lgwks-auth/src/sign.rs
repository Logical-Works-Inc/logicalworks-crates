//! Composite ML-DSA-87 + ECDSA-P384-SHA512 signatures.
//!
//! Byte-exact to draft-ietf-lamps-pq-composite-sigs-19. Both components sign
//! the message representative `M' = Prefix || Label || len(ctx) || ctx ||
//! SHA-512(M)`; ML-DSA-87 signs it with the label as its FIPS 204 context. A
//! signature verifies only when both components do, so a forgery needs a
//! break of lattices and of P-384.

use crate::ecc;
use crate::entropy::{Draws, Entropy};
use crate::error::{AuthError, ensure, fail, need, split};

use lgwks_deps::ml_dsa::{
    B32, EncodedVerifyingKey, MlDsa87, Signature as MlDsaSignature, SigningKey as MlDsaSigningKey,
    VerifyingKey as MlDsaVerifyingKey,
};
use lgwks_deps::p384::{PublicKey, SecretKey};
use lgwks_deps::sha2::{Digest, Sha512};
use lgwks_deps::zeroize::Zeroizing;
use std::fmt;

/// The draft's fixed prefix (section 2.2).
const PREFIX: &[u8] = b"CompositeAlgorithmSignatures2025";
/// The draft's label for this algorithm (section 6).
const LABEL: &[u8] = b"COMPSIG-MLDSA87-ECDSA-P384-SHA512";
/// ML-DSA-87 seed width (FIPS 204, the 32-byte xi).
const SEED_BYTES: usize = 32;
/// ML-DSA-87 encoded verifying key width (FIPS 204 Table 2).
const ML_DSA_PUBLIC_BYTES: usize = 2_592;
/// ML-DSA-87 signature width (FIPS 204 Table 2).
pub(crate) const ML_DSA_SIGNATURE_BYTES: usize = 4_627;
/// The shortest DER `Ecdsa-Sig-Value`: two one-byte integers.
const MIN_ECDSA_BYTES: usize = 8;
/// Composite private key: ML-DSA seed then the P-384 `ECPrivateKey`.
const SIGNING_KEY_BYTES: usize = SEED_BYTES + ecc::PRIVATE_KEY_BYTES;
/// Composite public key: ML-DSA key then the uncompressed P-384 point.
pub(crate) const VERIFYING_KEY_BYTES: usize = ML_DSA_PUBLIC_BYTES + ecc::POINT_BYTES;
/// The longest composite signature.
pub(crate) const MAX_SIGNATURE_BYTES: usize = ML_DSA_SIGNATURE_BYTES + ecc::MAX_SIGNATURE_BYTES;
/// The longest FIPS 204 context.
const MAX_CONTEXT: usize = 255;
/// The context prefix the crate's own envelopes sign under (ADR 0102). The
/// public `sign` and `verify` refuse it, so no caller that picks both the
/// context and the message can mint a credential, list or proof signature.
const RESERVED_PREFIX: &[u8] = b"lgwks-auth ";

/// Refuses a context the crate reserves for its envelopes.
pub(crate) fn unreserved(context: &[u8]) -> Result<(), AuthError> {
    ensure(
        !context.starts_with(RESERVED_PREFIX),
        AuthError::ReservedContext,
    )
}

/// A composite ML-DSA-87 + ECDSA-P384 private key.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([3; 32]);
/// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let signature = key.sign(b"invoice 42", b"billing", &mut entropy)?;
/// key.verifying_key().verify(b"invoice 42", b"billing", &signature)?;
/// # Ok(()) }
/// ```
pub struct SigningKey {
    /// The ML-DSA key; it keeps its seed and its expanded form, and wipes both.
    ml_dsa: MlDsaSigningKey<MlDsa87>,
    /// The P-384 secret; it wipes itself on drop.
    ecdsa: SecretKey,
}

impl SigningKey {
    /// A fresh key from the stream.
    ///
    /// # Errors
    ///
    /// [`AuthError::Engine`] when four P-384 scalar draws all miss, which is
    /// below 2^-760.
    ///
    /// ```
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([4; 32]);
    /// assert!(lgwks_auth::SigningKey::generate(&mut entropy).is_ok());
    /// ```
    pub fn generate(entropy: &mut Entropy) -> Result<Self, AuthError> {
        Self::generate_from(&mut entropy.begin()?)
    }

    /// A fresh key from the draws of an operation already begun.
    pub(crate) fn generate_from(draws: &mut Draws<'_>) -> Result<Self, AuthError> {
        let seed = Zeroizing::new(draws.array::<SEED_BYTES>());
        let ecdsa = ecc::random_secret(draws)?;
        Ok(Self::assemble(&seed, ecdsa))
    }

    /// Parses the draft's private key: the 32-byte ML-DSA seed, then the
    /// 64-byte `ECPrivateKey`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let again = lgwks_auth::SigningKey::from_bytes(&key.to_bytes())?;
    /// assert_eq!(again.verifying_key(), key.verifying_key());
    /// # Ok(()) }
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need("composite signing key", SIGNING_KEY_BYTES, bytes.len())?;
        let (seed, ecdsa) = split("composite signing key", bytes, SEED_BYTES)?;
        // A checked conversion, so a seed of the wrong width is a typed refusal, never a panic.
        let array = Zeroizing::new(<[u8; SEED_BYTES]>::try_from(seed).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "signing key seed width");
            fail(AuthError::Length {
                field: "composite signing key seed",
                expected: SEED_BYTES,
                actual: seed.len(),
            })
        })?);
        Ok(Self::assemble(&array, ecc::decode_secret(ecdsa)?))
    }

    /// Builds both halves from their secrets.
    fn assemble(seed: &[u8; SEED_BYTES], ecdsa: SecretKey) -> Self {
        let xi = Zeroizing::new(B32::from(*seed));
        Self {
            ml_dsa: MlDsaSigningKey::from_seed(&xi),
            ecdsa,
        }
    }

    /// The draft's private-key bytes, wiped when dropped.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([6; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// assert_eq!(key.to_bytes().len(), 96);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(SIGNING_KEY_BYTES));
        out.extend_from_slice(self.ml_dsa.as_seed().as_slice());
        out.extend_from_slice(ecc::encode_secret(&self.ecdsa).as_slice());
        out
    }

    /// The matching public key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([7; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// assert_eq!(key.verifying_key().to_bytes().len(), 2_689);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        VerifyingKey {
            ml_dsa: self.ml_dsa.expanded_key().verifying_key(),
            ecdsa: self.ecdsa.public_key(),
        }
    }

    /// Signs `message` under the application context `context`. Both
    /// components are hedged: ML-DSA draws its 32-byte `rnd` and ECDSA mixes
    /// fresh entropy into its RFC 6979 nonce.
    ///
    /// # Errors
    ///
    /// [`AuthError::ContextTooLong`] past 255 bytes;
    /// [`AuthError::ReservedContext`] for a context starting `lgwks-auth `;
    /// [`AuthError::Engine`] when a component signer refuses.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([8; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let signature = key.sign(b"payload", b"", &mut entropy)?;
    /// assert!(signature.to_bytes().len() > 4_627);
    /// assert!(key.sign(b"x", b"lgwks-auth sign-in v1", &mut entropy).is_err());
    /// # Ok(()) }
    /// ```
    pub fn sign(
        &self,
        message: &[u8],
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<Signature, AuthError> {
        self.sign_prehash(&Prehash::of(message), context, entropy)
    }

    /// Signs a message fed in pieces to `message`; the signature is byte for
    /// byte what [`Self::sign`] makes over the whole message from the same
    /// entropy (#1184).
    ///
    /// # Errors
    ///
    /// As [`Self::sign`].
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([14; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let mut message = lgwks_auth::Prehash::new();
    /// message.update(b"chunk 1").update(b"chunk 2");
    /// assert!(key.sign_prehash(&message, b"", &mut entropy).is_ok());
    /// # Ok(()) }
    /// ```
    pub fn sign_prehash(
        &self,
        message: &Prehash,
        context: &[u8],
        entropy: &mut Entropy,
    ) -> Result<Signature, AuthError> {
        unreserved(context)?;
        self.sign_prehash_with(message, context, &mut entropy.begin()?)
    }

    /// Signs with the draws of an operation already begun.
    pub(crate) fn sign_with(
        &self,
        message: &[u8],
        context: &[u8],
        draws: &mut Draws<'_>,
    ) -> Result<Signature, AuthError> {
        self.sign_prehash_with(&Prehash::of(message), context, draws)
    }

    /// Signs a prehashed message with the draws of an operation already begun.
    fn sign_prehash_with(
        &self,
        message: &Prehash,
        context: &[u8],
        draws: &mut Draws<'_>,
    ) -> Result<Signature, AuthError> {
        let representative = representative(message, context)?;
        let ml_dsa = self
            .ml_dsa
            .expanded_key()
            .sign_randomized(&representative, LABEL, draws)
            .map_err(|cause| {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ml-dsa sign");
                fail(AuthError::Engine("ml-dsa-87 sign"))
            })?;
        let ecdsa = ecc::sign(&self.ecdsa, &representative, draws)?;
        Ok(Signature {
            ml_dsa: ml_dsa.encode().as_slice().to_vec(),
            ecdsa,
        })
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKey")
            .field("suite", &"MLDSA87-ECDSA-P384-SHA512")
            .finish_non_exhaustive()
    }
}

/// A composite ML-DSA-87 + ECDSA-P384 public key.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([9; 32]);
/// let public = lgwks_auth::SigningKey::generate(&mut entropy)?.verifying_key();
/// let again = lgwks_auth::VerifyingKey::from_bytes(&public.to_bytes())?;
/// assert_eq!(again, public);
/// # Ok(()) }
/// ```
#[derive(Clone, PartialEq)]
pub struct VerifyingKey {
    /// The ML-DSA-87 half.
    ml_dsa: MlDsaVerifyingKey<MlDsa87>,
    /// The P-384 half.
    ecdsa: PublicKey,
}

impl Eq for VerifyingKey {}

impl VerifyingKey {
    /// Parses the draft's public key: the ML-DSA-87 key, then the
    /// uncompressed P-384 point.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// assert!(lgwks_auth::VerifyingKey::from_bytes(&[0_u8; 10]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need("composite verifying key", VERIFYING_KEY_BYTES, bytes.len())?;
        let (ml_dsa, ecdsa) = split("composite verifying key", bytes, ML_DSA_PUBLIC_BYTES)?;
        let encoded = EncodedVerifyingKey::<MlDsa87>::try_from(ml_dsa).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ml-dsa key width");
            fail(AuthError::Encoding("ml-dsa-87 verifying key"))
        })?;
        Ok(Self {
            ml_dsa: MlDsaVerifyingKey::decode(&encoded),
            ecdsa: ecc::decode_point("ecdsa-p384 verifying key", ecdsa)?,
        })
    }

    /// The draft's public-key bytes.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([10; 32]);
    /// let public = lgwks_auth::SigningKey::generate(&mut entropy)?.verifying_key();
    /// assert_eq!(public.to_bytes().get(2_592), Some(&0x04));
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(VERIFYING_KEY_BYTES);
        out.extend_from_slice(self.ml_dsa.encode().as_slice());
        out.extend_from_slice(&self.ecdsa.to_sec1_bytes());
        out
    }

    /// Verifies `signature` over `message` and `context`. Both components
    /// are checked every time, and either failing refuses.
    ///
    /// # Errors
    ///
    /// [`AuthError::ContextTooLong`] past 255 bytes;
    /// [`AuthError::ReservedContext`] for a context starting `lgwks-auth `;
    /// otherwise [`AuthError::Verification`], whichever component refused.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([11; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let signature = key.sign(b"a", b"", &mut entropy)?;
    /// assert!(key.verifying_key().verify(b"b", b"", &signature).is_err());
    /// # Ok(()) }
    /// ```
    pub fn verify(
        &self,
        message: &[u8],
        context: &[u8],
        signature: &Signature,
    ) -> Result<(), AuthError> {
        self.verify_prehash(&Prehash::of(message), context, signature)
    }

    /// Verifies `signature` over a message fed in pieces to `message`, the
    /// same check as [`Self::verify`] (#1184).
    ///
    /// # Errors
    ///
    /// As [`Self::verify`].
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([15; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let signature = key.sign(b"ab", b"", &mut entropy)?;
    /// let mut message = lgwks_auth::Prehash::new();
    /// message.update(b"a").update(b"b");
    /// key.verifying_key().verify_prehash(&message, b"", &signature)?;
    /// # Ok(()) }
    /// ```
    pub fn verify_prehash(
        &self,
        message: &Prehash,
        context: &[u8],
        signature: &Signature,
    ) -> Result<(), AuthError> {
        unreserved(context)?;
        self.verify_prehash_any(message, context, signature)
    }

    /// Verifies under any context, the crate's reserved ones included.
    pub(crate) fn verify_any(
        &self,
        message: &[u8],
        context: &[u8],
        signature: &Signature,
    ) -> Result<(), AuthError> {
        self.verify_prehash_any(&Prehash::of(message), context, signature)
    }

    /// Verifies a prehashed message under any context.
    fn verify_prehash_any(
        &self,
        message: &Prehash,
        context: &[u8],
        signature: &Signature,
    ) -> Result<(), AuthError> {
        let representative = representative(message, context)?;
        let ml_dsa = match MlDsaSignature::<MlDsa87>::try_from(signature.ml_dsa.as_slice()) {
            Ok(parsed) => self
                .ml_dsa
                .verify_with_context(&representative, LABEL, &parsed),
            Err(cause) => {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ml-dsa signature decode");
                false
            }
        };
        let ecdsa = ecc::verify(&self.ecdsa, &representative, &signature.ecdsa);
        if ml_dsa & ecdsa {
            Ok(())
        } else {
            Err(fail(AuthError::Verification))
        }
    }
}

impl fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyingKey")
            .field("suite", &"MLDSA87-ECDSA-P384-SHA512")
            .finish_non_exhaustive()
    }
}

/// A composite signature: the ML-DSA-87 signature, then the DER ECDSA one.
///
/// ```
/// assert!(lgwks_auth::Signature::from_bytes(&[0_u8; 8]).is_err());
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Signature {
    /// The 4,627-byte ML-DSA-87 signature.
    ml_dsa: Vec<u8>,
    /// The DER `Ecdsa-Sig-Value`, 8 to 104 bytes.
    ecdsa: Vec<u8>,
}

impl Signature {
    /// Parses the draft's signature value.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] when shorter than the ML-DSA part plus the
    /// shortest DER signature, or longer than the longest.
    ///
    /// ```
    /// let short = lgwks_auth::Signature::from_bytes(&[1_u8; 4_627]);
    /// assert!(short.is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        let shortest = ML_DSA_SIGNATURE_BYTES.saturating_add(MIN_ECDSA_BYTES);
        let expected = if bytes.len() < shortest {
            shortest
        } else {
            MAX_SIGNATURE_BYTES
        };
        ensure(
            bytes.len() >= shortest && bytes.len() <= MAX_SIGNATURE_BYTES,
            AuthError::Length {
                field: "composite signature",
                expected,
                actual: bytes.len(),
            },
        )?;
        let (ml_dsa, ecdsa) = split("composite signature", bytes, ML_DSA_SIGNATURE_BYTES)?;
        Ok(Self {
            ml_dsa: ml_dsa.to_vec(),
            ecdsa: ecdsa.to_vec(),
        })
    }

    /// The draft's signature bytes.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([12; 32]);
    /// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let signature = key.sign(b"x", b"", &mut entropy)?;
    /// assert_eq!(lgwks_auth::Signature::from_bytes(&signature.to_bytes())?, signature);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        [self.ml_dsa.as_slice(), self.ecdsa.as_slice()].concat()
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signature")
            .field("bytes", &self.ml_dsa.len().saturating_add(self.ecdsa.len()))
            .finish()
    }
}

/// A message fed in pieces: the SHA-512 every signer here signs in place of
/// the message itself (draft section 2.2), so a stream of any length signs
/// and verifies in the memory of one read window (#1184).
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([13; 32]);
/// let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// let mut message = lgwks_auth::Prehash::new();
/// message.update(b"invoice ").update(b"42");
/// let signature = key.sign_prehash(&message, b"billing", &mut entropy)?;
/// key.verifying_key().verify(b"invoice 42", b"billing", &signature)?;
/// # Ok(()) }
/// ```
#[derive(Clone, Default)]
pub struct Prehash(Sha512);

impl Prehash {
    /// An empty message.
    ///
    /// ```
    /// let empty = lgwks_auth::Prehash::new();
    /// assert!(format!("{empty:?}").starts_with("Prehash"));
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self(Sha512::new())
    }

    /// Appends `bytes` to the message; returns `&mut Self` so calls chain.
    /// The digest does not depend on how the message was split.
    ///
    /// ```
    /// let mut message = lgwks_auth::Prehash::new();
    /// message.update(b"a").update(b"b");
    /// ```
    pub fn update(&mut self, bytes: &[u8]) -> &mut Self {
        Digest::update(&mut self.0, bytes);
        self
    }

    /// `SHA-512(M)` of the bytes fed so far; the hasher keeps its state.
    pub(crate) fn digest(&self) -> [u8; 64] {
        self.0.clone().finalize().into()
    }

    /// `SHA-512(message)` for a message held whole.
    pub(crate) fn of(message: &[u8]) -> Self {
        let mut prehash = Self::new();
        prehash.update(message);
        prehash
    }
}

/// A stream sink, as `lgwks_std::hash::Hasher` is (ADR 0104): `io::copy`
/// feeds a file in fixed memory, and a tee feeds both hashers from one read.
/// Every write takes all its bytes and never fails.
impl std::io::Write for Prehash {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl fmt::Debug for Prehash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prehash").finish_non_exhaustive()
    }
}

/// `M' = Prefix || Label || len(ctx) || ctx || SHA-512(M)` (draft section 2.2).
fn representative(message: &Prehash, context: &[u8]) -> Result<Vec<u8>, AuthError> {
    ensure(
        context.len() <= MAX_CONTEXT,
        AuthError::ContextTooLong(context.len()),
    )?;
    let context_len = u8::try_from(context.len()).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "context width");
        fail(AuthError::ContextTooLong(context.len()))
    })?;
    let digest = message.digest();
    let mut out = Vec::with_capacity(
        PREFIX
            .len()
            .saturating_add(LABEL.len())
            .saturating_add(1)
            .saturating_add(context.len())
            .saturating_add(digest.len()),
    );
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(LABEL);
    out.push(context_len);
    out.extend_from_slice(context);
    out.extend_from_slice(&digest);
    Ok(out)
}
