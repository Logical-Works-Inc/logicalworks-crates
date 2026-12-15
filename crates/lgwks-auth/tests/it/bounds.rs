//! The edges: every length bound at its last accepted and first refused byte,
//! and each part of a composite or root signature refused on its own.

use crate::support::{Outcome, TestError, check, entropy};
use lgwks_auth::{
    AuthError, DecapsulationKey, MAX_ASSOCIATED_DATA, MAX_SEALED_PLAINTEXT, RootSignature,
    RootSigningKey, Signature, SigningKey, open, seal,
};

/// The seed root of this suite.
const ROOT: u64 = 0xB0_DE;
/// An ML-DSA-87 signature (FIPS 204, Table 2).
const ML_DSA: usize = 4_627;
/// The shortest DER `Ecdsa-Sig-Value`: two one-byte integers.
const DER_MIN: usize = 8;
/// The longest DER ECDSA-P384 signature.
const DER_MAX: usize = 104;
/// An SLH-DSA-SHAKE-256s signature (FIPS 205, Table 2).
const SLH: usize = 29_792;

/// Whether `result` refused with [`AuthError::Length`].
fn length_refused<T>(result: &Result<T, AuthError>) -> bool {
    matches!(*result, Err(AuthError::Length { .. }))
}

/// Source: draft-ietf-lamps-pq-composite-sigs-19 §5 (the composite is the
/// ML-DSA signature, then the DER ECDSA one). Proves: the longest composite
/// passes the width check and one byte more is refused as a width, as is one
/// byte below the shortest.
#[test]
fn composite_signature_widths_are_exact() -> Outcome {
    let longest = ML_DSA + DER_MAX;
    check(
        !length_refused(&Signature::from_bytes(&vec![0x30; longest])),
        || format!("{longest} bytes were refused as a width"),
    )?;
    check(
        length_refused(&Signature::from_bytes(&vec![0x30; longest + 1])),
        || format!("{} bytes passed the width check", longest + 1),
    )?;
    check(
        length_refused(&Signature::from_bytes(&vec![0x30; ML_DSA])),
        || "an ML-DSA signature alone passed the width check".to_owned(),
    )
}

/// Source: ADR 0098 decision 4. Proves: the longest root signature passes the
/// width check and one byte more is refused as a width.
#[test]
fn root_signature_widths_are_exact() -> Outcome {
    let longest = ML_DSA + DER_MAX + SLH;
    check(
        !length_refused(&RootSignature::from_bytes(&vec![0x30; longest])),
        || format!("{longest} bytes were refused as a width"),
    )?;
    check(
        length_refused(&RootSignature::from_bytes(&vec![0x30; longest + 1])),
        || format!("{} bytes passed the width check", longest + 1),
    )?;
    check(
        length_refused(&RootSignature::from_bytes(&vec![0x30; ML_DSA + SLH])),
        || "a root signature with no ECDSA part passed the width check".to_owned(),
    )
}

/// Source: draft-ietf-lamps-pq-composite-sigs-19 §5.2 and RFC 5915 (the
/// private key is the exact `ECPrivateKey` with `secp384r1` parameters).
/// Proves: a key whose DER head or whose parameters tail is altered is refused
/// as an encoding, so neither half of the check is skipped.
#[test]
fn a_private_key_with_a_wrong_head_or_tail_is_refused() -> Outcome {
    let key = SigningKey::generate(&mut entropy(ROOT, 3))?.to_bytes();
    SigningKey::from_bytes(&key)?;
    let head = 32;
    let tail = key.len() - 1;
    for at in [head, tail] {
        let mut bad = key.to_vec();
        if let Some(byte) = bad.get_mut(at) {
            *byte ^= 0x01;
        }
        check(
            matches!(SigningKey::from_bytes(&bad), Err(AuthError::Encoding(_))),
            || format!("a private key altered at byte {at} was accepted"),
        )?;
    }
    Ok(())
}

/// Source: draft-ietf-lamps-pq-composite-kem-23 §3 (both sides derive one
/// secret). Proves: the two halves of an encapsulation compare equal, and two
/// encapsulations compare unequal, through the constant-time comparison.
#[test]
fn shared_secrets_compare_by_value() -> Outcome {
    let mut stream = entropy(ROOT, 4);
    let key = DecapsulationKey::generate(&mut stream)?;
    let to = key.encapsulation_key();
    let (ciphertext, sent) = to.encapsulate(&mut stream)?;
    let (_, other) = to.encapsulate(&mut stream)?;
    let received = key.decapsulate(&ciphertext)?;
    check(sent == received, || "the two halves differ".to_owned())?;
    check(sent != other, || "two encapsulations agreed".to_owned())
}

/// Source: NIST SP 800-38D (an empty plaintext is a valid GCM input). Proves:
/// the shortest sealed message, an empty plaintext, opens.
#[test]
fn an_empty_plaintext_seals_and_opens() -> Outcome {
    let mut stream = entropy(ROOT, 5);
    let key = DecapsulationKey::generate(&mut stream)?;
    let sealed = seal(&key.encapsulation_key(), b"", b"", &mut stream)?;
    check(open(&key, &sealed, b"")?.is_empty(), || {
        "the empty seal did not open empty".to_owned()
    })
}

