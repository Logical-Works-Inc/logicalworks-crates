# lgwks_auth

Post-quantum signatures, key establishment and sealing at NIST Level 5. The
bytes match the IETF LAMPS composite drafts. Each construction pairs a lattice
algorithm with P-384, so a forger or a reader must break both.

```rust
fn main() -> Result<(), lgwks_auth::AuthError> {
    let mut entropy = lgwks_auth::Entropy::os()?;
    let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    let signature = key.sign(b"invoice 42", b"billing", &mut entropy)?;
    key.verifying_key().verify(b"invoice 42", b"billing", &signature)?;
    Ok(())
}
```

## What it holds

| Need | Type | Construction |
|---|---|---|
| Sign | `SigningKey` | ML-DSA-87 + ECDSA-P384, draft-ietf-lamps-pq-composite-sigs-19 |
| Sign a root of trust | `RootSigningKey` | the above + SLH-DSA-SHAKE-256s |
| Agree a secret | `DecapsulationKey` | ML-KEM-1024 + ECDH-P384, draft-ietf-lamps-pq-composite-kem-23 |
| Encrypt to a key | `seal`, `open` | the KEM + SP 800-56C KDF + AES-256-GCM |

All randomness comes from one `Entropy`. In production, `Entropy::os()` takes 32
fresh OS bytes at the start of every operation and `fill`, so a forked child never
replays (ADR 0100). A VM snapshot is covered on Linux with `vmgenid`, not on macOS.
`Entropy::insecure_from_seed` seeds it in a sim, and one seed replays every key and
signature byte for byte.

## Command line

`cargo install lgwks_auth` installs `lgwks-auth`, which runs every operation on
files of the crate's own bytes (ADR 0099). A secret file is created new, mode
0600 on Unix, and never overwritten. Exit 0 is success, 1 a check that did not
verify, and 2 any other refusal.

```sh
lgwks-auth keygen sign alice
lgwks-auth sign alice.secret billing invoice.pdf invoice.sig
lgwks-auth verify alice.public billing invoice.pdf invoice.sig
```

## Why Level 5

RSA and elliptic curves are not broken today. Estimates of the quantum cost to
break them fell sharply in 2026, and NIST IR 8547 deprecates them after 2030.
Level 5 and two kinds of math keep a signature safe if one family falls. ADR
0098 holds the research and the rejected options.

## Engines

The engines come through the `pqc` feature of `lgwks_deps`. This crate declares
no third-party edge.

## Publisher

Logical Works Incorporated publishes `lgwks_auth` as one of seven independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_bot`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth` and `drishti`.
[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to use each one and when to skip it.
