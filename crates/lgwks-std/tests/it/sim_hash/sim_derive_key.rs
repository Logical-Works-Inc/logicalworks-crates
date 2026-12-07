//! Key derivation, keyed streams and the wiped key, against the BLAKE3 team's
//! published vectors (`test_vectors/test_vectors.json` in BLAKE3-team/BLAKE3,
//! #1213, #1176, ADR 0109).
//!
//! Each vector's input is `len` bytes counting 0..=250 and repeating, its key
//! and context are the two strings the file names, and its expected outputs are
//! the first 32 bytes of the file's `keyed_hash` and `derive_key` fields. The
//! lengths take in the empty input, one byte, both sides of one 1,024-byte
//! chunk, and a 31-chunk tree.

use super::{below, next_byte, next_bytes, seeded_chunks, seeded_stream};
use crate::seeded_sweep::SWEEP_SEEDS;
use lgwks_std::hash::{Digest, Hasher, Key, derive_key, keyed};

/// The vectors' key: 32 ASCII bytes.
const VECTOR_KEY: &[u8; 32] = b"whats the Elvish word for friend";

/// The vectors' derive-key context.
const VECTOR_CONTEXT: &str = "BLAKE3 2019-12-27 16:29:52 test vectors context";

/// `(input length, keyed_hash, derive_key)`, each output its first 32 bytes.
const VECTORS: [(usize, &str, &str); 6] = [
    (
        0,
        "92b2b75604ed3c761f9d6f62392c8a9227ad0ea3f09573e783f1498a4ed60d26",
        "2cc39783c223154fea8dfb7c1b1660f2ac2dcbd1c1de8277b0b0dd39b7e50d7d",
    ),
    (
        1,
        "6d7878dfff2f485635d39013278ae14f1454b8c0a3a2d34bc1ab38228a80c95b",
        "b3e2e340a117a499c6cf2398a19ee0d29cca2bb7404c73063382693bf66cb06c",
    ),
    (
        1_023,
        "c951ecdf03288d0fcc96ee3413563d8a6d3589547f2c2fb36d9786470f1b9d6e",
        "74a16c1c3d44368a86e1ca6df64be6a2f64cce8f09220787450722d85725dea5",
    ),
    (
        1_024,
        "75c46f6f3d9eb4f55ecaaee480db732e6c2105546f1e675003687c31719c7ba4",
        "7356cd7720d5b66b6d0697eb3177d9f8d73a4a5c5e968896eb6a689684302706",
    ),
    (
        1_025,
        "357dc55de0c7e382c900fd6e320acc04146be01db6a8ce7210b7189bd664ea69",
        "effaa245f065fbf82ac186839a249707c3bddf6d3fdda22d1b95a3c970379bcb",
    ),
    (
        31_744,
        "efa53b389ab67c593dba624d898d0f7353ab99e4ac9d42302ee64cbf9939a419",
        "39772aef80e0ebe60596361e45b061e8f417429d529171b6764468c22928e28e",
    ),
];

/// The vectors' input: `len` bytes counting 0..=250 and starting over.
fn vector_input(len: usize) -> Vec<u8> {
    let mut input = Vec::with_capacity(len);
    let mut byte = 0_u8;
    for _ in 0..len {
        input.push(byte);
        byte = if byte >= 250 {
            0
        } else {
            byte.saturating_add(1)
        };
    }
    input
}

/// A key's bytes as hex, read through the one accessor.
fn key_hex(key: &Key) -> String {
    Digest::from_bytes(*key.expose()).to_hex()
}

#[test]
/// `keyed` and `derive_key` give the published bytes at every vector length.
fn keyed_and_derive_key_match_the_blake3_vectors() {
    for (len, want_keyed, want_derived) in VECTORS {
        let input = vector_input(len);
        assert_eq!(
            keyed(VECTOR_KEY, &input).to_hex(),
            want_keyed,
            "keyed, {len} bytes"
        );
        assert_eq!(
            key_hex(&derive_key(VECTOR_CONTEXT, &input)),
            want_derived,
            "derive_key, {len} bytes"
        );
    }
}

#[test]
/// A keyed or derive-key stream gives the published bytes at every seeded split
/// of every vector input, so each stream is the same mode as its one-shot.
fn sim_hash_streams_match_the_vectors_at_every_split() {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        for (len, want_keyed, want_derived) in VECTORS {
            let input = vector_input(len);
            let chunks = seeded_chunks(&mut state, &input);
            let mut keyed_stream = Hasher::new_keyed(VECTOR_KEY);
            let mut derive_stream = Hasher::new_derive_key(VECTOR_CONTEXT);
            for chunk in &chunks {
                keyed_stream.update(chunk);
                derive_stream.update(chunk);
            }
            let splits = chunks.len();
            assert_eq!(
                keyed_stream.finalize().to_hex(),
                want_keyed,
                "seed {seed}: {splits} chunks"
            );
            assert_eq!(
                key_hex(&derive_stream.finalize_key()),
                want_derived,
                "seed {seed}: {splits} chunks"
            );
        }
    }
}

#[test]
/// A key's `Debug` names the type and never a byte of the key.
fn a_key_never_prints_its_bytes() {
    for (len, _, want_derived) in VECTORS {
        let key = derive_key(VECTOR_CONTEXT, &vector_input(len));
        assert_eq!(format!("{key:?}"), "Key(..)");
        assert_eq!(format!("{key:#?}"), "Key(..)");
        assert!(
            !format!("{key:?}{key:#?}").contains(want_derived),
            "{len} bytes"
        );
    }
}

#[test]
/// `from_bytes` leaves zeroes where its source was; the key keeps the bytes.
fn taking_key_bytes_wipes_their_source() {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let mut source = [0_u8; 32];
        for slot in &mut source {
            *slot = next_byte(&mut state);
        }
        let kept = source;
        let key = Key::from_bytes(&mut source);
        assert_eq!(source, [0_u8; 32], "seed {seed}: the source is wiped");
        assert_eq!(key.expose(), &kept, "seed {seed}: the key holds the bytes");
    }
}

#[test]
/// Equality sees each byte of a key, and a key derives apart per context and
/// per material: a flipped material bit or another context is another key.
fn sim_hash_keys_differ_per_context_material_and_byte() {
    for seed in SWEEP_SEEDS {
        let mut state = seeded_stream(seed);
        let len = below(&mut state, 64).saturating_add(1);
        let material = next_bytes(&mut state, len);
        let key = derive_key(VECTOR_CONTEXT, &material);
        assert!(
            key == derive_key(VECTOR_CONTEXT, &material),
            "seed {seed}: derivation is stable"
        );
        assert!(
            key != derive_key("lgwks_std sim 2026-12-07 another context", &material),
            "seed {seed}: the context separates keys"
        );
        let mut flipped = material;
        let at = below(&mut state, len);
        if let Some(byte) = flipped.get_mut(at) {
            *byte ^= 0x01;
        }
        assert!(
            key != derive_key(VECTOR_CONTEXT, &flipped),
            "seed {seed}: byte {at}"
        );
        for position in 0..32 {
            let mut bytes = *key.expose();
            if let Some(byte) = bytes.get_mut(position) {
                *byte ^= 0x80;
            }
            assert!(
                key != Key::from_bytes(&mut bytes),
                "seed {seed}: key byte {position}"
            );
        }
    }
}
