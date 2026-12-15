//! Composite ML-KEM-1024 + ECDH-P384 key establishment.
//!
//! Byte-exact to draft-ietf-lamps-pq-composite-kem-23,
//! id-MLKEM1024-ECDH-P384-SHA3-256: the shared secret is
//! `SHA3-256(mlkemSS || tradSS || tradCT || tradPK || "MLKEM1024-P384")`
//! (section 4.1). The secret stays safe while either ML-KEM-1024 or P-384
//! holds.

use crate::ecc;
use crate::entropy::Entropy;
use crate::error::{AuthError, fail, need, split};
use lgwks_deps::ml_kem::{
    Ciphertext as MlKemCiphertext, Decapsulate, DecapsulationKey as MlKemDecapsulationKey,
    Encapsulate, EncapsulationKey as MlKemEncapsulationKey, Key, KeyExport, MlKem1024, Seed,
};
use lgwks_deps::p384::{PublicKey, SecretKey};
use lgwks_deps::sha3::{Digest, Sha3_256};
use lgwks_deps::subtle::ConstantTimeEq;
use lgwks_deps::zeroize::Zeroizing;
use std::fmt;

#[cfg(test)]
mod sim_shared_secret;

/// The draft's combiner label for this algorithm (section 6).
const LABEL: &[u8] = b"MLKEM1024-P384";
/// ML-KEM seed width: `d || z` (FIPS 203 Algorithm 16).
const SEED_BYTES: usize = 64;
/// ML-KEM-1024 encapsulation key width (FIPS 203 Table 3).
const ML_KEM_PUBLIC_BYTES: usize = 1_568;
/// ML-KEM-1024 ciphertext width (FIPS 203 Table 3).
const ML_KEM_CIPHERTEXT_BYTES: usize = 1_568;
/// Composite decapsulation key: ML-KEM seed then the P-384 `ECPrivateKey`.
const DECAPSULATION_KEY_BYTES: usize = SEED_BYTES + ecc::PRIVATE_KEY_BYTES;
/// Composite encapsulation key: ML-KEM key then the uncompressed point.
pub(crate) const ENCAPSULATION_KEY_BYTES: usize = ML_KEM_PUBLIC_BYTES + ecc::POINT_BYTES;
/// Composite ciphertext: ML-KEM ciphertext then the ephemeral point.
pub(crate) const CIPHERTEXT_BYTES: usize = ML_KEM_CIPHERTEXT_BYTES + ecc::POINT_BYTES;
/// Shared secret width.
const SECRET_BYTES: usize = 32;

/// A composite ML-KEM-1024 + ECDH-P384 decapsulation key.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([20; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let (ciphertext, sent) = key.encapsulation_key().encapsulate(&mut entropy)?;
/// assert_eq!(key.decapsulate(&ciphertext)?, sent);
/// # Ok(()) }
/// ```
pub struct DecapsulationKey {
    /// The ML-KEM-1024 key; it wipes itself on drop.
    ml_kem: MlKemDecapsulationKey<MlKem1024>,
    /// The P-384 secret; it wipes itself on drop.
    ecdh: SecretKey,
    /// The matching public key, kept because the combiner needs `tradPK`.
    public: EncapsulationKey,
}

impl DecapsulationKey {
    /// A fresh key from the stream.
    ///
    /// # Errors
    ///
    /// [`AuthError::Engine`] when four P-384 scalar draws all miss.
    ///
    /// ```
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([21; 32]);
    /// assert!(lgwks_auth::DecapsulationKey::generate(&mut entropy).is_ok());
    /// ```
    pub fn generate(entropy: &mut Entropy) -> Result<Self, AuthError> {
        let mut draws = entropy.begin()?;
        let seed = Zeroizing::new(draws.array::<SEED_BYTES>());
        let ecdh = ecc::random_secret(&mut draws)?;
        Self::assemble(&seed, ecdh)
    }

