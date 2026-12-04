# lgwks_auth 0.2.0

Cut 2026-12-03. Every operation draws fresh OS entropy (ADR 0100).

## What a consumer notices

- `Entropy::os()` rekeys from 32 fresh OS bytes at the start of every key generation, signature, encapsulation, seal and `fill`. Keep one for the life of a process: a forked child no longer replays a key, a ciphertext or a nonce.
- A restored VM snapshot is covered on Linux with a `vmgenid` device, once the kernel reseeds. macOS does not reseed on a clone.
- The bytes come from the OS generator through `lgwks_std::random`. The kernel mixes CPU RDSEED, interrupt timing and jitter. Nothing is mixed by hand.
- Breaking: `Entropy::fill` returns `Result<(), AuthError>`, and `Entropy` is no longer a `rand_core` generator.
- An OS refusal is `AuthError::Entropy`, never a fallback.
- `Entropy::insecure_from_seed` is unchanged: one seed still replays every byte, and the golden digests hold.
- Cost: below noise. CLI sign p99 went from 58.2 ms (0.1.0) to 49.4 ms over 300 interleaved runs.

## lgwks_auth 0.2.0 (minor, breaking before 1.0)

- Changed: OS sources rekey per operation and per `fill`. Proved by `sim_forked_twins_never_share_a_key_signature_or_seal`.
