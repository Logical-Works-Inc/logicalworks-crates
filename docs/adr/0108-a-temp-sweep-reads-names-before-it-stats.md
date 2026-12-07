# ADR 0108: a temp sweep reads names before it stats, runs once at a time, and stops at a budget

Status: **accepted**, 2026-12-07.
Approved-By: AskUserQuestion 884db278-cae2-4019-a158-a27f411de218/toolu_01SJ97MAVEMTciPkH9QF52Kz
Director answer: "Accept (Recommended)"

Stakeholders: the Director; logical_ci (#85, the hang); every supervisor that spawns on a Mac.
Concerns: a cleanup that costs one directory read, never a hang on a temp dir other tools filled.
Requirements: R10
Viewpoint: a supervisor whose Darwin temp dir holds 150,000 entries it did not write.
Elements and relations: `lgwks_bot::rt::supervise::scratch` (`sweep_abandoned_by`, `Scanning`, `claim`,
`SWEEP_BUDGET`); ADR 0077 (a private temp dir per child), INV-BOT-TEMP-1; epic #1160.

## Context

On 2026-12-05 the build Mac's temp dir held 147,035 leaked entries. A one-lane logical_ci run hung past 120 s with no lane
started. `sample` showed 8 threads in `sweep_if_due`, in `ReadDir::next` and `symlink_metadata`, entered from each child's
drop. The sweep stat'd every entry before it read the name, ran on the dropping child's thread, and dropped the stamp's
lock before the scan, so a scan longer than its 2 s interval was joined by the next, in process and machine-wide (#1215).

## Frontier

macOS `dirhelper` and `systemd-tmpfiles` clean out of process on a timer: dirhelper daily, files unused for 3 days;
tmpfiles by a per-directory age rule. Neither runs on an app's path, and neither keeps up with a killed `xcrun` that
leaked about 1,500 files every few seconds (2026-11-23).

## Decision

- A name is judged before any stat: only `xcrun_db-` plus 8 alphanumerics is stat'd.
- `Scanning` lets one scan run per process; `claim` returns the stamp locked, held until the scan ends, so one per machine.
- Each scan asks its budget, `SWEEP_BUDGET` (100 ms), before every 1,024 entries and stops when it is spent. A later
  scan takes the rest. The dead-root sweep takes the same budget.

## Alternatives rejected

- A detached background sweeper. A detached task is banned, and it still stats every entry.

## Consequences

A temp dir of other tools' leftovers costs one directory read per interval. Measured once on the Mac and on Linux: a dir
of 200,000 filler entries and 256 shaped ones takes 0 stats for the filler. The sim keeps 20,000, so it stays inside the
mutation gate. Files past a spent budget wait for a later scan.
The decision reverses if a scan of a 150,000-entry dir still runs past its budget on the build Mac.

## Correspondence

Keeps ADR 0077 (a private temp dir per child) and #1130 (one machine-wide scan per interval): this bounds that scan's cost.

## Verification

`sim_scratch_sweep_stats_only_shaped_names`, `sim_scratch_one_scan_at_a_time`, `sim_scratch_a_spent_budget_stops_the_scan`:
INV-BOT-TEMP-1.
