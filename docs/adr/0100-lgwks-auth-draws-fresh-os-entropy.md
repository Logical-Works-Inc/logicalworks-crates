# ADR 0100: lgwks_auth draws fresh OS entropy for every operation

Status: **accepted**, 2026-12-03. Refines ADR 0098.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_0135yqvw6QGtLjaHuoc4ge7U
Director answer: "Accept ADR 0100 (Recommended)"

Stakeholders: the Director; every service that keeps one `Entropy` for its life; an operator who forks a worker or
restores a VM snapshot.
Concerns: a copied random state replays keys and nonces; bias and a weak source must not decide a key; one owner per
dependency (INV-RANDOM-1).
Requirements: R13
Viewpoint: the data-flow viewpoint, from the OS generator to each draw of an operation.
Elements and relations: `crates/lgwks-auth/src/entropy.rs` (`Entropy`, `refresh`), its callers in `sign.rs` and
`kem.rs`, and `lgwks_std::random`, the one reader of the OS generator.

## Context

`Entropy::os()` read 32 OS bytes once and stretched them with SHAKE256 for the life of the stream. A `fork()` or a
restored VM snapshot copies that state. Both copies then draw the same bytes: in `seal`, the same ML-KEM ciphertext,
so one AES-GCM key and nonce seal two messages. Nothing enforced the doc's "one per request". The Director set
Cloudflare's LavaRand as the bar, and asked for a dependency, not hand-rolled mixing.

## Decision

1. Every key generation, signature, encapsulation and public `Entropy::fill` starts with `Entropy::begin`. An OS
   source drops its state and rekeys from 32 fresh bytes of `lgwks_std::random`, so no state of ours lives from one
   operation to the next.
2. `Entropy` is not a `rand_core` generator. Only the crate-private `Draws` that `begin` returns is one, so no
   engine draw can skip the rekey (adversarial review, 2026-12-03).
3. The source is the OS generator through the estate's one `getrandom` owner. The kernel mixes RDSEED, interrupt
   timing and jitter and reseeds itself. A VM snapshot is covered only on Linux with a `vmgenid` device, after its
   notification lands; macOS does not reseed on a clone.
4. An OS refusal is `AuthError::Entropy`. Nothing falls back to a clock, a counter or a userspace generator.
5. `Entropy::insecure_from_seed` never reads the OS and ignores `begin`, so a seed still replays every byte.

## Alternatives rejected

- `getrandom` 0.4 `SysRng`: a second `getrandom` beside the one `lgwks_std` owns, and the engines take an
  infallible generator, so an OS failure mid-draw would need a panic.
- `rand`'s `ThreadRng`: rand 0.9 removed its fork protection.
- A userspace CPU generator crate and our own repetition test: the kernel already mixes and health-tests those
  sources, so ours would be hand-rolled duplication.

## Consequences

Each operation makes one more OS read. Measured on the Toronto box, 300 interleaved CLI signs each: 0.1.0 p50 33.4,
p95 47.2, p99 58.2 ms; this change p50 32.4, p95 42.8, p99 49.4 ms. A 4 KiB seal, the same way: 0.1.0 p50 26.0,
p99 31.5 ms; this change p50 25.3, p99 32.9 ms (+4.5%, inside the 5% line and within run noise). The decision
reverses if that read adds over 5% to the sign or seal p99. `Entropy::fill` now returns a `Result`, a breaking change.
No test reaches the OS-refusal path: `lgwks_std::random` has no seam to inject one from outside its crate, so the
typed `AuthError::Entropy` there is held by the code's `?` alone.

What stays open: a VM snapshot taken inside one operation restores two copies of its stream. Two clones of one
`encapsulate` then hold one shared secret, and no generator design can prevent that.

## Correspondence

Refines ADR 0098 (the entropy stream of decision 5). Follows INV-RANDOM-1 (one OS source).

## Verification

`sim_forked_twins_never_share_a_key_signature_or_seal` copies an OS source as a fork does and runs composite and KEM
key generation, signing, encapsulation, sealing and `fill` on both copies; a `begin` that skips the rekey fails it.
A removed `begin` does not compile, since only `begin` makes the `Draws` every engine needs; that covers the root
key too. `an_os_stream_copied_mid_life_diverges_after_refresh` holds the rekey itself. `a_seeded_stream_ignores_refresh` and the golden digests prove a seed still replays.
