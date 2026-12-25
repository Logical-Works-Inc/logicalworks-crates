# Changelog

All notable changes to the ten crates are recorded here. Versions move
independently; each release lists per-crate deltas. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versioning is
semantic from 1.0.0: a major bump breaks, a minor adds, a patch fixes
(`docs/releasing.md` §3). Before 1.0.0 any minor could break, and those
breaks are listed explicitly under the crate.

## Unreleased

- **Breaking, `lgwks_runtime`:** an `App` answers a request before the request's own
  effects have run. A `200` beside an `Effect::Send` no longer says it was sent, and an
  approval may not be there for `Host::decide` when the client hears. When the reply must
  mean that something happened, return an `Effect::Command` with no reply beside it and
  reply from its `on` handler (#816, ADR 0134).
- **Breaking, `lgwks_runtime`:** a request can be served before the effects of the one
  before it are answered. `Provider::dispatch` runs on a bounded pool off the cell
  workers, as commands do, so a `Provider` that waits no longer stalls other tenants. One
  tenant's effects still run one at a time, in order, and the answers of those that ran
  arrive in that order. A command still starts only after the other effects returned in
  front of it in its message have ended or been refused, and not at all when one was
  refused for room: it is answered `503`. Its deadline counts while it waits. Waiting
  commands are counted apart, under the two ceilings of `CommandLimits`, so slow effects
  do not keep out other tenants' commands. If the command pool is full when its turn comes
  it is answered `503` and does not run (#816).
- `lgwks_runtime`: an effect's answer is no longer lost without a word. It waits up to one
  second for room in the tenant's mailbox, which a worker makes as it ends each message
  and the oldest answer takes first. The tenant keeps its place in a full host until its
  handler has heard. After that second the `on` handler hears `EffectResult::Refused`
  naming `app.mailbox`, or `app.answer` when the answer is past 2 MiB. In both cases the
  effect ran, so asking again acts twice. `app.pool` means that too many effects were out
  and this one did not run (#816).
- `lgwks_runtime`: `App::command_limits` now also bounds the effects that are not
  commands, on a second pool of the same size, with room for at least the 8 effects one
  message may have. An app with a provider or an approvals store starts those threads, 32
  by default; an app with neither starts none.
- `lgwks_runtime`: a panic in `Provider::dispatch` ends no worker, and does not count
  towards the 64 a tenant may end in a minute. The effect is still answered `Unavailable`
  and not tried again, and its message and other effects stand.
- **`lgwks_runtime`: a lost write no longer rewrites the record store.**
  `cas::RecordStore` records a conflict as one synced line in `<path>.lgwks-conflicts`,
  beside the document, so its cost no longer grows with the number of records (#899, ADR
  0133). Stores written by earlier releases open unchanged. Where the filesystem has no
  room for the log's name (a document name past 225 bytes where names end at 255), a
  conflict still rewrites the document, as before.
- **Move or back up both files of a record store.** The document alone opens with every
  record, but without the conflicts since its last applied write. An earlier release
  reads and writes only the document. Once it writes, or the document is edited by hand,
  the log no longer counts. The open warns whenever it finds a log started against
  another document, which is also the case after an ordinary applied write that followed
  a conflict.
- **A damaged conflict log refuses the open** as `CasError::Corrupt`, naming the file,
  when the log counts and is damaged before its last line, or its first line is damaged.
  Without that file the store opens with every record. A last line that fails its check is
  an unfinished append, as in a write-ahead log: the open drops it with a warning, which
  costs that conflict, or two when the damage joins the last two lines. A log just
  rewritten at its bound cannot spare two, and is refused. Damage past the first line of a
  log the document has already taken over refuses nothing.
- `lgwks_runtime`: a record store finds a document changed under it by the file's
  identity, length or modification time. Its next attempt then writes all it holds over
  that document, so the change is lost and no conflict is. A change that leaves all three
  as they were is not seen (ADR 0133). Two holders of one path stay unsupported, but no
  longer leave a store that cannot open.
- `lgwks_ast`: `lgwks-ast scan` reads the files it is given as one tree. A file that only
  test-only modules load (`#[cfg(test)] #[path = "sim.rs"] mod sim;`, and any module under
  one) is test code, so the error rules pass it over, and a count of findings no longer
  includes it. A file that also ships stays judged: by a second `mod`, an `include!`, a
  macro that names it, or as a crate root. When shipped code loads a file the scan did not
  read, or a path only a macro knows, nothing is passed over, and stderr names the file
  that loads it. Scan a whole crate, not one file, for this to apply. The verdict does not
  depend on the working directory (#946).
- `lgwks_ast`: new `scan::scan_tree`, the same reading for a caller of the library. It
  answers each file's findings, and the file that kept test code from being passed over.
- `lgwks_ast`: new opt-in rule `unlogged-err-raise` (`Rule::UnloggedRaise`). It reports a
  failure with no log before it that is not spelled `return Err(..)`: `Err(..)?`, an
  `Err(..)` a function ends in or breaks its last loop with, and a `.map_err(..)` that
  builds one (`E::Io`, `io::Error::other`, `Box::new(E::Flat)`, `anyhow!(..)`). A bare
  scan does not run it. For every spelling over a whole tree, pass `--rule
  unlogged-err-return --rule unlogged-err-raise`; add `--base REV` to judge only the
  lines a change adds.
- `lgwks_ast`: `unlogged-err-return` no longer judges a `const fn`, where no log can run.
- `lgwks_ast`: `ALLOW-SILENCE` reports a lint silenced inside a macro repetition (`$(
  #[allow(dead_code)] fn $name() {} )*`), which it passed before.
- `lgwks_ast`: `lgwks-ast scan --base REV` finds a file however its path is spelled,
  through a link too, and refuses one outside the working directory (exit 2). Before, it
  passed both unread.
- **Fixed (`lgwks_ast`):** `hunks::added_since`, behind `scan --base` and `check-docs
  --base`, reads every changed file whatever the repository's diff settings are. Before,
  it left out a file with a space or a non-ASCII letter in its name, one git holds to be
  binary, and every file under `diff.noprefix` or `diff.mnemonicPrefix`.
- **Breaking, `lgwks_ast`:** `Rule::OPT_IN` holds three rules, so its type is now `[Rule; 3]`.
- `lgwks_ast`: a scan that cannot read a `Cargo.toml` it walks exits 2 whatever rules are
  selected, because the manifest names the crate roots.
- **Fixed (`lgwks_deps`):** the repository gates (`ci-local`, `check-std-first`,
  `check-docs`, `check-doc-citations`, `check-requirements`) refuse a directory they
  cannot list and name it. Before, some of them scanned nothing and passed. An optional
  directory still counts as empty when it does not exist, and a plain file in `crates/`
  is no fault (#1270).
- **Fixed (`lgwks_deps`):** a TOML line the gates cannot read is refused by file and
  line; it was skipped. A bare value must be a TOML number, boolean or date-time, so
  `required = False` and `required = 0false` in `scripts/gate-lanes.toml` are refused. A
  quoted header such as `[["lane"]]` names the same table as `[[lane]]`; it was passed
  over. `catalog::read` and `catalog::check` report an unreadable line as the new
  `CatalogError::Malformed` (#1270).
- **Fixed (`lgwks_deps`):** the `unwrap-scan` lane and `check-std-first` read raw C
  strings (`cr#"..."#`) as text, so one can no longer hide code from them. They tell a
  `#!` shell line from an attribute as rustc does. A comment or literal that never closes
  is refused by its line (#1270).
- **Fixed (`lgwks_deps`):** `churn-slot` finds `sh` and `sleep` in the system's own
  directories instead of by a fixed path (#1266).
- Every test that asserts an upper bound on wall-clock time now runs alone, and a test
  holds that list to the tests that exist (#1266).

## lgwks_std 8.4.0

- `lgwks_std` adds `process::JobLimits` and `Command::job_limits` on Windows: the memory
  of a job and of each process in it, how many processes it holds, and the user time of
  each. They are set before the process is made, in a sandbox too. A limit that cannot be
  set starts nothing, and a start that has no job refuses them.
- `lgwks_std` adds `fs::capability::Dir::create_new_like`: a new file as open as a file
  that is held open, to rewrite that one by `Dir::replace`. On Windows it has the same
  access list or the call fails. On Unix it takes the mode, the group where that matters,
  and on Linux the POSIX access list. A group that the process may not give is left with
  the rights everyone has, or the call fails where that would let it in.
- `lgwks_std` adds `fs::capability::Dir::create_dir_inherited`: a directory with the
  access any program's new one has there.
- `lgwks_std::fs::private` reads an access list of any length; it refused one past 4096
  bytes.
- Receipts: `a_job_commits_no_more_than_its_limit`,
  `the_job_of_a_sandbox_holds_no_more_processes_than_its_limit`,
  `a_file_and_its_new_self_in_one_folder_have_one_list`,
  `an_inherited_directory_has_ordinary_access_and_never_replaces`,
  `a_long_list_is_read_whole_or_refused`.

## lgwks_runtime 0.3.0 / lgwks_std 8.3.0

- **Breaking, `lgwks_runtime`:** an `App` answers `415` to a body whose `Content-Type` is
  not `application/json` or `application/*+json`. A client that sends no type must add
  one; an empty body still needs none. A web page could post JSON to an `App` on another
  site as `text/plain`, with no preflight (CWE-352).
- `lgwks_runtime`: an `App` answers a verb its path does not take `405` with `Allow`, an
  unknown path `404` whatever the verb, and `HEAD` from the `GET` route. The edge answers
  a body that breaks off `400`, where it was `413`. The 0.2.0 notes listed these answers,
  and 0.2.0 does not have them.
- `lgwks_runtime` stores reopen with everything they acknowledged. The first write to a
  `RunStore`, `RunLedger` or `TenantStore` after a torn-tail repair landed past the cut,
  and the next open refused the file. A `TenantStore` opened on a snapshot of its whole
  file wrote its next record over the header, with no crash needed.
- A `RunStore` or `RunLedger` of many runs opens past 65,536 records in total. The ceiling
  is each run's, and a write that would pass it is now refused before it is written.
- Three sealed or batched `RunStore` answers now hold. A record batched before a shred
  could later be shredded into a file that never opened again. A duplicate was answered
  as recorded when the first one's write or flush failed. A fully shredded run took its
  steps again.
- `lgwks_std` adds `fs::private`: files and directories that only their owner can
  open, made that way on Unix and Windows and checked through an open handle.
- `lgwks_std` adds `fs::FileId` and `fs::link_count`: the device and inode on Unix,
  the volume serial number and the 128-bit file id on Windows.
- `lgwks_std` adds `process::Command::spawn_in_job` on Windows: the process is in a job
  object from its creation, so it and what it starts die with the returned `JobChild` or
  with the launcher, and it inherits three pipes and no other handle.
- `lgwks_std::fs::capability::Dir` works on Windows, where every call answered
  `Unsupported`: each name is opened relative to the held directory, and no link or
  junction is followed unless the caller asks. The module docs list what differs.
- `lgwks_std` adds `Dir::replace` and `Dir::sync` on every system. `sync` makes no
  power-loss promise on Windows, since Microsoft documents none. A `replace` puts a file
  in the place of a link, a junction too, and never goes through it; it replaces a
  directory by a directory alone, on both systems. The name then has the new file's
  owner and access. The old file's access list or mode, attributes (read-only too),
  named streams and other hard links are lost to it.
- `lgwks_std` adds `Dir::create_new_inherited`, which makes a file with the access any
  program's new file has there, for rewriting a file that is shared. A private file is
  rewritten through `Dir::create_new`, whose file is its owner's alone.
- On Windows, a `RecordJournal` or `FileJournal` that holds records reopens, streams and
  pages them, and continues into its successor. Its own lock refused its reads (os error
  33), and the cut of a torn tail and the flush of a successor were refused (os error 5)
  (#1443). The format, the API and the other platforms do not change.
- `lgwks_std` adds `process::Sandbox`, `SandboxPolicy`, `SandboxError` and
  `process::Command::spawn_in_sandbox` on Windows 11: a command reaches the folders its
  policy grants and those Windows opens to every app package, as much of `C:\Windows` is, until
  the policy denies them. It runs only once the kernel says that it is confined. Its policy
  denies the network: TCP over IPv4 to the internet, TCP on the same machine and UDP on
  `127.0.0.1` were measured closed. UDP on `::1` or to another machine was not measured, and
  neither was any x64 machine: the measurements are from ARM64. A denied or read-only
  path deeper in a writable folder than its direct child is refused, because a command that
  renames a folder above it takes it out of its rule. A Windows without the sandbox refuses
  by type and starts nothing.
- `lgwks_runtime`: a panic no longer stops the tenants that share its worker. One in
  `Provider::dispatch` ended the worker thread, and every tenant on it hung from then on.
  The host now starts another worker on the same tenants and queue. The effect is
  answered `Unavailable` and not tried again, and its message and other effects stand.
- `lgwks_runtime`: a tenant whose code ends 64 workers within a minute is answered `503`
  until that minute is over, with its state kept. Answers to work it had already asked
  for are kept too, and folded before its next message. A state whose `Clone` panics in a
  rebuild answers `500` with its log whole, where the tenant was restarted empty.
- Receipts: `a_body_that_is_not_declared_json_is_415`,
  `sim_swap_a_race_with_the_swap_never_leaves_the_folder`,
  `a_short_name_opens_no_closed_folder`.

## lgwks_runtime 0.2.0 / lgwks_std 8.2.0

- `lgwks_runtime` 0.2.0 drops `session`, `language`, `semantic`, `world`, the
  `ron` feature and `world-bench` (ADR 0055 dropped, #1410).
- Spawns find `sh`, `bwrap`, `unshare`, `mount`, `setpriv`, `sandbox-exec` and
  `getconf` in `/bin` and `/usr/bin` only; `lgwks_std` 8.2.0 adds that
  lookup as `process::system_tool` (CWE-426).
- Receipts: `sim_a_childs_path_never_picks_the_wrappers`,
  `sim_deny_saboteur_the_fallback_payload_cannot_lift_the_overmount`.

## lgwks_runtime 0.1.0 / lgwks_ast 7.0.0 / lgwks_macros 3.0.0

- The durable runtime crate `lgwks_bot` is now `lgwks_runtime` and restarts at
  0.1.0, a prerelease, so its next breaking changes stack as minors
  ([ADR 0052](docs/adr/0052-the-runtime-is-lgwks-runtime-in-seven-crates.md)).
- A consumer changes one manifest line, `lgwks_runtime = "0.1"`, and each
  `lgwks_bot::` path to `lgwks_runtime::`. Stores, digests and tickets that
  `lgwks_bot` wrote open and resume as before.
- `lgwks_ast` 7.0.0 and `lgwks_macros` 3.0.0 are majors: `script!` now expands
  to `::lgwks_runtime` paths, so a caret pin on an old major never picks them up.

## Releases, newest first

- lgwks_std 8.4.0 - 2026-12-25: [notes](CHANGELOG.md)
- lgwks_runtime 0.3.0 / lgwks_std 8.3.0 - 2026-12-24: [notes](CHANGELOG.md)
- lgwks_runtime 0.2.0 / lgwks_std 8.2.0 - 2026-12-22: [notes](CHANGELOG.md)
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
- Older: [2026-10-04 to 2026-10-06](docs/governance/ledger-2026-09-28-releases.md),
  [2026-09-13 to 2026-09-30](docs/governance/ledger-2026-09-12.md)
