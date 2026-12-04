# ADR 0102: lgwks_auth names who holds a key, and signs them in

Status: **accepted**, 2026-12-04. Refines ADR 0098.
Approved-By: AskUserQuestion 5702106a-6e15-41e2-828e-8e31e15697de/toolu_01TiwqArc4a1nzh5ujzisWNA
Director answer: "Accept ADR 0102 (Recommended)"

Stakeholders: the Director; every app that adopts `lgwks_auth` and must know who signed or who is signing in.
Concerns: a key proves nothing about a person until a trusted party names its holder; a lost key must stop
working; a sign-in must not replay; a format must be one an outside verifier can read.
Requirements: R13
Viewpoint: the adopter's journey, from a root key to a signed-in identity.
Elements and relations: the `credential`, `trust` and `sign_in` modules of `lgwks_auth`; the `cose` feature of
`lgwks_deps` (`coset`, RFC 9052); the `lgwks-auth` binary.

## Context

The Director asked how auth works for an adopter. `lgwks_auth` 0.2.0 proves that a key signed some bytes. It
cannot say whose key it is, cannot retire a lost key, and has no sign-in. ADR 0098 left that to the authority
service. The Director then ordered a complete package. This ADR moves the identity layer into the crate.

## Decision

1. A credential is a COSE_Sign1 envelope (RFC 9052) over CWT claims (RFC 8392): issuer, subject, not-before,
   expiry, issued-at, a 16-byte serial, and the holder's public key as a proof-of-possession key (RFC 8747).
2. Two levels. The root key signs an issuer's credential. An issuer's composite key signs a holder's credential.
   A verifier admits an issuer only under a root signature, so a holder cannot issue.
3. Revocation is a signed list per signer, with an expiry. A holder's credential checks only while its issuer
   has an unexpired list. A missing or stale list refuses, so a verifier that stops fetching fails closed.
   An issuer's list lives at most 31 days and the root's 366, so a withheld newer list hides a revocation
   for at most that long (RFC 5280 nextUpdate). A `Trust` refuses a list older than the one it holds; a
   restarted verifier reloads the newest list it accepted first. A root-revoked serial revokes its key under
   every serial the verifier admitted, so the root lists every serial it certified for a lost key.
4. Sign-in is a challenge and a proof. The verifier makes a challenge: an audience, a window and a 32-byte
   nonce. The holder signs it, only for the audience it names, with the key its credential names, over that
   credential's fingerprint. `Trust::sign_in` consumes the challenge, so one challenge signs in once in a
   process. The binary deletes the challenge file before it verifies, so a challenge spends once on disk.
5. The `lgwks-auth ` signing contexts belong to the envelopes; the public `sign` and `verify` refuse them.
6. Time is an argument, seconds since the epoch, so a simulation replays. The binary reads the system clock.
7. Algorithm ids are in the COSE private range until IANA assigns composite ids. A change is a format change.

## Alternatives rejected

- X.509 and CRLs. `x509-cert` is not in the tree, composite X.509 ids are still drafts, and path validation for
  composites would be hand-rolled. COSE is already approved (`coset`) and carries a sign-in proof too.
- Keep the identity layer in the authority service (ADR 0098). An adopter of the crate then has no identity.
- One level, the root signs every holder. A root signature is under 35 KiB and slow, so each sign-in would carry it.

## Consequences

A sign-in proof carries one holder credential and one composite signature, about 12 KiB. Checking it costs two
composite verifies. Login sessions after a sign-in stay with the web framework (Loco.rs). `lgwks_auth` 0.3.0
adds the modules and the binary commands. The decision reverses if a warm sign-in check passes 10 ms p99 on the
Toronto box, or an outside COSE verifier cannot read the envelope.

## Correspondence

Refines ADR 0098 (the crate) and ADR 0099 (the binary). The `cose` feature is ADR 0003's storefront.

## Verification

The `sim_identity` tests issue, revoke, expire and replay under one seed. The `sim_identity_review` tests
replay each attack an Opus adversarial review named: a spliced credential, a phished challenge, a reserved
context, unsigned padding, a posing name, a long-lived or future list, and a key under two serials. The CLI
journey test runs issue, revoke, challenge, prove and sign-in through the shipped binary.
