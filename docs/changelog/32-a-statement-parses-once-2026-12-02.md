# lgwks_deps 8.1.0

Cut 2026-12-02. The `sqlite` feature now builds rusqlite with its statement cache, so a consumer can parse each statement once per connection (#1189). A consumer can call a new method, so this is a minor.

Not on crates.io yet. The upload refused because crates.io holds no `gpui_platform`, which the `gpui` edge needs (#1122, ADR 0096). It uploads when zed-industries/zed#67338 ships.

## What a consumer notices

- `Connection::prepare_cached` exists through `lgwks_deps::storefront::rusqlite`. The connection keeps up to 16 parsed statements and hands one back on the next call with the same text.
- A hot lookup no longer runs SQLite's parser on every call. In Larry's 100,000-run sim the parser was 9 to 10% of the samples (larry#415).
- The `sqlite` feature pulls 3 more crates: hashlink, hashbrown and foldhash. A cold build of rusqlite takes about 0.5 s more.
- Nothing else changes. A call to `prepare` is as before.

## lgwks_deps 8.1.0 (minor)

- rusqlite's `cache` feature on the one SQLite edge, held by `a_cached_statement_is_prepared_once_per_connection`.
