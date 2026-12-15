//! Sealing: composite KEM, a one-step KDF, then AES-256-GCM.
//!
//! `seal` encapsulates a fresh composite secret to the recipient
//! (draft-ietf-lamps-pq-composite-kem-23), derives a key and nonce from it
//! with the SP 800-56C Rev. 2 one-step KDF over SHA3-256, and encrypts with
//! AES-256-GCM (SP 800-38D). The KDF's fixed info binds the format version,
//! the suite, the recipient's key fingerprint and the KEM ciphertext; the AEAD
//! binds the header and the caller's associated data. Every message has its
//! own key, so a nonce never repeats under a key.
//!
//! Layout: `version (1) || kem ciphertext (1,665) || AES-GCM body || tag (16)`.

use crate::entropy::Entropy;
use crate::error::{AuthError, ensure, fail, split};
use crate::kem::{CIPHERTEXT_BYTES, Ciphertext, DecapsulationKey, EncapsulationKey, SharedSecret};
use lgwks_deps::aes_gcm::Aes256Gcm;
use lgwks_deps::aes_gcm::aead::{Aead, KeyInit, Nonce, Payload};
use lgwks_deps::sha3::{Digest, Sha3_256};
use lgwks_deps::zeroize::Zeroizing;

/// The largest plaintext `seal` accepts: 16 MiB. Larger payloads are chunked
/// by the caller, so one message never pins more memory than this.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([42; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let huge = vec![0_u8; lgwks_auth::MAX_SEALED_PLAINTEXT + 1];
/// assert!(lgwks_auth::seal(&key.encapsulation_key(), &huge, b"", &mut entropy).is_err());
/// # Ok(()) }
/// ```
pub const MAX_SEALED_PLAINTEXT: usize = 16 * 1024 * 1024;
/// The largest associated data `seal` and `open` accept: 64 KiB.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([43; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let aad = vec![0_u8; lgwks_auth::MAX_ASSOCIATED_DATA + 1];
/// assert!(lgwks_auth::seal(&key.encapsulation_key(), b"x", &aad, &mut entropy).is_err());
/// # Ok(()) }
/// ```
pub const MAX_ASSOCIATED_DATA: usize = 64 * 1024;
/// The format version byte; a new suite takes a new byte, never a reuse.
const VERSION: u8 = 1;
/// The suite name the KDF binds.
const SUITE: &[u8] = b"lgwks_auth/seal/v1/MLKEM1024-ECDH-P384-SHA3-256/AES-256-GCM";
/// AES-GCM nonce width.
const NONCE_BYTES: usize = 12;
/// AES-GCM tag width.
const TAG_BYTES: usize = 16;
/// Header width: the version byte then the KEM ciphertext.
const HEADER_BYTES: usize = 1 + CIPHERTEXT_BYTES;

/// Seals `plaintext` to the holder of `recipient`'s decapsulation key,
/// bound to `aad`, which the opener must present again.
///
/// # Errors
///
/// [`AuthError::TooLarge`] for a plaintext past [`MAX_SEALED_PLAINTEXT`] or
/// associated data past [`MAX_ASSOCIATED_DATA`]; [`AuthError::Engine`] when
/// a component refuses.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([40; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let sealed = lgwks_auth::seal(&key.encapsulation_key(), b"pay 10", b"invoice 7", &mut entropy)?;
/// assert_eq!(lgwks_auth::open(&key, &sealed, b"invoice 7")?, b"pay 10");
/// # Ok(()) }
/// ```
pub fn seal(
    recipient: &EncapsulationKey,
    plaintext: &[u8],
    aad: &[u8],
    entropy: &mut Entropy,
) -> Result<Vec<u8>, AuthError> {
    bound("plaintext", plaintext.len(), MAX_SEALED_PLAINTEXT)?;
    bound("associated data", aad.len(), MAX_ASSOCIATED_DATA)?;
    let (ciphertext, secret) = recipient.encapsulate(entropy)?;
    let mut sealed = Vec::with_capacity(
        HEADER_BYTES
            .saturating_add(plaintext.len())
            .saturating_add(TAG_BYTES),
    );
    sealed.push(VERSION);
    sealed.extend_from_slice(&ciphertext.to_bytes());
    let (cipher, nonce) = derive(&secret, &recipient.to_bytes(), &sealed)?;
    let body = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &associated(&sealed, aad),
            },
        )
        .map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "aes-gcm seal");
            fail(AuthError::Engine("aes-256-gcm seal"))
        })?;
    sealed.extend_from_slice(&body);
    Ok(sealed)
}