    /// Parses the draft's private key: the 64-byte ML-KEM seed, then the
    /// 64-byte `ECPrivateKey`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// assert!(lgwks_auth::DecapsulationKey::from_bytes(&[0_u8; 127]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need(
            "composite decapsulation key",
            DECAPSULATION_KEY_BYTES,
            bytes.len(),
        )?;
        let (seed, ecdh) = split("composite decapsulation key", bytes, SEED_BYTES)?;
        let Some(array) = seed.first_chunk::<SEED_BYTES>() else {
            lgwks_std::trace::debug!(target: "lgwks_auth", width = seed.len(), "ml-kem seed width");
            return Err(fail(AuthError::Length {
                field: "composite decapsulation key",
                expected: SEED_BYTES,
                actual: seed.len(),
            }));
        };
        let array = Zeroizing::new(*array);
        Self::assemble(&array, ecc::decode_secret(ecdh)?)
    }

    /// Builds both halves and the public key from their secrets.
    fn assemble(seed: &[u8; SEED_BYTES], ecdh: SecretKey) -> Result<Self, AuthError> {
        let ml_kem = MlKemDecapsulationKey::<MlKem1024>::from_seed(Seed::from(*seed));
        let point = ecdh.public_key();
        let public = EncapsulationKey {
            ml_kem: ml_kem.encapsulation_key().clone(),
            point_bytes: ecc::encode_point(&point)?,
            point,
        };
        Ok(Self {
            ml_kem,
            ecdh,
            public,
        })
    }

    /// The draft's private-key bytes, wiped when dropped.
    ///
    /// # Errors
    ///
    /// [`AuthError::Engine`] if the ML-KEM key lost its seed, which a key
    /// built by this crate never does.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([22; 32]);
    /// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
    /// assert_eq!(key.to_bytes()?.len(), 128);
    /// # Ok(()) }
    /// ```
    pub fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>, AuthError> {
        let seed = Zeroizing::new(
            self.ml_kem
                .to_seed()
                .ok_or_else(|| fail(AuthError::Engine("ml-kem-1024 seed export")))?,
        );
        let mut out = Zeroizing::new(Vec::with_capacity(DECAPSULATION_KEY_BYTES));
        out.extend_from_slice(seed.as_slice());
        out.extend_from_slice(ecc::encode_secret(&self.ecdh).as_slice());
        Ok(out)
    }

    /// The matching public key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([23; 32]);
    /// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
    /// assert_eq!(key.encapsulation_key().to_bytes().len(), 1_665);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn encapsulation_key(&self) -> EncapsulationKey {
        self.public.clone()
    }

    /// Recovers the shared secret from `ciphertext`. ML-KEM decapsulation
    /// never refuses (FIPS 203 implicit rejection): a forged ciphertext gives
    /// an unrelated secret, which the AEAD over it then refuses.
    ///
    /// # Errors
    ///
    /// None today; the `Result` keeps a component refusal typed if an engine
    /// adds one.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([24; 32]);
    /// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
    /// let (ciphertext, _) = key.encapsulation_key().encapsulate(&mut entropy)?;
    /// assert_eq!(key.decapsulate(&ciphertext)?.as_bytes().len(), 32);
    /// # Ok(()) }
    /// ```
    pub fn decapsulate(&self, ciphertext: &Ciphertext) -> Result<SharedSecret, AuthError> {
        let ml_kem = Zeroizing::new(self.ml_kem.decapsulate(&ciphertext.ml_kem));
        let trad = ecc::agree(&self.ecdh, &ciphertext.point);
        Ok(combine(
            ml_kem.as_slice(),
            trad.as_slice(),
            &ciphertext.point_bytes,
            &self.public.point_bytes,
        ))
    }
}

impl fmt::Debug for DecapsulationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecapsulationKey")
            .field("suite", &"MLKEM1024-ECDH-P384-SHA3-256")
            .finish_non_exhaustive()
    }
}

