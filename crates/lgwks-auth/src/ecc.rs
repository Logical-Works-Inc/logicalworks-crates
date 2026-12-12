//! The P-384 half of each composite: key encodings, ECDH and ECDSA.
//!
//! Encodings are the ones both LAMPS drafts fix (section 4 of each): a public
//! key or ECDH ciphertext is the uncompressed X9.62 point, 97 bytes with the
//! leading `0x04`; a private key is the RFC 5915 `ECPrivateKey` in DER with
//! the `secp384r1` parameters and no `publicKey` field, 64 bytes.

use crate::entropy::Draws;
use crate::error::{AuthError, ensure, fail, need};
use lgwks_deps::p384::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use lgwks_deps::p384::{PublicKey, SecretKey};
use lgwks_deps::zeroize::Zeroizing;

/// The SEC 1 section 2.3.3 tag of an uncompressed point.
const UNCOMPRESSED: u8 = 0x04;
/// Width of an uncompressed P-384 point.
pub(crate) const POINT_BYTES: usize = 97;
/// Width of the `ECPrivateKey` encoding both drafts use.
pub(crate) const PRIVATE_KEY_BYTES: usize = 64;
/// Width of a P-384 scalar and of an ECDH shared secret.
pub(crate) const SCALAR_BYTES: usize = 48;
/// The longest DER `Ecdsa-Sig-Value` over P-384: two 49-byte integers.
pub(crate) const MAX_SIGNATURE_BYTES: usize = 104;
/// DER tag of a `SEQUENCE` (X.690 section 8.9).
const DER_SEQUENCE: u8 = 0x30;
/// DER tag of an `INTEGER`.
const DER_INTEGER: u8 = 0x02;
/// DER tag of an `OCTET STRING`.
const DER_OCTET_STRING: u8 = 0x04;
/// DER tag of an `OBJECT IDENTIFIER`.
const DER_OID: u8 = 0x06;
/// DER tag of the constructed `[0]` that holds the curve parameters.
const DER_PARAMETERS: u8 = 0xA0;
/// `ecPrivkeyVer1`, the only version RFC 5915 defines.
const EC_PRIVATE_KEY_VERSION: u8 = 1;
/// Content length of the whole `ECPrivateKey` sequence.
const KEY_BODY_LEN: u8 = 62;
/// Content length of the `[0]` parameters.
const PARAMETERS_LEN: u8 = 7;
/// `secp384r1`, OID 1.3.132.0.34 (SEC 2 section A.2.1), in its DER content form.
const SECP384R1: &[u8] = b"\x2b\x81\x04\x00\x22";
/// Content length of that OID.
const SECP384R1_LEN: u8 = 5;
/// Width of the scalar's `OCTET STRING`.
const SCALAR_LEN: u8 = 48;
/// `SEQUENCE { INTEGER 1, OCTET STRING (48) ...`: the bytes before the scalar.
const KEY_HEAD: [u8; 7] = [
    DER_SEQUENCE,
    KEY_BODY_LEN,
    DER_INTEGER,
    1,
    EC_PRIVATE_KEY_VERSION,
    DER_OCTET_STRING,
    SCALAR_LEN,
];
/// `... [0] { OID secp384r1 } }`: the parameters after it, head then OID.
const KEY_TAIL_HEAD: [u8; 4] = [DER_PARAMETERS, PARAMETERS_LEN, DER_OID, SECP384R1_LEN];
/// Width of the parameters that follow the scalar.
const KEY_TAIL_LEN: usize = 9;
/// Draws before a scalar out of range is an engine fault; one miss is 2^-190.
const SCALAR_DRAWS: usize = 4;

/// A fresh P-384 secret drawn from the stream.
pub(crate) fn random_secret(draws: &mut Draws<'_>) -> Result<SecretKey, AuthError> {
    for _ in 0..SCALAR_DRAWS {
        let candidate = Zeroizing::new(draws.array::<SCALAR_BYTES>());
        if let Ok(secret) = SecretKey::from_slice(candidate.as_slice()) {
            return Ok(secret);
        }
    }
    lgwks_std::trace::debug!("random_secret: returns an error");
    Err(fail(AuthError::Engine("p-384 scalar draw")))
}

