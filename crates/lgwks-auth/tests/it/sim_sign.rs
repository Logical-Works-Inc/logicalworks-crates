//! Seeded simulation of the composite signature under tampering.
//!
//! Requirement: a composite ML-DSA-87 + ECDSA-P384 signature verifies only
//! for the exact key, message and context it was made for (draft-ietf-lamps-
//! pq-composite-sigs-19 section 3.3), and the same seed replays the same
//! bytes (SD-4). Each case draws its message, context and tamper position
//! from its own seed, so a failure names a seed that reproduces it.

use crate::support::{Outcome, TestError, below, check, draw, entropy, flip};
use lgwks_auth::{AuthError, Signature, SigningKey};

/// The root seed of this suite.
const ROOT: u64 = 0x5349_474E_0000_0019;
/// Cases per run: each is a key, a signature and four tampers.
const CASES: u64 = 256;

/// Every flipped signature, message or context, and every other key, is
/// refused; the untouched triple verifies.
#[test]
fn sim_every_tampered_signature_is_refused() -> Outcome {
    for n in 0..CASES {
        let mut stream = entropy(ROOT, n);
        let key = SigningKey::generate(&mut stream)?;
        let other = SigningKey::generate(&mut stream)?;
        let message_len = below(&mut stream, 512)?;
        let message = draw(&mut stream, message_len)?;
        let context_len = below(&mut stream, 256)?;
        let context = draw(&mut stream, context_len)?;
        let signature = key.sign(&message, &context, &mut stream)?;
        let public = key.verifying_key();
        public.verify(&message, &context, &signature)?;

        let bent = flip(&mut stream, &signature.to_bytes())?;
        let refused = Signature::from_bytes(&bent)
            .and_then(|forged| public.verify(&message, &context, &forged));
        check(refused.is_err(), || {
            format!("seed {n}: a flipped signature verified")
        })?;

        let moved = if message.is_empty() {
            vec![0_u8]
        } else {
            flip(&mut stream, &message)?
        };
        check(public.verify(&moved, &context, &signature).is_err(), || {
            format!("seed {n}: a changed message verified")
        })?;

        let shifted = if context.is_empty() {
            vec![0_u8]
        } else {
            flip(&mut stream, &context)?
        };
        check(
            public.verify(&message, &shifted, &signature).is_err(),
            || format!("seed {n}: a changed context verified"),
        )?;

        let stranger = other.verifying_key();
        check(
            stranger.verify(&message, &context, &signature) == Err(AuthError::Verification),
            || format!("seed {n}: another key verified the signature"),
        )?;
    }
    Ok(())
}

/// The public key and signature one seed produces.
fn signed_by(case: u64) -> Result<(Vec<u8>, Vec<u8>), TestError> {
    let mut stream = entropy(ROOT, case);
    let key = SigningKey::generate(&mut stream)?;
    let signature = key.sign(b"replay", b"lgwks_auth", &mut stream)?;
    Ok((key.verifying_key().to_bytes(), signature.to_bytes()))
}

/// One seed gives one key and one signature, byte for byte; the next seed
/// gives others.
#[test]
fn sim_one_seed_replays_one_signature() -> Outcome {
    for n in 0..16 {
        let first = signed_by(n)?;
        check(signed_by(n)? == first, || {
            format!("seed {n}: a replay changed the bytes")
        })?;
        check(signed_by(n.wrapping_add(CASES))? != first, || {
            format!("seed {n}: two seeds gave the same key and signature")
        })?;
    }
    Ok(())
}

/// A context past FIPS 204's 255 bytes is refused before any signing, and a
/// signature of the wrong width is refused at parse with its widths named.
#[test]
fn a_long_context_and_a_short_signature_are_refused_by_name() -> Outcome {
    let mut stream = entropy(ROOT, 9_999);
    let key = SigningKey::generate(&mut stream)?;
    let long = vec![7_u8; 256];
    check(
        key.sign(b"m", &long, &mut stream).err() == Some(AuthError::ContextTooLong(256)),
        || "a 256-byte context was not refused as too long".to_owned(),
    )?;
    let short = Signature::from_bytes(&[0_u8; 100]);
    check(matches!(short, Err(AuthError::Length { .. })), || {
        format!("a 100-byte signature was not refused by length: {short:?}")
    })
}
