//! Shared-secret equality: the `subtle` comparison agrees with a byte model.

use super::{SECRET_BYTES, SharedSecret};
use crate::entropy::Entropy;
use crate::error::AuthError;
use lgwks_deps::zeroize::Zeroizing;

fn secret(bytes: [u8; SECRET_BYTES]) -> SharedSecret {
    SharedSecret(Zeroizing::new(bytes))
}

/// Source: subtle 2.6 `ConstantTimeEq` for `[u8]`, issue #1270.
/// Proves: equal secrets compare equal, and a secret differing from another in
/// only the first byte or only the last byte compares unequal, so the compare
/// reads both ends of the 32 bytes.
#[test]
fn shared_secret_eq_is_subtle_constant_time() {
    let base = [0x5A_u8; SECRET_BYTES];
    assert!(secret(base) == secret(base), "equal secrets must be equal");
    for index in [0, SECRET_BYTES - 1] {
        let mut other = base;
        if let Some(byte) = other.get_mut(index) {
            *byte ^= 0x01;
        }
        assert!(secret(base) != secret(other), "byte {index} was ignored");
        assert!(secret(other) != secret(base), "byte {index} was ignored");
    }
}

/// Source: the byte-for-byte model `[u8; 32] == [u8; 32]`.
/// Proves: for 256 seeded secrets, each flipped in every one of its 256 bits,
/// the comparison equals the model, so no bit and no pair shape is missed.
#[test]
fn sim_shared_secret_eq_matches_the_byte_model_on_every_bit_flip() -> Result<(), AuthError> {
    let mut entropy = Entropy::insecure_from_seed([0x12; 32]);
    let mut draws = entropy.begin()?;
    for _ in 0..256 {
        let base = draws.array::<SECRET_BYTES>();
        assert!(secret(base) == secret(base));
        for index in 0..SECRET_BYTES {
            for turn in 0..8 {
                let mut flipped = base;
                if let Some(byte) = flipped.get_mut(index) {
                    *byte ^= 1_u8.rotate_left(turn);
                }
                assert_eq!(secret(base) == secret(flipped), base == flipped);
                assert!(
                    secret(base) != secret(flipped),
                    "bit {turn} of byte {index} was ignored"
                );
            }
        }
        let other = draws.array::<SECRET_BYTES>();
        assert_eq!(secret(base) == secret(other), base == other);
    }
    Ok(())
}

/// Source: SD-4, one seed replays one trace.
/// Proves: two streams from one seed give secrets that compare equal and two
/// seeds give secrets that do not, so the model above is reproducible.
#[test]
fn sim_shared_secret_streams_replay_by_seed() -> Result<(), AuthError> {
    let (mut first, mut second, mut third) = (
        Entropy::insecure_from_seed([7; 32]),
        Entropy::insecure_from_seed([7; 32]),
        Entropy::insecure_from_seed([8; 32]),
    );
    let (mut one, mut two, mut three) = (first.begin()?, second.begin()?, third.begin()?);
    for _ in 0..64 {
        let (left, right, other) = (
            one.array::<SECRET_BYTES>(),
            two.array::<SECRET_BYTES>(),
            three.array::<SECRET_BYTES>(),
        );
        assert!(secret(left) == secret(right));
        assert!(secret(left) != secret(other));
    }
    Ok(())
}
