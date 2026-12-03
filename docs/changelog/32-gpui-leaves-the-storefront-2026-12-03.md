# lgwks_deps 9.0.0

Cut 2026-12-03. gpui leaves the storefront (ADR 0097), so lgwks_deps uploads again: crates.io holds no `gpui_platform`, and a publish that named it refused. The `sqlite` feature now builds rusqlite with its statement cache (#1189, ADR 0096). That change was cut as 8.1.0 on 2026-12-02 and never uploaded, so it ships here. A feature goes, so this is a major.

## What a consumer notices

- The `gpui` feature is gone, and so are `lgwks_deps::gpui`, `lgwks_deps::gpui_platform` and `lgwks_deps::storefront::gpui`. A manifest that selects `lgwks_deps/gpui` no longer resolves. drishti was the only consumer, and its GPUI window went with it.
- `Connection::prepare_cached` exists through `lgwks_deps::storefront::rusqlite`. The connection keeps up to 16 parsed statements and hands one back on the next call with the same text.
- A hot lookup no longer runs SQLite's parser on every call. In Larry's 100,000-run sim the parser was 9 to 10% of the samples (larry#415).
- The `sqlite` feature pulls 3 more crates: hashlink, hashbrown and foldhash. A cold build of rusqlite takes about 0.5 s more.

## lgwks_deps 9.0.0 (major)

- Removed: the `gpui` feature and the `gpui` and `gpui_platform` edges. `every_direct_git_edge_names_its_registry_release` refuses a git edge with no upstream-pin row.
- Added: rusqlite's `cache` feature on the one SQLite edge, held by `a_cached_statement_is_prepared_once_per_connection`.
