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
- **INV-AUTH-9** P-384 builds with its base-point table, so k*G is a table lookup, not a full multiply. · why: a warm sign costs 43% less, a seal 30% · enforced by: `p384_is_built_with_its_base_point_table`
