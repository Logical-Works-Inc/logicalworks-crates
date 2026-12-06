# ADR 0105: one durable replace in `lgwks_std::fs`

Status: **accepted**, 2026-12-05.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01YXQTVrM9rVo5nN6AJwiZsh
Director answer: "Accept (Recommended)"

Stakeholders: the Director; larry (`replace_file`, `write_receipt`); every estate store that writes a whole file.
Concerns: a document that survives a power loss whole; one write order for every store.
Requirements: R10
Viewpoint: a store that persists a whole document, a key or a receipt at a time.
Elements and relations: `lgwks_std::fs::replace`, `ReplaceError`, `sync_parent`, `sync_directory`; their callers
`lgwks_bot::durable`, `lgwks_std::process::lifeline::ledger`, the `lgwks-auth` binary and `ci_receipt`.

## Context

A rename is atomic against a process crash and not durable against a power loss. The name can reach the disk before
the bytes, and a directory entry is durable only once the directory is synced (POSIX `rename(2)`, `fsync(2)`). The
estate had one correct replace, private in `lgwks_bot` (#910). Four other copies differed: the lifeline ledger, the
`lgwks-auth` key and signature files and `ci_receipt` never synced the directory, and `ci_receipt` never synced the
file. Larry carries two more copies (#1141).

## Decision

`lgwks_std::fs` owns the one replace: `replace(path, bytes)` writes `path` plus `.lgwks-scratch`, syncs it, renames
it over `path` and syncs the directory. A leftover scratch or a link planted at its name is removed, never written
through. `ReplaceError` names the failed step and what the directory holds, and converts to an `io::Error` of the
device's kind. `sync_parent(path)` and `sync_directory(dir)` are the one directory sync. Every estate copy calls them.

## Alternatives rejected

- `Dir::replace` on `fs::capability`. It needs `fs-raw` and Unix, so `lgwks_bot`, which builds without `fs-raw`, and
  the portable `ci_receipt` could not call it. The capability publish of #1171 builds on this owner instead.
- A scratch name unique per call. It allows two writers at once, and a dead writer's scratch then stays forever.
  The estate's stores already serialise each document on one owner thread.
- Each caller keeping its own copy. That is how four of the five copies lost the directory sync.

## Consequences

One writer per path. A second replace that clears the first's scratch mid-write can rename a body still being written.
The doc says so. Where no directory sync exists the call stats the directory instead, so a removed parent is still
reported. The cost is one directory `fsync` per replace, the same as the private copy it replaces.

## Correspondence

Refines the private `lgwks_bot::durable` of #910, which now delegates here. ADR 0087 and ADR 0090 (the lifeline and
its ledger) are unchanged except that a ledger rewrite now syncs its directory.

## Verification

`sim_replace_a_fault_at_every_step_leaves_the_old_body_or_the_new`,
`sim_replace_a_clean_replace_syncs_the_directory_after_the_rename`,
`sim_replace_a_planted_scratch_link_is_never_written_through` and the `lgwks_bot` `sim_durable` walks
(INV-FS-REPLACE-1).
