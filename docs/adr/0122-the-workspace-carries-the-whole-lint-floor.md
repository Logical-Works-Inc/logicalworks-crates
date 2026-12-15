# ADR 0122: lgwks_std 8.0.0 carries the whole lint floor; lgwks_ast 6.3.1, lgwks_deps 9.3.2, lgwks_auth 0.3.4, lgwks_macros 2.2.2, lgwks_bot 13.0.0 and drishti 0.5.0 follow; lgwks_search 0.1.0 and lgwks_rag 0.1.0 publish with them

Status: **accepted**, 2026-12-14.
Approved-By: AskUserQuestion e79bb984-b98c-56fd-98fd-a297b5fec20d/toolu_01QAxxEcTistKFY9fCus2zVR
Director answer: "Yes, bump to 8.0.0 (Recommended)"
Approved-By: AskUserQuestion e79bb984-b98c-56fd-98fd-a297b5fec20d/toolu_017rMWKAy1NgEo7H4rU673S5
Director answer: "Approve cut + publish (Recommended)"
Node: flags
Decision: `OpenFlags` keeps its state private behind constructors, as `std::fs::OpenOptions` does, and every crate built on `lgwks_std` moves to 8.0.0.
Candidates: four public bool fields under a guard exception (16 settable combinations, 1 floor lint excepted); private fields behind constructors (2 constructors, 0 workspace callers broken).
Reverses when: estate repos that set `OpenFlags` fields and cannot use the constructors >= 1.

Stakeholders: the Director; every crate and app built on `lgwks_std`.
Concerns: a struct of public bools admits a combination no caller meant; a guard exception keeps the shape the
floor exists to stop; a consumer that mixes `lgwks_std` 7 and 8 types.
Requirements: R6
Viewpoint: the crate-and-capability viewpoint: each crate, its public items, its version.
Elements and relations: `lgwks_std::fs::OpenFlags`; `lgwks_bot` re-exports `lgwks_std` items; `drishti` names
`lgwks_std::id::Uuid` and `lgwks_std::json::Value` in public functions.

## Context

Moving `lgwks_search` and `lgwks_rag` in (ADR 0121) wrote the workspace manifest, and the guard holds every
workspace to the lint floor added on 2026-12-12. Five lints were missing. Only `clippy::struct_excessive_bools`
fired: on 14 structs. Thirteen were internal. The fourteenth, `OpenFlags`, had four public bool fields.

## Decision

1. The workspace denies all five floor lints.
2. `OpenFlags` keeps its fields private. `OpenFlags::read()` and `OpenFlags::create_truncate()` stay, and read-only
   accessors give each setting. This removes public fields, so `lgwks_std` goes to 8.0.0.
3. The other thirteen structs hold enums or grouped state in place of loose bools. No public item changes.
4. `lgwks_bot` re-exports `lgwks_std` types and `drishti` exposes them, so a consumer pinned to the old major
   would break: they take 13.0.0 and 0.5.0. The other four expose none and take patches, as the 7.0.0 cut did.
5. All nine crates publish after the merge, leaves first.

## Alternatives rejected

- **A guard exception for `lgwks_std`.** It keeps the four-bool public struct the floor exists to stop.
- **Patch bumps for `lgwks_bot` and `drishti`.** The Cargo book's SemVer chapter counts a public dependency's
  major bump as breaking.

## Consequences

- A caller that set `OpenFlags` fields directly moves to the constructors. No workspace caller did.
- `lgwks new` scaffolds `lgwks_bot` 13.0.0 and `lgwks_std` 8.0.0.
- Every crate declares `rust-version = "1.100.1"`, the newest stable, as the estate guard holds. A consumer on an
  older Rust keeps the previous release through Cargo's MSRV-aware resolver (resolver 3, the edition 2024 default).
- `lgwks_search` 0.1.0 and `lgwks_rag` 0.1.0 (ADR 0121) publish in this cut, built on `lgwks_std` 8.0.0.
- `serve_http` in `lgwks_bot` refuses on a thread a runtime already drives, where `block_on` panicked.

## Correspondence

Follows ADR 0121. The 7.0.0 cut (ADR 0119, ADR 0120) set the bump pattern.

## Verification

`cargo clippy --workspace --all-targets -- -D warnings` holds the floor. `changelog_rows.rs` and
`sim_release_pins` hold the versions to the manifests.
