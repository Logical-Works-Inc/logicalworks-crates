# ADR 0098: lgwks_auth, the Level 5 post-quantum crate

Status: **accepted**, 2026-12-03. Closes #1197.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_01XxLBFiagxL3DiJDPgKLVCh
Director answer: "Accept ADR 0098 (Recommended)"

Stakeholders: the Director; every app on the crates that signs, seals or names an identity; the authority service,
which keeps sign-in, vault and directory work and takes its cryptography from this crate.
Concerns: Ed25519, P-256 and RSA are deprecated after 2030 (NIST IR 8547, final 2026-10-27); a lattice break must
not forge a root; one entropy source; a published crate cannot take a name back.
Requirements: R13
Viewpoint: the cryptographic-construction viewpoint, one construction per wire format, each pinned to its standard.
Elements and relations: the `lgwks_auth` crate; the `pqc` storefront feature of `lgwks_deps` and its edges
(`ml-kem`, `ml-dsa`, `slh-dsa`, `p384`, `aes-gcm`, `sha2`, `sha3`, `shake`); `lgwks_std::random`, the seed source.

## Context

Research on 2026-12-03 found no break of RSA or elliptic curves: the late-November claim has no evidence, and the
US agencies said so on 2026-12-02. The cost estimates did fall. ECDLP-256 needs about 1,200 logical qubits (arXiv
2603.28846), and RSA-2048 about 23,000 cat qubits for 3.14 days (arXiv 2610.37839). Anthropic's 2026-11-30 quantum
algorithm for Module-LWE is quasi-polynomial and not practical. Its reviewers advise the highest parameter sets
and hybrids of different mathematics.

## Decision

1. A new crate, `lgwks_auth`, owns post-quantum cryptography for the crates. Its third-party engines come only through
   the `pqc` storefront feature of `lgwks_deps` (AGENTS.md rule 3).
2. Signatures are composite ML-DSA-87 + ECDSA-P384-SHA512, byte-exact to draft-ietf-lamps-pq-composite-sigs-19.
3. Key establishment is composite ML-KEM-1024 + ECDH-P384-SHA3-256, byte-exact to
   draft-ietf-lamps-pq-composite-kem-23. A sealed message adds an SP 800-56C one-step SHA3-256 KDF and AES-256-GCM.
4. Defense in depth: a root key adds SLH-DSA-SHAKE-256s (FIPS 205, hash-based) as a third signature, and a root
   signature verifies only when all three do. Each signature is hedged with fresh entropy.
5. All randomness is one SHAKE256 stream seeded from `lgwks_std::random`, or from a seed in a simulation.
6. Level 3 and below have no constructor. Nothing is kept from the secure-authority v1 formats.
7. `lgwks_auth` 0.1.0 publishes to crates.io on its first merge.

## Alternatives rejected

- **Add the engines to `lgwks_std::sign`.** `lgwks_std` cannot route through `lgwks_deps` (a cycle), and every
  `lgwks_std` user would compile 79 more crates.
- **Keep the Level 3 defaults (ML-KEM-768, ML-DSA-65).** Below what the lattice reviewers and CNSA 2.0 advise.
- **X-Wing (X25519 + ML-KEM-768).** Fixed at Level 3.

## Consequences

- A sealed message carries 1,665 bytes of KEM ciphertext, a signature is about 4.7 KB and a root signature about
  34 KB.
- SLH-DSA is a release candidate (0.2.0-rc.5); its edge is pinned exactly.
- The measurement that reverses decision 2 or 3: sign or open p99 past the budget of a real caller.

## Correspondence

Refines ADR 0003 (one storefront, default-off groups). Gap #1197.

## Verification

`tests/it/kat_composite.rs` decapsulates and verifies the drafts' own test vectors. The `sim_*` suites tamper with
every field under thousands of seeds.
