# lgwks_auth 0.2.0, lgwks_deps 9.1.1

Cut 2026-12-03. Every operation draws fresh OS entropy (ADR 0100), and P-384 uses its base-point table.

## What a consumer notices

- `Entropy::os()` rekeys from 32 fresh OS bytes at the start of every key generation, signature, encapsulation, seal and `fill`. Keep one for the life of a process: a forked child no longer replays a key, a ciphertext or a nonce.
- A restored VM snapshot is covered on Linux with a `vmgenid` device, once the kernel reseeds. macOS does not reseed on a clone.
- The bytes come from the OS generator through `lgwks_std::random`. The kernel mixes CPU RDSEED, interrupt timing and jitter. Nothing is mixed by hand.
- Breaking: `Entropy::fill` returns `Result<(), AuthError>`, and `Entropy` is no longer a `rand_core` generator.
- An OS refusal is `AuthError::Entropy`, never a fallback.
- `Entropy::insecure_from_seed` is unchanged: one seed still replays every byte, and the golden digests hold.
- Faster: a warm sign takes 2.11 ms, down from 3.70 ms, and a seal 1.79 ms, down from 2.56 ms. These are medians of 9 processes on the Toronto box. A one-shot CLI call builds the table once, about 1.4 ms.

## lgwks_auth 0.2.0 (minor, breaking before 1.0)

- Changed: OS sources rekey per operation and per `fill`. Proved by `sim_forked_twins_never_share_a_key_signature_or_seal`.

## lgwks_deps 9.1.1 (patch)

- Changed: the `pqc` feature builds `p384` with `precomputed-tables`. No crate is added. Proved by `p384_is_built_with_its_base_point_table`.
