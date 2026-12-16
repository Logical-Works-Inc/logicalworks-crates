# Changelog

All notable changes to the ten crates are recorded here. Versions move
independently; each release lists per-crate deltas. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versioning is
semantic from 1.0.0: a major bump breaks, a minor adds, a patch fixes
(`docs/releasing.md` §3). Before 1.0.0 any minor could break, and those
breaks are listed explicitly under the crate.

## lgwks_runtime 0.1.0 / lgwks_ast 7.0.0 / lgwks_macros 3.0.0

- The durable runtime crate `lgwks_bot` is now `lgwks_runtime` and restarts at
  0.1.0, a prerelease, so its next breaking changes stack as minors
  ([ADR 0052](docs/adr/0052-the-runtime-is-lgwks-runtime-in-seven-crates.md)).
- A consumer changes one manifest line, `lgwks_runtime = "0.1"`, and each
  `lgwks_bot::` path to `lgwks_runtime::`. Stores, digests and tickets that
  `lgwks_bot` wrote open and resume as before.
- `lgwks_ast` 7.0.0 and `lgwks_macros` 3.0.0 are majors: `script!` now expands
  to `::lgwks_runtime` paths, so a caret pin on an old major never picks them up.
- The workspace denies 13 more lints: casts, wildcard arms and nested options.
- Receipts: `no_tracked_file_spells_a_retired_crate_name_outside_history`,
  `each_kept_format_identifier_is_still_written`,
  `map_prints_every_script_and_skips_build_output`,
  `sim_release_restart_moves_every_pin_of_a_renamed_package` and
  `sim_rename_majors_move_every_member_that_emits_the_renamed_paths`.
- Published to crates.io on 2026-12-16 from `main` 241bfe36, tagged
  `lgwks_runtime-v0.1.0`, `lgwks_ast-v7.0.0` and `lgwks_macros-v3.0.0`.

## Releases, newest first

