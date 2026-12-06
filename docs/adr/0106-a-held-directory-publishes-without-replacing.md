# ADR 0106: a held directory publishes without replacing, and lists on every Unix

Status: **accepted**, 2026-12-06.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01CttxpB931S1EH9wSad2SoX
Director answer: "Accept (Recommended)"

Stakeholders: the Director; larry (`/export`, larry#613); every store that publishes a finished file once.
Concerns: a published file that is never silently replaced; a listing that works on the Mac the estate builds on.
Requirements: R10, R11
Viewpoint: a writer that finishes a file under a part name and publishes it under its final name, once.
Elements and relations: `lgwks_std::fs::capability::Dir::publish_new`, `Dir::entry_names`; `capability/publish.rs`,
`capability/list.rs`; ADR 0105 (`fs::replace`, the whole-file replace this complements).

## Context

`rename(2)` replaces its target without a word. A writer that must publish a report once had no call that refuses
a published name. Larry's `/export` checked for the name and then renamed, a race a second writer wins.
`Dir::entry_names` reported `Unsupported` on macOS and the BSDs, on the claim that `readdir(3)` needs `unsafe`; rustix
wraps it safely in `rustix::fs::Dir`, which the locked rustix 1.1 already builds (#1171).

## Decision

`Dir::publish_new(part, name)` links `part` under `name` with `linkat(2)`, which fails with `EEXIST` and never
replaces, then syncs the held directory (`F_FULLFSYNC` on Apple, `fsync(2)` elsewhere), then unlinks `part`. A
crash before the link leaves only the part. After it the target is whole, and the part is a second name for it that
a restarted writer removes. The listing `Dir::entry_names` works on every Unix: `getdents64` on Linux and `readdir(3)` elsewhere,
each on a fresh open of `.` and through one collector, so the bounds are one code path.

## Alternatives rejected

- `renameat2(RENAME_NOREPLACE)`. Linux only (macOS needs `renameatx_np`, the BSDs have neither), and a crash
  leaves no part to sweep or retry.
- A check for the name, then `rename`. Two writers both see it free and the second replaces the first.
- Keeping listing Linux only. Every estate developer builds on macOS, so the tests of the listing never ran there.

## Consequences

A publish costs a link, a directory sync and an unlink. A filesystem without hard links (FAT, some network mounts)
refuses the link with the device's error rather than falling back to a replacing rename. A non-UTF-8 name is still
counted, not returned; APFS refuses to create one at all.

## Correspondence

Complements ADR 0105: `fs::replace` replaces a whole file on purpose; `publish_new` refuses to. Keeps ADR 0047 (a
listing owns its offset) on every Unix.

## Verification

`sim_publish_a_set_target_is_never_replaced`, `sim_publish_a_crash_between_link_and_unlink_leaves_the_target_whole`,
`sim_publish_a_name_that_is_not_one_component_is_refused` and the capability listing tests, now run on macOS
(INV-FS-6, INV-FS-PUBLISH-1).
