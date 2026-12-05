# lgwks_auth invariants

The rules of `lgwks_auth`, one short line each: rule · why · enforced by. They are part of the register
[`INVARIANTS.md`](../../INVARIANTS.md) opens, and ADR 0098 holds the reasoning.

- **INV-AUTH-1** `lgwks_auth` composites match the IETF LAMPS drafts byte for byte. · why: ADR 0098 · enforced by: `composite_kem_decaps_matches_the_draft_vector`, `composite_signature_verifies_the_draft_vector`
- **INV-AUTH-2** A composite signature verifies only when both parts verify, under its exact key, message and context. · why: ADR 0098 · enforced by: `sim_every_tampered_signature_is_refused`
- **INV-AUTH-3** A sealed message opens only for its recipient and its associated data; any changed byte refuses. · why: ADR 0098 · enforced by: `sim_sealed_round_trips_and_every_tamper_is_refused`
- **INV-AUTH-4** A root signature needs its composite and SLH-DSA parts, and no part splices into another. · why: ADR 0098 · enforced by: `sim_a_root_signature_needs_all_three_parts`
- **INV-AUTH-5** One `Entropy` seed replays every `lgwks_auth` key, signature and seal byte for byte. · why: SD-4 · enforced by: `sim_one_seed_replays_one_signature`, `sim_one_seed_replays_one_sealed_message`
- **INV-AUTH-6** The seal and root-signature formats are pinned by fixed-seed digests; a change is a format change. · why: review 2026-12-03 · enforced by: `the_seal_format_is_pinned`, `the_root_signature_format_is_pinned`
- **INV-AUTH-8** An OS `Entropy` rekeys from fresh OS bytes at every operation and `fill`, so a forked copy never replays. · why: ADR 0100 · enforced by: `sim_forked_twins_never_share_a_key_signature_or_seal`, `an_os_stream_copied_mid_life_diverges_after_refresh`, `a_seeded_stream_ignores_refresh`
- **INV-AUTH-7** `lgwks-auth` refuses a seed for keygen, seal, encap and random, and never overwrites a file. · why: ADR 0099 · enforced by: `cli_refuses_a_seed_for_secrets_and_never_overwrites`
- **INV-AUTH-10** A credential checks only under an admitted issuer, inside every window, and while unexpired lists from the root and its issuer omit both serials. · why: ADR 0102 · enforced by: `sim_a_revoked_or_expired_credential_never_signs_in`, `sim_revocations_fail_closed_and_never_roll_back`
- **INV-AUTH-11** Only a root-signed credential makes an issuer; a flipped bit in a credential or proof refuses; a proof answers one challenge, by the key its credential names. · why: ADR 0102 · enforced by: `sim_a_holder_cannot_issue_and_a_flipped_byte_refuses`, `sim_one_seed_replays_one_sign_in`
- **INV-AUTH-12** `lgwks-auth sign-in` spends its challenge file, and a revoked holder exits 1. · why: ADR 0102 · enforced by: `sim_cli_identity_certifies_issues_signs_in_and_revokes`
- **INV-AUTH-13** No public `sign` or `verify` takes a `lgwks-auth ` context; a proof binds its credential's fingerprint and is signed only for its audience in its window; unsigned header bytes and posing names refuse. · why: ADR 0102 review · enforced by: `sim_a_spliced_phished_or_padded_sign_in_refuses`
- **INV-AUTH-14** A list lives at most 31 days (an issuer's) or 366 (the root's), never starts past the clock's 5-minute skew, and a root-revoked serial revokes its key under every serial the verifier admitted. · why: ADR 0102 review · enforced by: `sim_lists_are_short_lived_and_revoke_the_key`
- **INV-AUTH-15** A message fed to `Prehash` in any pieces signs byte for byte as the whole under one seed, composite and root; `lgwks-auth` sign and verify stream it with no size bound. · why: #1184 · enforced by: `sim_a_prehashed_message_signs_byte_for_byte_as_the_whole`, `sim_cli_streams_a_message_past_the_old_bound_and_signs_as_the_library`
- **INV-AUTH-9** P-384 builds with its base-point table, so k*G is a table lookup, not a full multiply. · why: a warm sign costs 43% less, a seal 30% · enforced by: `p384_is_built_with_its_base_point_table`
