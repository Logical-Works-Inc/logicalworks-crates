# ADR 0109: lgwks_std::hash derives keys, keys a stream, and wipes the key it holds

Status: **accepted**, 2026-12-07.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01SJ97MAVEMTciPkH9QF52Kz
Director answer: "Accept (Recommended)"

Stakeholders: the Director; moo (ADR 037, moo#346: per-event seal keys); larry (#479: domain separation).
Concerns: a derived key that is never copied, printed or left in memory; one BLAKE3 owner for every mode.
Requirements: R10
Viewpoint: a store that seals each event under a key derived from a long-lived seed.
Elements and relations: `lgwks_std::hash::{derive_key, Key, Hasher::new_keyed, Hasher::new_derive_key, keyed}`;
`crates/lgwks-std/src/hash.rs`; `blake3` feature `zeroize`; epic #987.

## Context

`hash` had `blake3`, `keyed` and an unkeyed `Hasher`. It had no derive-key mode and no keyed or derive-key stream. No type
wiped a key. The moo store derived its seal key as a keyed PRF over a context and took `zeroize` directly. The larry
gateway framed a domain tag as the first part (#1213, #1176). `keyed` built a BLAKE3 hasher internally and never wiped its copy of the key.

## Frontier

- BLAKE3 asks for a context string that is hardcoded, globally unique and specific to one application. No library
  enforces it.
- libsodium `crypto_kdf` takes an exactly 8-byte context (libsodium#944) and wipes only through `sodium_memzero`.
- Go's `hkdf` cannot wipe: Go has no destructor. In Rust, RustCrypto `zeroize` is the standard.

## Decision

- `derive_key(context: &'static str, material) -> Key`: BLAKE3 derive-key mode. A literal context is a type rule.
- `Key`: 32 bytes, `ZeroizeOnDrop`, no `Copy`, `Display` or `Ord`; `Debug` prints `Key(..)`; equality is
  constant-time; `expose()` is the one read. `Key::from_bytes(&mut [u8; 32])` wipes its source.
- `Hasher::new_keyed(&[u8; 32])` and `Hasher::new_derive_key(&'static str)`; a derive-key stream ends in
  `Hasher::finalize_key() -> Key`, never a `Digest`. Those two streams wipe their engine state on drop (blake3
  `zeroize`); a `Hasher::new()` content stream holds no secret and skips the wipe.
- One-shot `keyed` and `derive_key` run on blake3's one-shot path; `derive_key` wipes its output's source. The engine's
  stack copies are not wiped, and the docs say so.
- A move copies bytes the language cannot wipe: the docs say to keep a `Key` in one place for its life.
- Revised 2026-12-07. The first decision wiped every hasher; measured, that broke its own 1% limit.
  Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01WXCRhFNqZJMtPzKheUbq9i.
  Director answer: "Accept (Recommended)".

## Alternatives rejected

- `derive_key` returning `Digest`, as #1213 asked. `Digest` is `Copy`, ordered in variable time and printed as hex.

## Consequences

`hash` gains a direct `zeroize` 1.9 edge, already in the lock through `ed25519-dalek`: one more crate for a build with
`hash` and not `sign`, registered as its own `contract/APPROVED.toml` row owned by `lgwks_std`.

Measured on the build Mac, median of 31 rounds, keyed hash at 64 B / 1 KiB / 64 KiB. One-shot: 51 ns / 800 ns /
28.2 µs. A wiped stream: 128 ns / 870 ns / 28.3-28.6 µs. The same stream unwiped: 58 ns / 800 ns / 28.2 µs.

The wipe is a flat ~70 ns, so wiping every hasher (the first decision) cost +8.7% at 1 KiB and +150% at 64 B. Content hashing and the
one-shots now pay 0. The decision reverses if a keyed or derive-key stream of 64 KiB or more pays more than 1%.

## Correspondence

Keeps INV-HASH-DETERMINISTIC and `Digest`'s constant-time equality. moo and larry drop their stand-ins on upgrade.

## Verification

`crates/lgwks-std/tests/it/sim_hash/sim_derive_key.rs`: `keyed_and_derive_key_match_the_blake3_vectors` (the BLAKE3
team's vectors at 0, 1, 1,023, 1,024, 1,025 and 31,744 bytes), `sim_hash_streams_match_the_vectors_at_every_split`,
`a_key_never_prints_its_bytes`, `taking_key_bytes_wipes_their_source`, `sim_hash_keys_differ_per_context_material_and_byte`.
