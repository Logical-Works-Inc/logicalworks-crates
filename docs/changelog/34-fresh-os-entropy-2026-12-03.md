# lgwks_auth 0.2.0

Cut 2026-12-03. Every operation draws fresh OS entropy (ADR 0100).

## What a consumer notices

- `Entropy::os()` now rekeys from 32 fresh OS bytes at the start of every key generation, signature, encapsulation and seal. Keep one for the life of a process. A `fork()` or a restored VM snapshot no longer replays a key, a ciphertext or an AES-GCM nonce.
- The bytes come from the OS generator through `lgwks_std::random`. The kernel mixes CPU RDSEED, interrupt timing and jitter. Nothing is mixed by hand.
- An OS refusal is `AuthError::Entropy`, never a fallback.
- `Entropy::insecure_from_seed` is unchanged: one seed still replays every byte, and the golden digests hold.

## lgwks_auth 0.2.0 (minor)

- Changed: `Entropy::os()` streams rekey from the OS per operation. Proved by `an_os_stream_copied_mid_life_diverges_after_refresh` and `a_seeded_stream_ignores_refresh`.
