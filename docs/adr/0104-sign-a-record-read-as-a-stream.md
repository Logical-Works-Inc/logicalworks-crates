# ADR 0104: sign and verify a record read as a stream

Status: **accepted**, 2026-12-05.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01Mqno2Xwo34BrdGHMtuPcVD
Director answer: "Accept (Recommended)"

Stakeholders: the Director; larry (`larry verify`, larry#503); every caller of `lgwks_std::sign` and `lgwks_auth`.
Concerns: peak memory of signing and verifying a large record; one construction for whole and streamed records.
Requirements: R13
Viewpoint: a caller that reads a record from a file or a socket and seals it or checks its seal.
Elements and relations: `lgwks_std::sign`, `lgwks_std::hash::Hasher`, `lgwks_auth::Prehash`, the `lgwks-auth` binary.

## Context

Both signers hash the record before they sign. `lgwks_std::sign` signs `tag || BLAKE3(record)`. The `lgwks_auth`
composite and root signers sign `SHA-512(M)` inside `M'` (draft-ietf-lamps-pq-composite-sigs-19 section 2.2). Yet
each door took the record as one `&[u8]`. Larry held a 207,334,633 byte report twice, at 448,724 KiB peak RSS, only
to verify it (#1184). The `lgwks-auth` binary read a message whole and refused one past 16 MiB.

## Decision

Both crates get one door shape: `sign_prehash` and `verify_prehash` over a streaming hasher. `lgwks_std::sign` takes
`hash::Hasher` (BLAKE3). `lgwks_auth` adds `Prehash` (SHA-512) for the composite and root keys. Both hashers are
`io::Write`, so one read tees into an ed25519 seal and a composite signature. The whole-record doors share the code,
so both give the same bytes. The `lgwks-auth` sign and verify commands stream the message file.

Each crate keeps its hash. `lgwks_auth` keeps SHA-512, because the draft binds it and CNSA 2.0 lists only SHA-384 and
SHA-512. FIPS 204 and FIPS 186-5 accept only approved hashes, so BLAKE3 there loses interop and regulated buyers.
`lgwks_std` keeps BLAKE3 where the estate holds both ends: one primitive hashes, MACs and derives keys.

## Alternatives rejected

- A raw `[u8; 64]` digest parameter in `lgwks_auth`. Any 64 bytes would pass as a hash, and a caller would need
  `sha2` from the storefront to make one.
- A second hasher type inside `lgwks_std::sign`. `hash::Hasher` already streams BLAKE3 (INV-STD-HASH-1).
- SHA3-512 in `lgwks_auth`. Same 256-bit collision strength, 0.48 GB/s against SHA-512's 1.68 GB/s here, and outside
  the draft and CNSA 2.0. ML-DSA and SLH-DSA already run on SHAKE256, so the Keccak family is in the signature.
- SHA-256, the fastest approved hash here at 2.95 GB/s. Its 128-bit collision strength is below Level 5.
- Dropping BLAKE3. On all cores it hashes 22.49 GB/s, 13 times SHA-512, and every stored estate digest is BLAKE3.

## Consequences

Measured on an Apple M-series Mac with the locked crates, 256 MiB, best of 7: BLAKE3 2.03 GB/s on one thread and
22.49 GB/s on all cores, SHA-256 2.95, SHA-512 1.68, SHA3-512 0.48. Peak RSS of `lgwks-auth verify` is 2.7 MB at
16 MiB and 2.75 MB at 207 MB. The binary has no message size bound.
The decision reverses if a signer ever needs the message itself rather than its hash, as pure ML-DSA does.

## Correspondence

ADR 0098 (the composite construction) and ADR 0102 (reserved contexts) are unchanged: the prehash doors refuse a
reserved context as the whole-message doors do.

## Verification

`a_streamed_digest_seals_byte_for_byte_as_the_whole_record`, `sim_a_prehashed_message_signs_byte_for_byte_as_the_whole`,
`sim_one_read_feeds_an_ed25519_seal_and_a_composite_signature` and
`sim_cli_streams_a_message_past_the_old_bound_and_signs_as_the_library` (INV-STD-SIGN-1, INV-AUTH-15).