/// Source: draft-ietf-lamps-pq-composite-sigs-19 §5 and X.690 §8.3 (DER).
/// Proves: a valid ML-DSA part beside an ECDSA part that is not DER is
/// refused at verification, so the ECDSA leg cannot be skipped by garbling it.
#[test]
fn a_garbled_ecdsa_part_fails_verification() -> Outcome {
    let mut stream = entropy(ROOT, 0);
    let key = SigningKey::generate(&mut stream)?;
    let mut bad = key.sign(b"wire 9", b"", &mut stream)?.to_bytes();
    for byte in bad.iter_mut().skip(ML_DSA) {
        *byte = 0;
    }
    let garbled = Signature::from_bytes(&bad)?;
    check(
        key.verifying_key().verify(b"wire 9", b"", &garbled) == Err(AuthError::Verification),
        || "a non-DER ECDSA part verified".to_owned(),
    )
}

/// Source: ADR 0098 decision 4 (a root verifies only when all three parts
/// do). Proves: flipping the last byte, in the SLH-DSA part, or the first, in
/// the ML-DSA part, is refused, so neither part is skipped.
#[test]
fn each_root_part_is_checked_alone() -> Result<(), TestError> {
    let mut stream = entropy(ROOT, 1);
    let root = RootSigningKey::generate(&mut stream)?;
    let public = root.verifying_key();
    let good = root.sign(b"key 4", b"", &mut stream)?.to_bytes();
    public.verify(b"key 4", b"", &RootSignature::from_bytes(&good)?)?;
    for at in [good.len() - 1, 0] {
        let mut bad = good.clone();
        if let Some(byte) = bad.get_mut(at) {
            *byte ^= 1;
        }
        let verdict = public.verify(b"key 4", b"", &RootSignature::from_bytes(&bad)?);
        check(verdict == Err(AuthError::Verification), || {
            format!("a flip at byte {at} verified")
        })?;
    }
    Ok(())
}

/// Source: CWE-770 (allocation without limits). Proves: the plaintext and the
/// associated data are accepted at their bound and refused one byte past it.
#[test]
fn seal_bounds_are_inclusive() -> Outcome {
    let mut stream = entropy(ROOT, 2);
    let key = DecapsulationKey::generate(&mut stream)?;
    let to = key.encapsulation_key();
    let full = vec![7_u8; MAX_SEALED_PLAINTEXT];
    let sealed = seal(&to, &full, b"", &mut stream)?;
    check(open(&key, &sealed, b"")? == full, || {
        "the largest plaintext did not open".to_owned()
    })?;
    let over = seal(&to, &vec![7_u8; MAX_SEALED_PLAINTEXT + 1], b"", &mut stream);
    check(matches!(over, Err(AuthError::TooLarge { .. })), || {
        "a plaintext past the bound sealed".to_owned()
    })?;
    let aad = vec![1_u8; MAX_ASSOCIATED_DATA];
    let sealed = seal(&to, b"x", &aad, &mut stream)?;
    check(open(&key, &sealed, &aad)? == b"x", || {
        "the largest AAD did not open".to_owned()
    })?;
    let over = seal(&to, b"x", &vec![1_u8; MAX_ASSOCIATED_DATA + 1], &mut stream);
    check(matches!(over, Err(AuthError::TooLarge { .. })), || {
        "AAD past the bound sealed".to_owned()
    })
}

/// Source: INV-AUTH-2 (a composite signature width refusal names its bound).
/// Proves: a short composite reports the lower bound and an overlong one the
/// upper bound, so `expected` never equals `actual`.
#[test]
fn composite_signature_length_errors_name_the_violated_bound() -> Outcome {
    refused_naming_bound("short", ML_DSA, ML_DSA.saturating_add(DER_MIN))?;
    let longest = ML_DSA.saturating_add(DER_MAX);
    refused_naming_bound("overlong", longest.saturating_add(1), longest)
}

/// A composite of `width` bytes is refused as `Length` with `actual = width`
/// and `expected = bound`, the bound it broke.
fn refused_naming_bound(label: &str, width: usize, bound: usize) -> Outcome {
    match Signature::from_bytes(&vec![1_u8; width]) {
        Err(AuthError::Length {
            expected, actual, ..
        }) => {
            check(actual == width, || {
                format!("{label} reported {actual}, wanted {width}")
            })?;
            check(expected == bound, || {
                format!("{label} expected {expected}, wanted {bound}")
            })?;
            check(expected != actual, || {
                format!("a {label} error names its own length")
            })
        }
        Err(error) => Err(TestError::Check(format!(
            "{label} refused as {error}, wanted Length"
        ))),
        Ok(accepted) => {
            drop(accepted);
            Err(TestError::Check(format!(
                "a {label} {width}-byte composite passed"
            )))
        }
    }
}
