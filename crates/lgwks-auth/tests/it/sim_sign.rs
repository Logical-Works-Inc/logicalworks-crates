//! Seeded simulation of the composite signature under tampering.
//!
//! Requirement: a composite ML-DSA-87 + ECDSA-P384 signature verifies only
//! for the exact key, message and context it was made for (draft-ietf-lamps-
//! pq-composite-sigs-19 section 3.3), and the same seed replays the same
//! bytes (SD-4). Each case draws its message, context and tamper position
//! from its own seed, so a failure names a seed that reproduces it.

use crate::support::{Outcome, TestError, below, check, draw, entropy, flip};
use lgwks_auth::{AuthError, Prehash, RootSigningKey, Signature, SigningKey};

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

/// `message` fed to a [`Prehash`] in pieces whose lengths the stream draws.
fn chunked(stream: &mut lgwks_auth::Entropy, message: &[u8]) -> Result<Prehash, TestError> {
    let mut prehash = Prehash::new();
    let mut rest = message;
    while !rest.is_empty() {
        let take = below(stream, rest.len())?.saturating_add(1);
        let (piece, tail) = rest.split_at(take.min(rest.len()));
        prehash.update(piece);
        rest = tail;
    }
    Ok(prehash)
}

/// Source: draft-ietf-lamps-pq-composite-sigs-19 section 2.2 (`M'` carries
/// `SHA-512(M)`, never `M`) and #1184 (a 207 MB report held twice to verify).
/// Proves: a message fed in seeded pieces signs byte for byte as the whole
/// message under one seed, for the composite and the root key; each signature
/// opens under both doors; a changed message refuses; a reserved context is
/// refused on the prehash doors too (INV-AUTH-13).
#[test]
fn sim_a_prehashed_message_signs_byte_for_byte_as_the_whole() -> Outcome {
    for n in 0..32 {
        let mut stream = entropy(ROOT ^ 0x1184, n);
        let key = SigningKey::generate(&mut stream)?;
        let message_len = below(&mut stream, 2_048)?;
        let message = draw(&mut stream, message_len)?;
        let prehash = chunked(&mut stream, &message)?;
        let whole = key.sign(&message, b"report", &mut entropy(ROOT, n))?;
        let streamed = key.sign_prehash(&prehash, b"report", &mut entropy(ROOT, n))?;
        check(whole == streamed, || {
            format!("seed {n}: the streamed composite signature differs")
        })?;
        let public = key.verifying_key();
        public.verify_prehash(&prehash, b"report", &whole)?;
        public.verify(&message, b"report", &streamed)?;
        let mut other = Prehash::new();
        other.update(&message).update(b"!");
        check(
            public.verify_prehash(&other, b"report", &whole) == Err(AuthError::Verification),
            || format!("seed {n}: a longer message verified"),
        )?;
        check(
            key.sign_prehash(&prehash, b"lgwks-auth x", &mut stream)
                .err()
                == Some(AuthError::ReservedContext)
                && public.verify_prehash(&prehash, b"lgwks-auth x", &whole)
                    == Err(AuthError::ReservedContext),
            || format!("seed {n}: a reserved context passed a prehash door"),
        )?;
    }
    let mut stream = entropy(ROOT ^ 0x1184, 99);
    let root = RootSigningKey::generate(&mut stream)?;
    let message = draw(&mut stream, 300)?;
    let prehash = chunked(&mut stream, &message)?;
    let whole = root.sign(&message, b"", &mut entropy(ROOT, 99))?;
    let streamed = root.sign_prehash(&prehash, b"", &mut entropy(ROOT, 99))?;
    check(whole == streamed, || {
        "the streamed root signature differs".to_owned()
    })?;
    root.verifying_key().verify_prehash(&prehash, b"", &whole)?;
    root.verifying_key().verify(&message, b"", &streamed)?;
    Ok(())
}

/// Feeds each piece to both hashers: the one read a caller pays.
struct Tee<'both>(&'both mut lgwks_std::hash::Hasher, &'both mut Prehash);

impl std::io::Write for Tee<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        self.1.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Source: ADR 0104 (the two signers keep one door shape so one read feeds
/// both). Proves: a message read once through `io::copy` into a tee seals
/// under `lgwks_std::sign` and signs under the composite key exactly as each
/// whole-message door does, and each opens under the whole-message door.
#[test]
fn sim_one_read_feeds_an_ed25519_seal_and_a_composite_signature() -> Outcome {
    use lgwks_std::sign as seal;
    for n in 0..16 {
        let mut stream = entropy(ROOT ^ 0x0104, n);
        let key = SigningKey::generate(&mut stream)?;
        let seed = draw(&mut stream, 32)?;
        let mut seed_bytes = [0_u8; 32];
        seed_bytes.copy_from_slice(&seed);
        let sealer = seal::SecretKey::from_seed(seed_bytes);
        let message_len = below(&mut stream, 70_000)?;
        let message = draw(&mut stream, message_len)?;
        let (mut blake, mut sha) = (lgwks_std::hash::Hasher::new(), Prehash::new());
        std::io::copy(&mut message.as_slice(), &mut Tee(&mut blake, &mut sha))
            .map_err(|cause| TestError::Check(format!("seed {n}: the tee refused: {cause}")))?;
        let sealed = seal::sign_prehash(&sealer, b"report/v1", &blake);
        check(
            sealed == seal::sign(&sealer, b"report/v1", &message),
            || format!("seed {n}: the teed ed25519 seal differs from the whole"),
        )?;
        check(
            seal::verify_strict(&sealer.public_key(), b"report/v1", &message, &sealed).is_ok(),
            || format!("seed {n}: the teed seal does not open whole"),
        )?;
        let signed = key.sign_prehash(&sha, b"report", &mut entropy(ROOT, n))?;
        let whole = key.sign(&message, b"report", &mut entropy(ROOT, n))?;
        check(signed == whole, || {
            format!("seed {n}: the teed composite signature differs from the whole")
        })?;
        key.verifying_key().verify(&message, b"report", &signed)?;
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