/// A composite ML-KEM-1024 + ECDH-P384 encapsulation key.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([25; 32]);
/// let public = lgwks_auth::DecapsulationKey::generate(&mut entropy)?.encapsulation_key();
/// assert_eq!(lgwks_auth::EncapsulationKey::from_bytes(&public.to_bytes())?, public);
/// # Ok(()) }
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct EncapsulationKey {
    /// The ML-KEM-1024 half.
    ml_kem: MlKemEncapsulationKey<MlKem1024>,
    /// The P-384 half, parsed.
    point: PublicKey,
    /// The P-384 half as the combiner reads it: `tradPK`.
    point_bytes: [u8; ecc::POINT_BYTES],
}

impl EncapsulationKey {
    /// Parses the draft's public key: the ML-KEM-1024 key, then the
    /// uncompressed P-384 point. Both halves are validated (FIPS 203
    /// section 7.2 modulus check; the point must lie on the curve).
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed key.
    ///
    /// ```
    /// assert!(lgwks_auth::EncapsulationKey::from_bytes(&[0_u8; 1_665]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need(
            "composite encapsulation key",
            ENCAPSULATION_KEY_BYTES,
            bytes.len(),
        )?;
        let (ml_kem, point) = split("composite encapsulation key", bytes, ML_KEM_PUBLIC_BYTES)?;
        let encoded =
            Key::<MlKemEncapsulationKey<MlKem1024>>::try_from(ml_kem).map_err(|cause| {
                lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ml-kem key width");
                fail(AuthError::Encoding("ml-kem-1024 encapsulation key"))
            })?;
        let ml_kem = MlKemEncapsulationKey::new(&encoded).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", ?cause, "ml-kem key check");
            fail(AuthError::Encoding("ml-kem-1024 encapsulation key"))
        })?;
        let parsed = ecc::decode_point("ecdh-p384 encapsulation key", point)?;
        Ok(Self {
            ml_kem,
            point_bytes: ecc::encode_point(&parsed)?,
            point: parsed,
        })
    }

    /// The draft's public-key bytes.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([26; 32]);
    /// let public = lgwks_auth::DecapsulationKey::generate(&mut entropy)?.encapsulation_key();
    /// assert_eq!(public.to_bytes().get(1_568), Some(&0x04));
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        [
            self.ml_kem.to_bytes().as_slice(),
            self.point_bytes.as_slice(),
        ]
        .concat()
    }

    /// A fresh shared secret and the ciphertext that carries it to the
    /// holder of the decapsulation key. It rekeys an OS source first, so a
    /// forked copy never repeats it; a VM snapshot taken during this call
    /// restores two holders of one secret (ADR 0100).
    ///
    /// # Errors
    ///
    /// [`AuthError::Engine`] when four ephemeral P-384 scalar draws all miss.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([27; 32]);
    /// let public = lgwks_auth::DecapsulationKey::generate(&mut entropy)?.encapsulation_key();
    /// let (ciphertext, _) = public.encapsulate(&mut entropy)?;
    /// assert_eq!(ciphertext.to_bytes().len(), 1_665);
    /// # Ok(()) }
    /// ```
    pub fn encapsulate(
        &self,
        entropy: &mut Entropy,
    ) -> Result<(Ciphertext, SharedSecret), AuthError> {
        let mut draws = entropy.begin()?;
        let (ml_kem_ct, ml_kem_ss) = self.ml_kem.encapsulate_with_rng(&mut draws);
        let ml_kem_ss = Zeroizing::new(ml_kem_ss);
        let ephemeral = ecc::random_secret(&mut draws)?;
        let point = ephemeral.public_key();
        let point_bytes = ecc::encode_point(&point)?;
        let trad = ecc::agree(&ephemeral, &self.point);
        let secret = combine(
            ml_kem_ss.as_slice(),
            trad.as_slice(),
            &point_bytes,
            &self.point_bytes,
        );
        let ciphertext = Ciphertext {
            ml_kem: ml_kem_ct,
            point,
            point_bytes,
        };
        Ok((ciphertext, secret))
    }
}