/// The `ECPrivateKey` encoding of `secret`.
pub(crate) fn encode_secret(secret: &SecretKey) -> Zeroizing<[u8; PRIVATE_KEY_BYTES]> {
    let mut out = Zeroizing::new([0_u8; PRIVATE_KEY_BYTES]);
    let scalar = Zeroizing::new(secret.to_bytes());
    let (head, rest) = out.split_at_mut(KEY_HEAD.len());
    head.copy_from_slice(&KEY_HEAD);
    let (middle, tail) = rest.split_at_mut(SCALAR_BYTES);
    middle.copy_from_slice(scalar.as_slice());
    let (tail_head, oid) = tail.split_at_mut(KEY_TAIL_HEAD.len());
    tail_head.copy_from_slice(&KEY_TAIL_HEAD);
    oid.copy_from_slice(SECP384R1);
    out
}

/// True when `tail` is the exact `secp384r1` parameters block.
fn is_key_tail(tail: &[u8]) -> bool {
    tail.len() == KEY_TAIL_LEN
        && tail.get(..KEY_TAIL_HEAD.len()) == Some(KEY_TAIL_HEAD.as_slice())
        && tail.get(KEY_TAIL_HEAD.len()..) == Some(SECP384R1)
}

/// Parses the exact `ECPrivateKey` encoding; any other DER is refused.
pub(crate) fn decode_secret(bytes: &[u8]) -> Result<SecretKey, AuthError> {
    need("p-384 private key", PRIVATE_KEY_BYTES, bytes.len())?;
    let (head, rest) = crate::error::split("p-384 private key", bytes, KEY_HEAD.len())?;
    let (scalar, tail) = crate::error::split("p-384 private key", rest, SCALAR_BYTES)?;
    ensure(
        head == KEY_HEAD && is_key_tail(tail),
        AuthError::Encoding("p-384 private key"),
    )?;
    SecretKey::from_slice(scalar).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "p-384 scalar");
        fail(AuthError::Encoding("p-384 private key"))
    })
}

/// The uncompressed encoding of `public`.
pub(crate) fn encode_point(public: &PublicKey) -> Result<[u8; POINT_BYTES], AuthError> {
    let bytes = public.to_sec1_bytes();
    <[u8; POINT_BYTES]>::try_from(&*bytes).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "p-384 point width");
        fail(AuthError::Engine("p-384 point encoding"))
    })
}

/// Parses an uncompressed point; a compressed point or one off the curve is
/// refused.
pub(crate) fn decode_point(field: &'static str, bytes: &[u8]) -> Result<PublicKey, AuthError> {
    need(field, POINT_BYTES, bytes.len())?;
    ensure(
        bytes.first() == Some(&UNCOMPRESSED),
        AuthError::Encoding(field),
    )?;
    PublicKey::from_sec1_bytes(bytes).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "p-384 point");
        fail(AuthError::Encoding(field))
    })
}

/// ECDH per SP 800-56A section 5.7.1.2: the x-coordinate `Z`, 48 bytes.
pub(crate) fn agree(secret: &SecretKey, public: &PublicKey) -> Zeroizing<[u8; SCALAR_BYTES]> {
    let shared = secret.diffie_hellman(public);
    let mut out = Zeroizing::new([0_u8; SCALAR_BYTES]);
    out.copy_from_slice(shared.raw_secret_bytes().as_slice());
    out
}

/// ECDSA-with-SHA384 over `message`, hedged: RFC 6979 nonces with fresh
/// entropy mixed in, `s` normalised to the low half, encoded as DER
/// `Ecdsa-Sig-Value`.
pub(crate) fn sign(
    secret: &SecretKey,
    message: &[u8],
    draws: &mut Draws<'_>,
) -> Result<Vec<u8>, AuthError> {
    use lgwks_deps::ml_dsa::signature::RandomizedSigner;
    let key = SigningKey::from(secret);
    let signature: Signature = key.try_sign_with_rng(draws, message).map_err(|cause| {
        lgwks_std::trace::debug!(target: "lgwks_auth", %cause, "ecdsa sign");
        fail(AuthError::Engine("ecdsa-p384 sign"))
    })?;
    Ok(signature.normalize_s().to_der().as_bytes().to_vec())
}

/// Verifies a DER ECDSA-with-SHA384 signature, strict DER only. A high-`s`
/// twin of a valid signature also verifies, as in every other implementation
/// of the draft, so the composite is unforgeable (EUF-CMA), not strongly
/// unforgeable: key a replay cache on the message, never on signature bytes.
pub(crate) fn verify(public: &PublicKey, message: &[u8], der: &[u8]) -> bool {
    use lgwks_deps::ml_dsa::signature::Verifier;
    let Ok(signature) = DerSignature::try_from(der) else {
        return false;
    };
    VerifyingKey::from(public)
        .verify(message, &signature)
        .is_ok()
}