- lgwks_runtime 0.1.0 / lgwks_ast 7.0.0 / lgwks_macros 3.0.0 - 2026-12-16: [notes](CHANGELOG.md)
- lgwks_gpu 0.1.0 - 2026-12-15: [notes](docs/governance/ledger-2026-12-10.md)
- lgwks_std 8.1.0 / lgwks_deps 9.4.0 / lgwks_auth 0.3.6 / lgwks_bot 13.1.0 - 2026-12-15: [notes](docs/governance/ledger-2026-12-10.md)
- lgwks_std 8.0.1 / lgwks_ast 6.3.2 / lgwks_deps 9.3.3 / lgwks_auth 0.3.5 / lgwks_bot 13.0.1 - 2026-12-15: [notes](docs/governance/ledger-2026-12-10.md)
- lgwks_search 0.1.1 - 2026-12-15: [notes](docs/governance/ledger-2026-12-10.md)
- lgwks_std 8.0.0 / lgwks_ast 6.3.1 / lgwks_deps 9.3.2 / lgwks_auth 0.3.4 / lgwks_macros 2.2.2 / lgwks_bot 13.0.0 / drishti 0.5.0 / lgwks_search 0.1.0 / lgwks_rag 0.1.0 - 2026-12-14: [notes](docs/adr/0122-the-workspace-carries-the-whole-lint-floor.md)
- lgwks_std 7.0.0 / lgwks_ast 6.3.0 / lgwks_deps 9.3.1 / lgwks_auth 0.3.3 / lgwks_macros 2.2.1 / lgwks_bot 12.0.0 / drishti 0.4.0 - 2026-12-10: [notes](docs/changelog/39-the-caller-owns-the-pool-2026-12-10.md)
- lgwks_bot 11.1.0 - 2026-12-10: [notes](docs/changelog/38-a-fifo-read-on-readiness-2026-12-10.md)
- lgwks_std 6.1.0 / lgwks_ast 6.2.0 / lgwks_deps 9.3.0 / lgwks_auth 0.3.2 / lgwks_macros 2.2.0 / lgwks_bot 11.0.1 / drishti 0.3.2 - 2026-12-08: [notes](docs/changelog/37-licence-grammar-and-declared-lengths-2026-12-08.md)
- lgwks_std 6.0.0 / lgwks_ast 6.1.2 / lgwks_deps 9.2.0 / lgwks_auth 0.3.1 / lgwks_macros 2.1.5 / lgwks_bot 11.0.0 / drishti 0.3.1 - 2026-12-08: [notes](docs/changelog/36-the-tick-owns-its-state-2026-12-08.md)
- lgwks_auth 0.3.0 - 2026-12-04: [notes](docs/changelog/35-lgwks-auth-identity-2026-12-04.md)
- lgwks_auth 0.2.0 / lgwks_deps 9.1.1 - 2026-12-03: [notes](docs/changelog/34-fresh-os-entropy-2026-12-03.md)
- lgwks_auth 0.1.0 / lgwks_deps 9.1.0 - 2026-12-03: [notes](docs/changelog/33-post-quantum-auth-2026-12-03.md)
- lgwks_deps 9.0.0 - 2026-12-03: [notes](docs/changelog/32-gpui-leaves-the-storefront-2026-12-03.md)
- lgwks_std 5.2.0 - 2026-12-01: [notes](docs/changelog/31-a-completion-streams-2026-12-01.md)
- lgwks_bot 10.1.0 - 2026-11-29: [notes](docs/changelog/30-an-app-hears-every-answer-2026-11-29.md)
- lgwks_std 5.1.0 - 2026-11-28: [notes](docs/changelog/29-an-address-rule-judges-every-dial-2026-11-28.md)
- lgwks_bot 10.0.3 - 2026-11-24: [notes](docs/changelog/28-a-denied-child-keeps-its-devices-2026-11-24.md)
- lgwks_bot 10.0.2 - 2026-11-23: [notes](docs/changelog/27-one-sweep-per-machine-2026-11-23.md)
- lgwks_bot 10.0.1 - 2026-11-23: [notes](docs/changelog/26-a-child-cleans-its-temp-2026-11-23.md)
- lgwks_std 5.0.0 / lgwks_ast 6.1.1 / lgwks_deps 8.0.0 / lgwks_macros 2.1.4 / lgwks_bot 10.0.0 / drishti 0.3.0 - 2026-11-21: [notes](docs/changelog/25-every-dependency-newest-2026-11-21.md)
- lgwks_std 4.2.1 / lgwks_ast 6.1.0 / lgwks_deps 7.3.0 / lgwks_macros 2.1.3 - 2026-11-18: [notes](docs/changelog/24-nightly-ci-stable-release-2026-11-18.md)
- lgwks_bot 9.0.0 - 2026-11-15: [notes](docs/changelog/23-one-typed-error-per-layer-2026-11-15.md)
- drishti 0.2.0 - 2026-11-14: [notes](docs/changelog/22-drishti-has-one-home-2026-11-14.md)
- lgwks_std 4.2.0 / lgwks_bot 8.4.0 - 2026-11-13: [notes](docs/changelog/21-fail-closed-and-no-secret-in-a-log-2026-11-13.md)
- lgwks_deps 7.2.0 - 2026-11-13: [notes](docs/changelog/20-a-match-has-its-title-2026-11-13.md)
- lgwks_std 4.1.2 / lgwks_ast 6.0.3 / lgwks_deps 7.1.0 - 2026-11-13: [notes](docs/changelog/19-every-link-and-a-requirement-as-cargo-reads-it-2026-11-13.md)
- lgwks_deps 7.0.0 / lgwks_macros 2.1.2 / lgwks_bot 8.3.1 / drishti 0.1.5 - 2026-11-12: [notes](docs/changelog/18-a-requirement-is-a-caret-2026-11-12.md)
- lgwks_bot 8.3.0 - 2026-11-09: [notes](docs/changelog/17-a-command-holds-its-request-2026-11-09.md)
- lgwks_ast 6.0.2 / lgwks_deps 6.3.0 / lgwks_macros 2.1.1 / lgwks_bot 8.2.0 / drishti 0.1.4 - 2026-11-09: [notes](docs/changelog/16-one-record-ahead-of-the-sync-2026-11-09.md)
- lgwks_std 4.1.1 / lgwks_ast 6.0.1 / lgwks_deps 6.2.1 / lgwks_bot 8.1.1 - 2026-11-08: [notes](docs/changelog/15-the-docs-catch-up-2026-11-08.md)
- lgwks_bot 8.1.0 - 2026-11-08: [notes](docs/changelog/14-kernel-surface-2026-11-08.md)
- lgwks_bot 8.0.1 - 2026-11-08: [notes](docs/changelog/13-edge-alone-2026-11-08.md)
- lgwks_std 4.1.0 / lgwks_ast 6.0.0 / lgwks_deps 6.2.0 / lgwks_macros 2.1.0 / lgwks_bot 8.0.0 / drishti 0.1.3 - 2026-11-08: [notes](docs/changelog/12-durable-records-and-the-edge-2026-11-08.md)
- lgwks_deps 6.1.0 / lgwks_std 4.0.2 / lgwks_ast 5.1.1 / lgwks_macros 2.0.2 / lgwks_bot 7.1.1 / drishti 0.1.2 - 2026-11-05: [notes](docs/changelog/11-agent-standards-2026-11-05.md)
- lgwks_std 4.0.1 / lgwks_ast 5.1.0 / lgwks_deps 6.0.1 / lgwks_macros 2.0.1 / lgwks_bot 7.1.0 / drishti 0.1.1 - 2026-11-05: [notes](docs/changelog/10-tokens-openapi-ceremony-adversary-2026-11-05.md)
- lgwks_std 4.0.0 / lgwks_ast 5.0.0 / lgwks_deps 6.0.0 / lgwks_macros 2.0.0 / lgwks_bot 7.0.0 / drishti 0.1.0 - 2026-11-04: [1](docs/changelog/09-sealed-ids-script-edge-2026-11-04.md) · [2](docs/changelog/08-own-json-value-2026-11-03.md)
- lgwks_std 3.2.2 / lgwks_deps 5.1.2 / lgwks_ast 4.1.0 / lgwks_macros 1.3.0 / lgwks_bot 6.1.0 - 2026-10-29, drishti 0.1.0 listed but not uploaded: [notes](docs/changelog/07-durable-words-2026-10-29.md)
- lgwks_std 3.2.1 / lgwks_deps 5.1.1 / lgwks_ast 4.0.0 / lgwks_macros 1.2.0 / lgwks_bot 6.0.0 - 2026-10-28: [notes](docs/changelog/06-script-words-2026-10-28.md)
- lgwks_std 3.2.0 / lgwks_deps 5.1.0 / lgwks_ast 3.1.0 / lgwks_bot 5.0.0 - 2026-10-27: [notes](docs/changelog/05-http-store-ledger-2026-10-27.md)
- lgwks_std 3.1.0 / lgwks_deps 5.0.0 / lgwks_ast 3.0.0 / lgwks_bot 4.0.0 / lgwks_macros 1.1.6 - 2026-10-25: [notes](docs/changelog/04-v7-ids-estate-freshness-2026-10-25.md)
- lgwks_std 3.0.3 / lgwks_bot 3.1.2 / lgwks_ast 2.2.1 / lgwks_deps 4.2.1 / lgwks_macros 1.1.5 - 2026-10-21: [notes](docs/changelog/03-estate-sims-and-docs-2026-10-21.md)
- lgwks_std 3.0.2 / lgwks_bot 3.1.1 / lgwks_ast 2.2.0 / lgwks_deps 4.2.0 / lgwks_macros 1.1.4 - 2026-10-21: [notes](docs/changelog/02-sdk-front-doors-2026-10-21.md)
- lgwks_std 3.0.1 / lgwks_bot 3.1.0 / lgwks_ast 2.1.0 / lgwks_deps 4.1.0 / lgwks_macros 1.1.3 - 2026-10-21: [notes](docs/changelog/01-lgwks-std-3-0-1-lgwks-bot-3-1-2026-10-21.md)
- lgwks_std 3.0.0 / lgwks_bot 3.0.0 / lgwks_ast 2.0.0 / lgwks_deps 4.0.0 / lgwks_macros 1.1.2 - 2026-10-18: [1](docs/changelog/00-lgwks-std-3-0-0-lgwks-bot-3-0-p1.md) · [2](docs/changelog/00-lgwks-std-3-0-0-lgwks-bot-3-0-p2.md)
- lgwks_std 2.2.0 / lgwks_bot 2.2.0 / lgwks_deps 3.0.1 - 2026-10-07: [1](docs/changelog/02-lgwks-std-2-2-0-lgwks-bot-2-2-p1.md) · [2](docs/changelog/02-lgwks-std-2-2-0-lgwks-bot-2-2-p2.md)
- lgwks_std 2.1.0 / lgwks_bot 2.1.0 - 2026-10-06: [notes](docs/changelog/03-lgwks-std-2-1-0-lgwks-bot-2-1.md)
- lgwks_std 2.0.0 / lgwks_ast 1.1.0 / lgwks_deps 3.0.0 / lgwks_macros 1.1.1 / lgwks_bot 2.0.0 - 2026-10-06: [1](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p1.md) · [2](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p2.md) · [3](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p3.md) · [4](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p4.md) · [5](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p5.md) · [6](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p6.md) · [7](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p7.md) · [8](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p8.md) · [9](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p9.md) · [10](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p10.md) · [11](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p11.md) · [12](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p12.md) · [13](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p13.md) · [14](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p14.md) · [15](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p15.md) · [16](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p16.md) · [17](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p17.md) · [18](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p18.md) · [19](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p19.md) · [20](docs/changelog/04-lgwks-std-2-0-0-lgwks-ast-1-1-p20.md)
- lgwks_deps 2.0.0 - 2026-10-05: [notes](docs/changelog/05-lgwks-deps-2-0-0-2026-10-05.md)
- lgwks_std 1.1.0 / lgwks_deps 1.1.0 / lgwks_macros 1.1.0 / lgwks_bot 1.1.0 - 2026-10-05: [1](docs/changelog/06-lgwks-std-1-1-0-lgwks-deps-1-1-p1.md) · [2](docs/changelog/06-lgwks-std-1-1-0-lgwks-deps-1-1-p2.md)
- lgwks_std 1.0.0 / lgwks_ast 1.0.0 / lgwks_deps 1.0.0 / lgwks_bot 1.0.0 / lgwks_macros 1.0.0 - 2026-10-04: [1](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p1.md) · [2](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p2.md) · [3](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p3.md) · [4](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p4.md) · [5](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p5.md) · [6](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p6.md) · [7](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p7.md) · [8](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p8.md) · [9](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p9.md) · [10](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p10.md) · [11](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p11.md) · [12](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p12.md) · [13](docs/changelog/07-lgwks-std-1-0-0-lgwks-ast-1-0-p13.md)
- lgwks_std 0.10.0 / lgwks_ast 0.4.0 / lgwks_deps 0.4.0 / lgwks_bot 0.8.0 / lgwks_macros 0.1.2 - 2026-09-30: [notes](docs/changelog/08-lgwks-std-0-10-0-lgwks-ast-0-4.md)
- lgwks_std 0.9.0 / lgwks_deps 0.3.0 / lgwks_bot 0.7.0 / lgwks_macros 0.1.1 - 2026-09-30: [notes](docs/changelog/09-lgwks-std-0-9-0-lgwks-deps-0-3.md)
- lgwks_std 0.8.0 / lgwks_ast 0.3.0 / lgwks_deps 0.2.0 / lgwks_bot 0.6.0 / lgwks_macros 0.1.0 - 2026-09-30: [1](docs/changelog/10-lgwks-std-0-8-0-lgwks-ast-0-3-p1.md) · [2](docs/changelog/10-lgwks-std-0-8-0-lgwks-ast-0-3-p2.md)
- lgwks_std 0.7.0 / lgwks_bot 0.5.0 / lgwks_deps 0.1.13 - 2026-09-28: [1](docs/changelog/11-lgwks-std-0-7-0-lgwks-bot-0-5-p1.md) · [2](docs/changelog/11-lgwks-std-0-7-0-lgwks-bot-0-5-p2.md) · [3](docs/changelog/11-lgwks-std-0-7-0-lgwks-bot-0-5-p3.md) · [4](docs/changelog/11-lgwks-std-0-7-0-lgwks-bot-0-5-p4.md) · [5](docs/changelog/11-lgwks-std-0-7-0-lgwks-bot-0-5-p5.md)
- 2026-09-21 cut, never published; ships as lgwks_std 0.7.0 / lgwks_bot 0.5.0 / lgwks_deps 0.1.13 above: 13 parts from [part 1](docs/changelog/12-2026-09-21-cut-never-published-p1.md) (`-p1` to `-p13`)
- lgwks_deps 0.1.12 - 2026-09-20: [notes](docs/changelog/13-lgwks-deps-0-1-12-2026-09-20.md)
- lgwks_std 0.6.6 / lgwks_bot 0.4.2 / lgwks_ast 0.2.2 / lgwks_deps 0.1.11 - 2026-09-20: [notes](docs/changelog/14-lgwks-std-0-6-6-lgwks-bot-0-4.md)
- lgwks_std 0.6.5 / lgwks_bot 0.4.1 / lgwks_ast 0.2.1 / lgwks_deps 0.1.10 - 2026-09-20: [notes](docs/changelog/15-lgwks-std-0-6-5-lgwks-bot-0-4.md)
- lgwks_bot 0.4.0 / lgwks_std 0.6.4 / lgwks_deps 0.1.9 / lgwks_ast 0.2.0 - 2026-09-20: [1](docs/changelog/16-lgwks-bot-0-4-0-lgwks-std-0-6-p1.md) · [2](docs/changelog/16-lgwks-bot-0-4-0-lgwks-std-0-6-p2.md)
- lgwks_deps 0.1.8 - 2026-09-17: [notes](docs/changelog/17-lgwks-deps-0-1-8-2026-09-17.md)
- lgwks_std 0.6.3 - 2026-09-13: [notes](docs/changelog/18-lgwks-std-0-6-3-2026-09-13.md)
- lgwks_bot 0.3.2 - 2026-09-13: [notes](docs/changelog/19-lgwks-bot-0-3-2-2026-09-13.md)
- lgwks_ast 0.1.3 - 2026-09-13: [notes](docs/changelog/20-lgwks-ast-0-1-3-2026-09-13.md)
- lgwks_deps 0.1.7 - 2026-09-13: [notes](docs/changelog/21-lgwks-deps-0-1-7-2026-09-13.md)
- Shared repo bar (all four crates, 2026-09-13): [notes](docs/changelog/22-shared-repo-bar-all-four-crate.md)
- 0.6.2 `lgwks_std` - 2026-09-13: [notes](docs/changelog/23-0-6-2-lgwks-std-2026-09-13.md)
- 0.3.1 `lgwks_bot` - 2026-09-13: [notes](docs/changelog/24-0-3-1-lgwks-bot-2026-09-13.md)
- 0.1.6 `lgwks_deps` - 2026-09-13: [notes](docs/changelog/25-0-1-6-lgwks-deps-2026-09-13.md)
- 0.1.2 `lgwks_ast` - 2026-09-13: [notes](docs/changelog/26-0-1-2-lgwks-ast-2026-09-13.md)