impl fmt::Debug for EncapsulationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncapsulationKey")
            .field("suite", &"MLKEM1024-ECDH-P384-SHA3-256")
            .finish_non_exhaustive()
    }
}

/// A composite ciphertext: the ML-KEM-1024 ciphertext, then the ephemeral
/// P-384 point.
///
/// ```
/// assert!(lgwks_auth::Ciphertext::from_bytes(&[0_u8; 1_664]).is_err());
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Ciphertext {
    /// The ML-KEM-1024 half.
    ml_kem: MlKemCiphertext<MlKem1024>,
    /// The ephemeral point, parsed.
    point: PublicKey,
    /// The ephemeral point as the combiner reads it: `tradCT`.
    point_bytes: [u8; ecc::POINT_BYTES],
}

impl Ciphertext {
    /// Parses the draft's ciphertext. The point must lie on the curve.
    ///
    /// # Errors
    ///
    /// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed one.
    ///
    /// ```
    /// assert!(lgwks_auth::Ciphertext::from_bytes(&[0_u8; 1_665]).is_err());
    /// ```
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuthError> {
        need("composite ciphertext", CIPHERTEXT_BYTES, bytes.len())?;
        let (ml_kem, point) = split("composite ciphertext", bytes, ML_KEM_CIPHERTEXT_BYTES)?;
        let ml_kem = MlKemCiphertext::<MlKem1024>::try_from(ml_kem).map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ml-kem ciphertext width");
            fail(AuthError::Encoding("ml-kem-1024 ciphertext"))
        })?;
        let parsed = ecc::decode_point("ecdh-p384 ciphertext", point)?;
        Ok(Self {
            ml_kem,
            point_bytes: ecc::encode_point(&parsed)?,
            point: parsed,
        })
    }

    /// The draft's ciphertext bytes.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([28; 32]);
    /// let public = lgwks_auth::DecapsulationKey::generate(&mut entropy)?.encapsulation_key();
    /// let (ciphertext, _) = public.encapsulate(&mut entropy)?;
    /// assert_eq!(lgwks_auth::Ciphertext::from_bytes(&ciphertext.to_bytes())?, ciphertext);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        [self.ml_kem.as_slice(), self.point_bytes.as_slice()].concat()
    }
}

impl fmt::Debug for Ciphertext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ciphertext")
            .field("bytes", &CIPHERTEXT_BYTES)
            .finish()
    }
}

/// A 32-byte shared secret, wiped when dropped. Equality is constant time.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([29; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let (_, secret) = key.encapsulation_key().encapsulate(&mut entropy)?;
/// assert_eq!(secret.as_bytes().len(), 32);
/// # Ok(()) }
/// ```
pub struct SharedSecret(Zeroizing<[u8; SECRET_BYTES]>);

impl SharedSecret {
    /// The secret's bytes. Feed them to a KDF or an AEAD key, never a log.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([30; 32]);
    /// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
    /// let (_, secret) = key.encapsulation_key().encapsulate(&mut entropy)?;
    /// assert_ne!(secret.as_bytes(), &[0_u8; 32]);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; SECRET_BYTES] {
        &self.0
    }
}

impl PartialEq for SharedSecret {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes().ct_eq(other.as_bytes()).into()
    }
}

impl Eq for SharedSecret {}

impl fmt::Debug for SharedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedSecret(..)")
    }
}

/// The draft's KEM combiner (section 4.1).
fn combine(ml_kem: &[u8], trad: &[u8], trad_ct: &[u8], trad_pk: &[u8]) -> SharedSecret {
    let mut hash = Sha3_256::new();
    hash.update(ml_kem);
    hash.update(trad);
    hash.update(trad_ct);
    hash.update(trad_pk);
    hash.update(LABEL);
    let mut out = Zeroizing::new([0_u8; SECRET_BYTES]);
    for (byte, digest) in out.iter_mut().zip(hash.finalize().as_slice()) {
        *byte = *digest;
    }
    SharedSecret(out)
}
