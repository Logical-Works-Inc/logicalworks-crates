# lgwks_std 6.1.0 / lgwks_ast 6.2.0 / lgwks_deps 9.3.0 / lgwks_auth 0.3.2 / lgwks_macros 2.2.0 / lgwks_bot 11.0.1 / drishti 0.3.2

Cut 2026-12-08 (ADR 0112). Four crates take a minor bump for four consumer gaps.
No public item is removed. `lgwks_bot`, `lgwks_auth` and `drishti` take a patch
bump that raises their requirements to the new minors.

## What a consumer notices

- `lgwks-deps check` reads a licence by its SPDX 2.3 grammar. One accepted `OR`
  choice admits a package, so `Apache-2.0 OR MIT` passes under `MIT` (#1181).
- A `retire.replacement` may name a hyphenated member by its Rust name, or a
  published estate crate from a consumer repository (#1153).
- `lgwks_std::http` refuses a declared `Content-Length` above `max_body_bytes`
  as `Error::BodyTooLarge`, before any body byte is read (#1152).
- `#[derive(lgwks_macros::Error)]` takes an `Option` source, a `Box` alias and
  `.0` / `.field` in extra format arguments (#1151).
- `lgwks new` pins `lgwks_bot` 11.0.1 and `lgwks_std` 6.1.0.

## lgwks_std 6.1.0 (minor: a stricter refusal)

- Under `BodyPolicy::Whole`, a response whose head declares more than the
  ceiling is refused from the head, buffered and streamed. A 1xx, 204 or 304,
  or any `Transfer-Encoding`, declares nothing, as RFC 9110 section 8.6 and
  RFC 9112 section 6.3 say. A preview keeps its prefix (#1152).

## lgwks_deps 9.3.0 (minor: verdicts change)

- One zero-dependency SPDX parser validates the register and judges declared
  licences: `OR` is a choice, `AND` needs every part, `WITH` is met only whole,
  nesting stops at 32, and unreadable text is refused whole (#1181). A register
  `license` with a chained `WITH`, or `WITH` after a group, is now refused.
- `retire.replacement` matches a member by its Rust name and admits a head on
  the estate's closed list; a lookalike is still refused (#1153).

## lgwks_ast 6.2.0, lgwks_macros 2.2.0 (minor: new accepted forms)

- A source field written `Option<..>` makes `source()` that option.
- A source is decided by its real type, so `type Cause = Box<dyn Error + Send +
  Sync>` reports the value inside the box.
- `.0` and `.field` in extra format arguments read the field. A shorthand that
  names no field is refused at the derive (#1151).

## lgwks_bot 11.0.1, lgwks_auth 0.3.2, drishti 0.3.2

- Requirements only: each takes the minors above.
