//! The `pqc` storefront feature alone: ML-DSA-87 signs and verifies, and
//! SHA3-256 hashes, through `lgwks_deps::storefront` with no direct edge.

use lgwks_deps::storefront::ml_dsa::{B32, MlDsa87, SigningKey};
use lgwks_deps::storefront::sha3::{Digest, Sha3_256};

fn main() {
    if !journey() {
        std::process::exit(1);
    }
}

/// A fixed seed signs a message, the key verifies it and refuses another.
fn journey() -> bool {
    let key = SigningKey::<MlDsa87>::from_seed(&B32::from([7_u8; 32]));
    let Ok(signature) = key.expanded_key().sign_deterministic(b"storefront", b"pqc") else {
        return false;
    };
    let public = key.expanded_key().verifying_key();
    let digest = Sha3_256::digest(b"storefront");
    public.verify_with_context(b"storefront", b"pqc", &signature)
        && !public.verify_with_context(b"elsewhere", b"pqc", &signature)
        && digest.len() == 32
}
