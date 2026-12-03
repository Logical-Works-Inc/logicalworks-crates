//! The IETF LAMPS drafts' own test vectors, byte for byte.
//!
//! Source: draft-ietf-lamps-pq-composite-kem-23 Appendix G and
//! draft-ietf-lamps-pq-composite-sigs-19 Appendix E. A construction that
//! drifts from the draft (label, combiner order, key layout, pre-hash) fails
//! here, because the vectors were produced by the drafts' reference code.

use crate::support::{KEM_VECTORS, Outcome, SIG_VECTORS, case, check, field, vectors};
use lgwks_auth::{Ciphertext, DecapsulationKey, Signature, SigningKey, VerifyingKey};

/// The Level 5 composite KEM: ML-KEM-1024 + ECDH-P384, SHA3-256 combiner.
const KEM_ID: &str = "id-MLKEM1024-ECDH-P384-SHA3-256";
/// The Level 5 composite signature: ML-DSA-87 + ECDSA-P384, SHA-512 pre-hash.
const SIG_ID: &str = "id-MLDSA87-ECDSA-P384-SHA512";

/// Decapsulating the draft's ciphertext with the draft's key gives the
/// draft's shared secret: label, combiner order and key layout all match.
#[test]
fn composite_kem_decaps_matches_the_draft_vector() -> Outcome {
    let doc = vectors(KEM_VECTORS)?;
    let test = case(&doc, KEM_ID)?;
    let dk = DecapsulationKey::from_bytes(&field(test, "dk")?)?;
    let ct = Ciphertext::from_bytes(&field(test, "c")?)?;
    let secret = dk.decapsulate(&ct)?;
    let expected = field(test, "k")?;
    check(secret.as_bytes().as_slice() == expected.as_slice(), || {
        "the shared secret differs from the draft's k".to_owned()
    })
}

/// The encapsulation key a decapsulation key derives is the draft's `ek`:
/// ML-KEM-1024 encapsulation key then the uncompressed P-384 point.
#[test]
fn composite_kem_key_derives_the_draft_public_key() -> Outcome {
    let doc = vectors(KEM_VECTORS)?;
    let test = case(&doc, KEM_ID)?;
    let dk = DecapsulationKey::from_bytes(&field(test, "dk")?)?;
    let expected = field(test, "ek")?;
    check(dk.encapsulation_key().to_bytes() == expected, || {
        "the derived encapsulation key differs from the draft's ek".to_owned()
    })?;
    check(*dk.to_bytes()? == field(test, "dk")?, || {
        "the decapsulation key does not round-trip to the draft's bytes".to_owned()
    })
}

/// The draft's signature over its message verifies, with and without the
/// application context, and fails under the other context.
#[test]
fn composite_signature_verifies_the_draft_vector() -> Outcome {
    let doc = vectors(SIG_VECTORS)?;
    let message = field(&doc, "m")?;
    let context = field(&doc, "ctx")?;
    let test = case(&doc, SIG_ID)?;
    let key = VerifyingKey::from_bytes(&field(test, "pk")?)?;
    let plain = Signature::from_bytes(&field(test, "s")?)?;
    let bound = Signature::from_bytes(&field(test, "sWithContext")?)?;
    key.verify(&message, b"", &plain)?;
    key.verify(&message, &context, &bound)?;
    check(key.verify(&message, &context, &plain).is_err(), || {
        "the empty-context signature verified under the draft's context".to_owned()
    })
}

/// The draft's private key derives the draft's public key, and a fresh
/// signature from it verifies under that key.
#[test]
fn composite_signing_key_derives_the_draft_public_key() -> Outcome {
    let doc = vectors(SIG_VECTORS)?;
    let message = field(&doc, "m")?;
    let test = case(&doc, SIG_ID)?;
    let key = SigningKey::from_bytes(&field(test, "sk")?)?;
    let public = field(test, "pk")?;
    check(key.verifying_key().to_bytes() == public, || {
        "the derived verifying key differs from the draft's pk".to_owned()
    })?;
    check(*key.to_bytes() == field(test, "sk")?, || {
        "the signing key does not round-trip to the draft's bytes".to_owned()
    })?;
    let mut entropy = crate::support::entropy(0x4B41_5453, 0);
    let signature = key.sign(&message, b"", &mut entropy)?;
    VerifyingKey::from_bytes(&public)?.verify(&message, b"", &signature)?;
    Ok(())
}
