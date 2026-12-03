//! Golden bytes for this crate's own formats: the sealed message and the root
//! signature have no draft vectors, so a fixed seed pins each one by its
//! SHA3-256 digest. A change to the entropy stream, the KDF, the AEAD layout
//! or the root message fails here, and is a format change to version.

use crate::support::{Outcome, TestError, check};
use lgwks_auth::{DecapsulationKey, Entropy, RootSigningKey, open, seal};
use lgwks_deps::sha3::{Digest as _, Sha3_256};

/// SHA3-256 of the sealed message below, as hex.
const SEALED: &str = "d9284887bff294ef72d30fd50f3ef86c8a09018372309e17ef413eacc6169ce9";
/// SHA3-256 of the root signature below, as hex.
const ROOT_SIGNATURE: &str = "431d5fc4fd010509eb59378c1fb0a461a1315d329ec991a0a5e5a11052ba3c92";

/// Fails unless `bytes` hash to `pinned`, naming the digest that came.
fn pinned(what: &str, bytes: &[u8], pinned: &str) -> Outcome {
    let digest = lgwks_std::hex::encode(Sha3_256::digest(bytes));
    check(digest == pinned, || {
        format!("{what} digest is {digest}, pinned {pinned:?}")
    })
}

/// Source: the 2026-12-03 adversarial review (no fixed bytes pinned the seal
/// format). Proves: seed 0x5E sealing `golden` under `v1` gives one byte form,
/// and it still opens.
#[test]
fn the_seal_format_is_pinned() -> Outcome {
    let mut entropy = Entropy::insecure_from_seed([0x5E; 32]);
    let key = DecapsulationKey::generate(&mut entropy)?;
    let sealed = seal(&key.encapsulation_key(), b"golden", b"v1", &mut entropy)?;
    check(open(&key, &sealed, b"v1")? == b"golden", || {
        "the golden seal did not open".to_owned()
    })?;
    pinned("sealed message", &sealed, SEALED)
}

/// Source: the 2026-12-03 adversarial review and ADR 0098 decision 4. Proves:
/// seed 0x7A root-signing `golden` gives one byte form, and it verifies.
#[test]
fn the_root_signature_format_is_pinned() -> Result<(), TestError> {
    let mut entropy = Entropy::insecure_from_seed([0x7A; 32]);
    let root = RootSigningKey::generate(&mut entropy)?;
    let signature = root.sign(b"golden", b"", &mut entropy)?;
    root.verifying_key().verify(b"golden", b"", &signature)?;
    pinned("root signature", &signature.to_bytes(), ROOT_SIGNATURE)
}
