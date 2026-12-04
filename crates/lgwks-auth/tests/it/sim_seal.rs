//! Seeded simulation of sealing under tampering.
//!
//! Requirement: a sealed message opens only for its recipient's
//! decapsulation key and its exact associated data, and any changed byte is
//! refused (AES-256-GCM authentication, NIST SP 800-38D; composite KEM
//! binding, draft-ietf-lamps-pq-composite-kem-23 section 3.4). The same seed
//! replays the same sealed bytes (SD-4).

use crate::support::{Outcome, TestError, below, check, draw, entropy, flip};
use lgwks_auth::{AuthError, DecapsulationKey, MAX_SEALED_PLAINTEXT, open, seal};

/// The root seed of this suite.
const ROOT: u64 = 0x5345_414C_0000_0023;
/// Cases per run: each is a key pair, a seal, an open and four tampers.
const CASES: u64 = 256;

/// The untouched message opens to its plaintext; a flipped byte, changed
/// associated data, a truncation or another recipient is refused.
#[test]
fn sim_sealed_round_trips_and_every_tamper_is_refused() -> Outcome {
    for n in 0..CASES {
        let mut stream = entropy(ROOT, n);
        let key = DecapsulationKey::generate(&mut stream)?;
        let other = DecapsulationKey::generate(&mut stream)?;
        let plain_len = below(&mut stream, 4_096)?;
        let plaintext = draw(&mut stream, plain_len)?;
        let aad_len = below(&mut stream, 128)?;
        let aad = draw(&mut stream, aad_len)?;
        let sealed = seal(&key.encapsulation_key(), &plaintext, &aad, &mut stream)?;
        check(open(&key, &sealed, &aad)? == plaintext, || {
            format!("seed {n}: the opened plaintext differs")
        })?;

        let bent = flip(&mut stream, &sealed)?;
        check(open(&key, &bent, &aad).is_err(), || {
            format!("seed {n}: a flipped byte opened")
        })?;

        let moved = if aad.is_empty() {
            vec![1_u8]
        } else {
            flip(&mut stream, &aad)?
        };
        check(
            open(&key, &sealed, &moved) == Err(AuthError::Verification),
            || format!("seed {n}: changed associated data opened"),
        )?;

        let cut = below(&mut stream, sealed.len())?;
        let short = sealed
            .get(..cut)
            .ok_or_else(|| TestError::Check("cut".to_owned()))?;
        check(open(&key, short, &aad).is_err(), || {
            format!("seed {n}: a truncation opened")
        })?;

        check(
            open(&other, &sealed, &aad) == Err(AuthError::Verification),
            || format!("seed {n}: another recipient opened the message"),
        )?;
    }
    Ok(())
}

/// The sealed bytes one seed produces.
fn sealed_by(case: u64) -> Result<Vec<u8>, TestError> {
    let mut stream = entropy(ROOT, case);
    let key = DecapsulationKey::generate(&mut stream)?;
    Ok(seal(
        &key.encapsulation_key(),
        b"replay",
        b"aad",
        &mut stream,
    )?)
}

/// One seed gives one sealed message, byte for byte; the next seed another.
#[test]
fn sim_one_seed_replays_one_sealed_message() -> Outcome {
    for n in 0..16 {
        let first = sealed_by(n)?;
        check(sealed_by(n)? == first, || {
            format!("seed {n}: a replay changed the bytes")
        })?;
        check(sealed_by(n.wrapping_add(CASES))? != first, || {
            format!("seed {n}: two seeds sealed the same bytes")
        })?;
    }
    Ok(())
}

/// A plaintext past the bound is refused by name before any work.
#[test]
fn a_plaintext_past_the_bound_is_refused() -> Outcome {
    let mut stream = entropy(ROOT, 9_999);
    let key = DecapsulationKey::generate(&mut stream)?;
    let huge = vec![0_u8; MAX_SEALED_PLAINTEXT.saturating_add(1)];
    let refused = seal(&key.encapsulation_key(), &huge, b"", &mut stream);
    check(matches!(refused, Err(AuthError::TooLarge { .. })), || {
        "a plaintext past the bound was not refused as too large".to_owned()
    })
}
