//! `lgwks_auth`: Level 5 post-quantum signatures, key establishment and
//! sealing, byte-exact to the IETF LAMPS composite drafts (ADR 0098).
//!
//! | Need | Type | Construction |
//! |---|---|---|
//! | Sign | [`SigningKey`] | ML-DSA-87 + ECDSA-P384, draft-ietf-lamps-pq-composite-sigs-19 |
//! | Sign a root of trust | [`RootSigningKey`] | the above + SLH-DSA-SHAKE-256s |
//! | Agree a secret | [`DecapsulationKey`] | ML-KEM-1024 + ECDH-P384, draft-ietf-lamps-pq-composite-kem-23 |
//! | Encrypt to a key | [`seal`], [`open`] | the KEM + SP 800-56C KDF + AES-256-GCM |
//!
//! Each construction mixes independent hardness assumptions: a break of
//! lattices or of elliptic curves alone forges or reads nothing. All
//! randomness comes from one [`Entropy`] stream: the OS seeds it in
//! production, a test seed replays it in a simulation.
//!
//! ```
//! # fn main() -> Result<(), lgwks_auth::AuthError> {
//! let mut entropy = lgwks_auth::Entropy::os()?;
//! let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
//! let signature = key.sign(b"hello", b"docs", &mut entropy)?;
//! key.verifying_key().verify(b"hello", b"docs", &signature)?;
//! # Ok(()) }
//! ```

/// P-384 encodings, ECDH and ECDSA, shared by both composites.
mod ecc;
/// Seeded SHAKE256 entropy.
mod entropy;
/// The crate's error.
mod error;
/// The composite KEM.
mod kem;
/// Root signatures with the SLH-DSA third leg.
mod root;
/// Sealing to an encapsulation key.
mod seal;
/// The composite signature.
mod sign;

pub use entropy::Entropy;
pub use error::AuthError;
pub use kem::{Ciphertext, DecapsulationKey, EncapsulationKey, SharedSecret};
pub use root::{RootSignature, RootSigningKey, RootVerifyingKey};
pub use seal::{MAX_ASSOCIATED_DATA, MAX_SEALED_PLAINTEXT, open, seal};
pub use sign::{Signature, SigningKey, VerifyingKey};
