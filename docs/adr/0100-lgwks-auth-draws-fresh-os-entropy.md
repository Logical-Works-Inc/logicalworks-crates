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

1. Every key generation, signature and encapsulation starts with `Entropy::refresh`. An OS stream drops its state
   and rekeys from 32 fresh bytes of `lgwks_std::random`, so no state of ours lives from one operation to the next.
2. The source is the OS generator through the estate's one `getrandom` owner. The kernel mixes RDSEED, interrupt
   timing and jitter, reseeds itself, and on Linux reseeds on a VM clone through `vmgenid`.
3. An OS refusal is `AuthError::Entropy`. Nothing falls back to a clock, a counter or a userspace generator.
4. `Entropy::insecure_from_seed` never reads the OS and ignores `refresh`, so a seed still replays every byte.

## Alternatives rejected

- `getrandom` 0.4 `SysRng`: a second `getrandom` beside the one `lgwks_std` owns, and the engines take an
  infallible generator, so an OS failure mid-draw would need a panic.
- `rand`'s `ThreadRng`: rand 0.9 removed its fork protection.
- A userspace CPU generator crate and our own repetition test: the kernel already mixes and health-tests those
  sources, so ours would be hand-rolled duplication.

## Consequences

Each operation makes one more OS read, about a microsecond against 12.6 ms for a signature. The decision reverses if
that read adds over 5% to the sign or seal p99. Within one operation the SHAKE256 stream and its ratchet stay.

## Correspondence

Refines ADR 0098 (the entropy stream of decision 5). Follows INV-RANDOM-1 (one OS source).

## Verification

`an_os_stream_copied_mid_life_diverges_after_refresh` copies an OS stream as a fork does and proves the copies
diverge. `a_seeded_stream_ignores_refresh` and the golden digests prove a seed still replays.
