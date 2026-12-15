# lgwks_std 8.0.0, lgwks_ast 6.4.0, lgwks_deps 9.4.0, lgwks_auth 0.3.4, lgwks_bot 12.1.0

Cut 2026-12-14. This release fixes the defects the 2026-12-12 audit found
(#1270, #1271). Every crate now needs Rust 1.100.1 (ADR 0123). That raises the
minimum Rust for `lgwks_ast` and `lgwks_deps`, so they take a minor bump.
`lgwks_std` takes a major bump: `OpenFlags` changed shape to meet the
`struct_excessive_bools` lint floor.
`lgwks_bot` takes a minor bump because one refusal is stricter.

## What you notice

- The minimum Rust is 1.100.1 for all five crates.
- `OpenFlags` has one `access` field (`OpenAccess::Read`, `Write` or
  `ReadWrite`) in place of `read` and `write`. Set `flags.access` where you
  set `flags.read` or `flags.write`.
- A legacy codec in `lgwks_std` cannot panic on a short slice. It returns a
  refusal that names the gap (#1280).
- `lgwks_auth` refuses a sign-in proof that carries any unprotected COSE header
  field. Nothing can ride outside the signature.
- `lgwks_bot` CAS refuses to save a stamp that is not RFC 3339. Before, it
  wrote the epoch.
- `lgwks new` pins `lgwks_bot` 12.1.0 and `lgwks_std` 8.0.0.

## lgwks_std 8.0.0 (major: OpenFlags)

- `OpenFlags.read` and `OpenFlags.write` are gone. `OpenFlags.access` takes
  their place. A request for neither read nor write cannot be built any more,
  so `validate` no longer refuses it.
- `DebugConfig` keeps its methods. Its printed fields are grouped inside.
- The Access, CFB, copybook and fax readers decode with `first_chunk` and
  checked writes. A short input is a refusal, not a panic.
- The group-end proof returns a typed breach. It does not assert.

## lgwks_ast 6.4.0 (minor: Rust 1.100.1)

- The error derive splits generics at angle depth. A map, `Cow` or fn-bound
  field keeps its commas and arrows.

## lgwks_deps 9.4.0 (minor: Rust 1.100.1)

- The advisory parser respects quotes for brackets, hashes and escapes.
- The site and `llms.txt` list all seven crates, `lgwks_auth` included.

## lgwks_auth 0.3.4 (patch)

- A proof with an unprotected header field (alg, content type, kid, IV,
  partial IV, countersignature) is refused.
- A composite signature length error names the bound it broke.

## lgwks_bot 12.1.0 (minor: a stricter refusal)

- CAS refuses a stamp outside RFC 3339.
- CAS and review keep a conflict stamp across a reopen.
- Tenancy admits up to its ceiling and never lets a tenant jump the queue.
- A task report reads elapsed time on the host clock, so a simulation's
  virtual clock owns it.
