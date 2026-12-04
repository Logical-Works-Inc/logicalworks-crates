---
name: lgwks-auth
description: Use when code signs, verifies, seals or encrypts data, names who holds a key, revokes a key, or signs a user or service in. Routes each need to the one lgwks_auth type and lists the rules a first integration breaks.
---

# Signing, sealing and sign-in

`lgwks_auth` is the one owner of keys, signatures, sealing and identity in the estate (ADR 0098).
Do not add `ed25519-dalek`, `ring`, `rsa`, `jsonwebtoken` or an X.509 crate beside it.
`lgwks_std::sign` is Ed25519 only. Use it for no new data that must outlive 2030 (NIST IR 8547).

## Pick the type

| You need | Use | Read |
|---|---|---|
| Sign and verify bytes | `SigningKey`, `VerifyingKey` | `crates/lgwks-auth/README.md` |
| A root of trust that signs issuers | `RootSigningKey` | `crates/lgwks-auth/src/root.rs` |
| Encrypt to a holder of a key | `seal`, `open` | `crates/lgwks-auth/src/seal.rs` |
| Agree a shared secret | `DecapsulationKey`, `EncapsulationKey` | `crates/lgwks-auth/src/kem.rs` |
| Say who holds a key | `Issuer::issue`, `Credential` | `docs/adr/0102-lgwks-auth-names-who-holds-a-key.md` |
| Revoke a key, check a credential | `Revocations`, `Trust::check` | `crates/lgwks-auth/src/trust.rs` |
| Sign a user or service in | `Challenge`, `Proof`, `Trust::sign_in` | `crates/lgwks-auth/src/sign_in.rs` |
| Do any of it from a shell | `lgwks-auth` | `cargo install lgwks_auth`, then `lgwks-auth help` |

The doc of `Trust::sign_in` holds the whole flow as one tested program: root, issuer, lists, credential, challenge, proof.

## Install

```sh
cargo add lgwks_auth
cargo install lgwks_auth
```
It pulls its engines through the `pqc` and `cose` features of `lgwks_deps`. Do not add `ml-dsa`, `ml-kem`, `p384` or `coset` yourself.

## Rules that save a rewrite

- **One `Entropy` per operation chain.** Production takes `Entropy::os()`. A test or sim takes `Entropy::insecure_from_seed`, and one seed replays every byte (INV-AUTH-5).
- **A context is a domain tag.** Pass the same context to `sign` and `verify`. A context that starts with `lgwks-auth ` is reserved and refused (INV-AUTH-13).
- **Time is an argument in Unix seconds.** Pass your clock's `now` to `check`, `update` and `sign_in`. Never read the wall clock in a decision you test.
- **Lists expire and fail closed.** An issuer's list lives at most 31 days and the root's 366. A verifier with no list, or a stale one, refuses every credential. Publish the next list before the old one expires (INV-AUTH-14).
- **Keep the newest accepted list.** Store it in your database, and load it into `Trust` first after a restart. `lgwks_auth` refuses an older list, so a restart cannot roll an `lgwks_auth` revocation back.
- **A challenge is spent once.** `Trust::sign_in` takes the `Challenge` by value. Store the challenge server side and drop it on the first answer.
- **Sign-in ends at the identity.** The session cookie or token after it belongs to your web framework, which is Loco.rs in the estate.
- **The root key stays offline.** It signs issuers only. An issuer key signs holders. A holder key never issues (INV-AUTH-11).
- **Sizes are large.** A composite signature is about 4.7 KiB, and a sign-in proof is about 12 KiB. Size a header or a column for it.
- **Algorithm ids are private-use** until IANA assigns them. Pin the crate's minor version for wire stability.

## Prove it

```sh
cargo nextest run --locked -p lgwks_auth
cargo run --locked -p lgwks_deps --bin published-consumer
```
The second builds the README program against the version on crates.io, as a stranger does.

## What is promised

Every item `crates/lgwks-auth/src/lib.rs` re-exports, and the `lgwks-auth` command's exit codes: 0 success, 1 a check that did not verify, 2 any other refusal.
`crates/lgwks-auth/INVARIANTS.md` lists each rule and the test that holds it.
