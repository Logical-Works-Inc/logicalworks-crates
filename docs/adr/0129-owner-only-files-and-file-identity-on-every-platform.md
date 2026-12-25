# ADR 0129: owner-only files and file identity on Unix and Windows

Status: **proposed**, 2026-12-24.
The Director admitted the `unsafe` this needs on 2026-12-24 (see Context). The interface itself awaits acceptance.

Stakeholders: the Director; larry, whose state directory holds keys and transcripts (larry#1068); every consumer that
keeps private state on a person's machine.
Concerns: no other account can open private state, not even for an instant; a lock holder can tell its file from a new
file at the same name; `unsafe` stays in named files under one proof.
Requirements: R10, R11
Viewpoint: a process that makes and later reopens private state on a file system other accounts share.
Elements and relations: `lgwks_std::fs::private` (`create_dir`, `create_file`, `open_dir`, `open_file`, `check`,
`Owner`, `PrivateError`), `lgwks_std::fs::FileId`, `lgwks_std::fs::link_count`; `fs/private/acl.rs` decides,
`fs/private/unix.rs` and `fs/windows.rs` ask the system; feature `fs-raw`.

## Context

Larry refuses to keep state on Windows, because `std` cannot make a file only its owner opens there, nor name a file
as `(st_dev, st_ino)` does. The Director admitted `unsafe` on 2026-12-24 for a few new Windows-only files of
`lgwks_std`: private file permissions, folder access, process launch and the sandbox. The convention is the one of
2026-10-12 (INV-STD-UNSAFE-1). Nothing outside Windows gains `unsafe`.

## Decision

- **Made private, never made then restricted.** The mode or the access list goes in with the creating call. A name that
  exists is refused, a link included.
- **Checked through a handle.** The open does not follow a link in the last part of the name. The answer is about the
  object the returned handle holds, and a typed refusal names what failed.
- **The Windows list** is protected, so no parent adds to it. It names the user and the system account, and it names the
  user as owner. A directory's entries are inherited, so the log a database makes in it is private too.
- **The system account is named.** No list keeps it out, and services that open files as it would fail.
  Administrators are not named, and a list that names them is refused.
- **An elevated process.** What it makes here belongs to the user. What a library makes there with no owner named belongs
  to the Administrators group. `check` answers `Owner::Administrators` to a process whose token makes such files, and
  refuses the file to any other.
- **A volume without access lists** (FAT, exFAT) is refused before anything is made on it.
- **`FileId`** is the device and inode, or the volume serial number and the 128-bit file id. The link count is apart from
  it, since a new name for a file does not make it another file.
- A target that is neither Unix nor Windows answers `Unsupported`.

## Alternatives rejected

- Create, then set the list. Another account can open the file in between and keep its handle.
- The `icacls` tool. It restricts after the create, costs a process for each file, and its answer is translated text.
- `windows-sys`. A new dependency for seven functions, and its calls are as `unsafe` as these.
- A list that also names the Administrators group, as profile directories do. Every administrator could then read the
  state by opening it, with nothing taken or logged.
- The 64-bit file index. ReFS ids do not fit it.

## Consequences

An administrator can still take the files, as root can on Unix. A file an elevated process left without naming an
owner is refused to the same person's ordinary process. That person removes it or gives it back. A list is read in the
room Windows says it needs, up to the 64 KiB that a list can take; one that grows at every read is refused. A macOS
extended access list is not read. Nothing here narrows an existing object.

## Correspondence

Extends the convention of INV-STD-UNSAFE-1 to one more file. Beside ADR 0106, whose held directory stays Unix-only.

## Verification

`fs::windows::tests` drives every call against stand-ins under Miri (lane `miri-unsafe`) and, on a Windows host, the
live kernel (lane `windows-files`). `fs::private::acl::sim_acl` holds the decision to a model on every host.
`fs::private::tests` runs the interface on Linux, macOS and Windows. No test has a FAT volume; that refusal is proved
against the stand-in alone.