/// Opens a message [`seal`] made for `key`, under the same `aad`.
///
/// # Errors
///
/// [`AuthError::Length`] or [`AuthError::Encoding`] for a malformed message;
/// [`AuthError::Verification`] for any changed byte, other associated data
/// or another recipient, without saying which.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// let mut entropy = lgwks_auth::Entropy::insecure_from_seed([41; 32]);
/// let key = lgwks_auth::DecapsulationKey::generate(&mut entropy)?;
/// let sealed = lgwks_auth::seal(&key.encapsulation_key(), b"x", b"a", &mut entropy)?;
/// assert!(lgwks_auth::open(&key, &sealed, b"b").is_err());
/// # Ok(()) }
/// ```
pub fn open(key: &DecapsulationKey, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, AuthError> {
    bound("associated data", aad.len(), MAX_ASSOCIATED_DATA)?;
    let longest = HEADER_BYTES
        .saturating_add(MAX_SEALED_PLAINTEXT)
        .saturating_add(TAG_BYTES);
    bound("sealed message", sealed.len(), longest)?;
    let shortest = HEADER_BYTES.saturating_add(TAG_BYTES);
    ensure(
        sealed.len() >= shortest,
        AuthError::Length {
            field: "sealed message",
            expected: shortest,
            actual: sealed.len(),
        },
    )?;
    let (header, body) = split("sealed message", sealed, HEADER_BYTES)?;
    let (version, kem) = split("sealed header", header, 1)?;
    ensure(
        version == [VERSION],
        AuthError::Encoding("sealed message version"),
    )?;
    let ciphertext = Ciphertext::from_bytes(kem)?;
    let secret = key.decapsulate(&ciphertext)?;
    let (cipher, nonce) = derive(&secret, &key.encapsulation_key().to_bytes(), header)?;
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: body,
                aad: &associated(header, aad),
            },
        )
        .map_err(|cause| {
            lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "aes-gcm open");
            fail(AuthError::Verification)
        })
}

/// Refuses a length past its bound.
fn bound(field: &'static str, len: usize, limit: usize) -> Result<(), AuthError> {
    ensure(len <= limit, AuthError::TooLarge { field, limit })
}

/// The AEAD's associated data: the header, then the caller's data.
fn associated(header: &[u8], aad: &[u8]) -> Vec<u8> {
    [header, aad].concat()
}

/// SP 800-56C Rev. 2 section 4.1 one-step KDF, H = SHA3-256: block `i` is
/// `SHA3-256(i as u32 BE || Z || FixedInfo)`, with `FixedInfo = SUITE ||
/// SHA3-256(recipient key) || header`. Two blocks give the key then the nonce.
fn derive(
    secret: &SharedSecret,
    recipient: &[u8],
    header: &[u8],
) -> Result<(Aes256Gcm, Nonce<Aes256Gcm>), AuthError> {
    let fingerprint = Sha3_256::digest(recipient);
    let block = |counter: u32| {
        let mut hash = Sha3_256::new();
        hash.update(counter.to_be_bytes());
        hash.update(secret.as_bytes());
        hash.update(SUITE);
        hash.update(fingerprint.as_slice());
        hash.update(header);
        Zeroizing::new(hash.finalize())
    };
    let first = block(1);
    let second = block(2);
    let derived = second
        .get(..NONCE_BYTES)
        .ok_or_else(|| fail(AuthError::Engine("kdf nonce block")))?;
    let nonce = Nonce::<Aes256Gcm>::try_from(derived).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "kdf nonce width");
        fail(AuthError::Engine("kdf nonce block"))
    })?;
    // The first block is the key: its width is checked here, so no copy into a fixed buffer can panic on a mismatch.
    let cipher = Aes256Gcm::new_from_slice(first.as_slice()).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "kdf key width");
        fail(AuthError::Engine("kdf key block"))
    })?;
    Ok((cipher, nonce))
}
