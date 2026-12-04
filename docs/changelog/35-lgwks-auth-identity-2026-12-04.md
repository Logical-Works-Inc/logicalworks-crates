# lgwks_auth 0.3.0

Cut 2026-12-04. The crate now names who holds a key, revokes it, and signs a holder in (ADR 0102).

## What a consumer notices

- `RootSigningKey::certify` names an issuer. `Issuer::issue` names a holder and their public key.
- A credential is a COSE_Sign1 envelope over CWT claims (RFC 9052, RFC 8392). The key rides as a
  proof-of-possession key (RFC 8747).
- `RootSigningKey::revoke` and `Issuer::revoke` sign a revocation list with an expiry.
- `Trust` holds one root key, the admitted issuers and the newest list from each signer.
- `Trust::check` returns an `Identity`. It refuses a revoked serial, an expired window, an unknown issuer or a
  stale list. A missing list refuses too, so a verifier that stops fetching fails closed.
- `Challenge`, `Proof` and `Trust::sign_in` sign a holder in. The challenge is spent on use. A holder
  signs only a challenge for the audience it names, inside its window.
- A list lives at most 31 days (an issuer's) or 366 (the root's). `Trust::update` takes `now` and refuses
  a list that starts more than five minutes ahead of it.
- `lgwks-auth` gains `certify`, `issue`, `revoke`, `root-revoke`, `inspect`, `listed`, `check`, `challenge`, `prove`
  and `sign-in`. A credential that does not check out exits 1.
- New `AuthError` variants: `Window`, `Revoked`, `UnknownIssuer`, `StaleRevocations`, `Rollback`, `Mismatch`,
  `ReservedContext`. The enum is `#[non_exhaustive]`, so no match breaks.

## lgwks_auth 0.3.0 (minor)

- Added: the identity layer. Proved by `sim_a_revoked_or_expired_credential_never_signs_in`,
  `sim_a_holder_cannot_issue_and_a_flipped_byte_refuses`, `sim_revocations_fail_closed_and_never_roll_back`,
  `sim_one_seed_replays_one_sign_in`, `sim_a_spliced_phished_or_padded_sign_in_refuses`,
  `sim_lists_are_short_lived_and_revoke_the_key` and `sim_cli_identity_certifies_issues_signs_in_and_revokes`.
- Changed: `sign`, `verify`, `RootSigningKey::sign` and `RootVerifyingKey::verify` refuse a context that
  starts `lgwks-auth `, which the envelopes sign under. A caller on such a context moves to another.
- Changed: the crate selects the `cose` feature of `lgwks_deps`. No crate is added to the register.
