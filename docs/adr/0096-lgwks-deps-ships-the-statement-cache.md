# ADR 0096: lgwks_deps 8.1.0 ships rusqlite's statement cache

Status: **accepted**, 2026-12-02. Implements #1189.
Approved-By: AskUserQuestion 384daa35-6318-4862-bd30-aeae04c512c9/toolu_01CTc8Y6c2hFw4BHMfSzoYiG
Director answer: "Accept ADR 0096 (Recommended)"

Stakeholders: the Director; every estate service that opens SQLite through `lgwks_deps::sqlite`, Larry's retired-run
store first (Logical-Works-Inc/larry#909).
Concerns: a hot lookup that runs SQLite's parser on every call; the build cost of one more feature on the one SQLite
edge; a published version that cannot be withdrawn.
Requirements: R13
Viewpoint: the dependency-admission viewpoint, one row per external edge and the features it is built with.
Elements and relations: the `rusqlite` edge of `crates/lgwks-deps/Cargo.toml` and its row in `contract/APPROVED.toml`;
`Connection::prepare_cached` reached through `lgwks_deps::storefront::rusqlite`; the published package `lgwks_deps`.

## Context

Larry's retired-run store looks up one row for every admitted command, and it prepares the statement each time. In
its 100,000-run sim, SQLite's parser was 9 to 10% of the samples (perf on toronto, 23,946 samples). rusqlite keeps a
per-connection cache of parsed statements only when its `cache` feature is on, and lgwks_deps 8.0.0 built it without.

## Decision

1. Build the one `rusqlite` edge with `bundled` and `cache`, and record the features and the measured cost in
   `contract/APPROVED.toml` (#1190).
2. Publish this as `lgwks_deps` 8.1.0, a minor: a consumer can call one more method. No other package moves.

## Alternatives rejected

- **Hold each statement beside its connection in the consumer.** A rusqlite `Statement` borrows its `Connection`, so
  holding both in one struct needs a self-referential cell crate, and each consumer would solve it again.
- **Patch 8.0.1.** A new method a consumer can call is a minor by `docs/releasing.md` §3.
- **Wait for the next release cut.** Larry#909 stays open until then, with no gain in safety.

## Consequences

- The `sqlite` feature pulls 3 more crates (hashlink, hashbrown, foldhash). A cold build of rusqlite took 13.2 s and
  12.6 s without, and 13.1 s and 13.7 s with, so about +0.5 s (toronto, no compiler cache).
- Each connection holds up to 16 parsed statements.
- The upload waits on #1122. On 2026-12-02 `cargo publish -p lgwks_deps` from main refused with "no matching package
  named `gpui_platform` found": the `gpui` edge builds Zed main (ADR 0073), and crates.io holds no `gpui_platform`
  until zed-industries/zed#67338 ships. The 8.1.0 bump stays on main, and the upload runs when that lands.
- The measurement that reverses this: a consumer suite or service that is slower with `prepare_cached` than with
  `prepare` on the same workload.

## Correspondence

Refines ADR 0031 (one requirement in the manifest, the release in the lock) for the `rusqlite` edge.

## Verification

`a_cached_statement_is_prepared_once_per_connection` in `tests/it/sqlite_defaults.rs`: 64 lookups run one cached
statement. `the_newest_changelog_row_is_the_manifests` holds the 8.1.0 notes page to its title.
