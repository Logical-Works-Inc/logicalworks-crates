# lgwks_auth 0.1.0, lgwks_deps 9.1.0

Cut 2026-12-03. Auth gets its own crate (ADR 0098). `lgwks_auth` holds the post-quantum core of secure-authority at NIST Level 5. 1Password, Entra and OIDC stay in secure-authority.

## What a consumer notices

- `lgwks_auth::SigningKey` signs with ML-DSA-87 and ECDSA-P384 together. A forgery needs a break of both. Bytes match draft-ietf-lamps-pq-composite-sigs-19.
- `lgwks_auth::DecapsulationKey` agrees a secret with ML-KEM-1024 and ECDH-P384 together. Bytes match draft-ietf-lamps-pq-composite-kem-23.
- `lgwks_auth::seal` and `open` encrypt to a public key: the composite KEM, a SHA3-256 KDF, then AES-256-GCM. A plaintext past 16 MiB is refused.
- `lgwks_auth::RootSigningKey` adds SLH-DSA-SHAKE-256s. A root signature needs all three parts, so a lattice break alone forges nothing.
- One `Entropy` stream drives every draw. `Entropy::os()` in production. `Entropy::from_seed` in a sim, where one seed replays every byte.
- RSA and elliptic curves are not broken today. The crate keeps P-384 inside each composite, so it is no weaker than classical crypto if a lattice result lands.

## lgwks_auth 0.1.0 (new)

- Added: the crate. Its draft vectors are `composite_kem_decaps_matches_the_draft_vector` and `composite_signature_verifies_the_draft_vector`. Its tamper sims are `sim_every_tampered_signature_is_refused`, `sim_sealed_round_trips_and_every_tamper_is_refused` and `sim_a_root_signature_needs_all_three_parts`.

## lgwks_deps 9.1.0 (minor)

- Added: the `pqc` feature, off by default. It brings ml-kem, ml-dsa, slh-dsa, p384, aes-gcm, sha2, sha3, shake and zeroize: 79 crates over the 25-crate base and about 2.4 s of cold build.
