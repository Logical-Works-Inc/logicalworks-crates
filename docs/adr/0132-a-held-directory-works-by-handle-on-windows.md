# ADR 0132: a held directory works by handle on Windows, and replaces and syncs on every system

Status: **proposed**, 2026-12-24.
The Director admitted the `unsafe` this needs on 2026-12-24 (see Context). The interface itself awaits acceptance.

Stakeholders: the Director; larry, which edits a person's files (larry#1068); every consumer that works in a
folder other programs may write.
Concerns: a link or junction swapped in at the wrong moment never leads a write out of the folder (CWE-59, CWE-367);
ordinary folders, cloud ones included, stay usable; no promise is made that Windows does not document; `unsafe` stays in
named files under one proof.
Requirements: R10, R11
Viewpoint: a process that opens a folder once and then names what is in it, while another process changes the names.
Elements and relations: `lgwks_std::fs::capability::Dir`, with `replace`, `sync`, `create_new_inherited`,
`create_dir_inherited` and `create_new_like` new;
`capability/windows.rs` asks the system, `capability/wide.rs` judges names and reads answers in safe code,
`capability/unix.rs` holds the Unix calls; ADR 0106 (publish), ADR 0129 (owner-only creates); feature `fs-raw`.

## Context

`Dir` answered `Unsupported` on Windows, so larry could not edit files there by handle. Win32 has no call that opens or
renames a name relative to a held directory. `NtCreateFile` and `NtSetInformationFile` do, and Microsoft documents both.
Larry also calls `renameat` and `fsync` itself, for want of a replace and a sync on `Dir`. The Director admitted
`unsafe` on 2026-12-24 for a few new Windows-only files, folder access named among them.

## Decision

- **One type, one contract.** `Dir` has the same calls, types and error kinds on Unix and Windows. The module docs hold
  the table of differences. Other targets answer `Unsupported`.
- **A name is one entry.** Before any call, Windows refuses what it reads as more: a separator, a colon, a wildcard, a
  control character, a trailing dot or space, a device name. A listing counts such names as unaddressable.
- **Open, then judge the handle.** Every open takes the name itself (`FILE_OPEN_REPARSE_POINT`) and goes through no
  reparse point on the way (`OBJ_DONT_REPARSE`), as `std` opens to remove a tree. What it is, is asked of the handle, so
  no later swap matters.
- **The held directory can become a junction** while it is empty, by any program that may write it. The second flag
  refuses it: on NTFS each open below such a directory was stopped by Windows itself (measured, windows-latest, CI run
  51649293795, error 1921). After such an answer the held directory is judged, and a link is `NotADirectory`, as for the
  calls that look first. A Windows that does not know the flag answers "invalid parameter"; it is asked again without
  it, once the held directory is seen to be no link. A rename, a hard link and a stated follow cannot carry the flag, so
  the held directory is asked just before each. What remains is the time between that look and the change. In it a
  program would have to move the source out, since Microsoft documents that a directory that is not empty cannot be made
  a junction.
- **A link is a name-surrogate tag**, as `std` has it: a symlink, a junction, a mount point. It is refused by each call
  that would go through it and removed as itself.
- **Other reparse tags are not links.** A cloud or deduplicated file is opened once more through its driver, with
  `OBJ_DONT_REPARSE`, under which the kernel stops at any link. With no driver, a directory is used as itself, since its
  names are its own, and a file is refused, since its bytes may be a stub.
- **Created with its protection.** Files and directories take the access list of ADR 0129 in the creating call. On a
  volume without lists the system drops it without an error, as Unix drops a mode on FAT. `fs::private` is the call that
  refuses there.
- **`replace`** renames one entry over another by the source's handle and names the held directory as the target, so a
  source that was moved away still lands inside. It has POSIX semantics where the volume has them. A link under the new
  name is replaced and not followed; NTFS does so to a junction too (measured, the same run).
- **`replace` puts only a directory over a directory**, as `rename(2)` does. NTFS keeps to that by itself. It refuses a file over
  a directory, refuses a directory over a file or over a full directory, and lets one replace an empty directory
  (measured, windows-latest, CI run 51652095739). Other volumes are unmeasured, and the errors differ from Unix. So the
  target is looked at just before the rename. A directory put there in between is left to the volume's answer,
  and so is a target this process may not look at. The right to delete what the directory holds is enough to replace it.
- **`create_new_inherited`** is `create_new` with the access any program's new file has there. On Unix that is `0666`
  less the umask, or what the directory's default access list says. On Windows it is the inherited access list, or the
  process's default one where nothing is inherited. Used on a file more private than its directory, this call would
  show the new content to others from its creation; the docs forbid that. `create_dir_inherited` is the same for a
  directory.
- **`create_new_like`** makes the file that `replace` then puts over an old one, as open as the old one. It takes the
  access from the old file's open handle, which may be for reading only. The owner is not copied.
- **On Windows the old list goes out in the creating call**, every entry as its bytes, with the flags that say which
  are inherited and whether the directory adds to the list. It is then read back from the new handle and compared.
  Windows kept the list in every case tried and merged nothing, also for an unprotected list in a folder that hands an
  entry down (measured, builds 26100.34034 and 26200.10251, CI runs 51735419444 and 51738402201). So a
  file that was moved here, or whose folder changed since, keeps its inherited entries as they were. The integrity label
  is neither copied nor compared.
- **Another list is never returned.** Microsoft documents that a parent's entries are merged into a list that is not
  protected ("DACL for a New Object"; MS-DTYP 2.5.3.4), so the read-back stays. Where the lists differ, the new file
  is opened again through its own handle, removed while it is empty, and the call answers `Unsupported`. That file
  exists for an instant with Windows' list, and nothing is ever written to it. An old list that cannot be read is an
  error, and then nothing is made.
- **On Unix the mode follows** on the new descriptor: the file starts at `0600`, takes the old group where the mode or
  a list tells that group from everyone, and gets the mode last, without the set-id and sticky bits. On Linux the
  POSIX access list is copied too, or the one the directory gave is taken away. The group bits of a file with a list
  show its mask, so the mode alone could make a wider file.
- **A group that this process may not give** (`EPERM`) is left out where there is no list: the group bits are cut to
  what everyone has, so `0664` becomes `0644` and `0640` becomes `0600`. The new file's group had everyone's rights
  before, and so gains nothing. Where the old group had less than everyone, as in `0604`, that would let it in, and
  the call fails.
- **Not for the files of `fs::private`.** In an elevated process the new file belongs to the Administrators group,
  since the owner is not copied.
- **A volume without POSIX semantics** (FAT) gets the older rename and delete, after the newer one was also tried
  without its read-only flag. The older rename refuses a target that is open or read-only and leaves it whole. That
  another program never finds the name absent is promised only for the newer one. The older delete lets a held name go
  when its last handle closes.
- **`publish_new`** is a hard link. A volume without them answers `Unsupported`; a rename that refuses a set name would
  keep the name but not ADR 0106's part. The handle for the flush is opened before the link, so a directory that cannot
  be flushed refuses before anything changes.
- **`sync`** is `fsync` on Unix and `FlushFileBuffers` on Windows, through a new handle with the right to add files,
  since a `Dir` is held for reading. `NtFlushBuffersFileEx` documents that write or append access is enough. No
  power-loss promise is made on Windows.

## Alternatives rejected

- `cap-std` or `windows-sys`. A new dependency for eight functions; the calls stay `unsafe` in the second.
- Refuse every reparse point, as `fs::private` does. A folder kept by OneDrive would be unusable.
- `FILE_OPEN_REPARSE_POINT` alone in the first open. It covers the last name only, so a held directory that was turned
  into a junction could be gone through.
- Set the old list on a new file by a second call (`SetKernelObjectSecurity`). It is a system call that this crate
  does not have, and the file would have to start narrower. The creating call keeps the list by itself where it was
  measured.
- Mark an unprotected list as protected, so that it is taken as told. The file would then not follow its directory.
- Copy the old file's access in `replace`. It would be a second change that can fail after the first, and what to copy
  differs by system; the caller says what the new file is when it makes it.
- Ask for the flush's write access when the `Dir` is opened. A folder one may only read could then not be opened.
- Win32 paths with a check before or after. The name can change between the two.

## Consequences

Each open costs one more question than a path open, and a driver's file one more open. A replace opens its target too.
An old Windows pays a second open each time. `replace` loses the old file's owner, access list, attributes, streams
and other hard links.

`create_new_like` keeps the access list. Where a Windows merges after all, it refuses, and the caller then chooses
another create or tells the person. On Unix a person who rewrites a file of a group they are not in takes that group's
extra rights away. On macOS and the BSDs it reads the mode and no access list. A program that opens a file without
sharing it blocks its replace and removal. A directory with an open file below it cannot be renamed. `sync` needs the
right to add files. A short name (`PROGRA~1`) is an ordinary name here and may denote a long one.

## Correspondence

Extends INV-STD-UNSAFE-1 to one more file and ADR 0106 to Windows. Uses the access list of ADR 0129. Beside ADR 0105,
whose `fs::replace` takes a path and writes the bytes too.

## Verification

Under Miri, `fs::capability::windows::tests` drives every call against stand-ins (lane `miri-unsafe`). The tests of
`fs::capability::tests` and `sim_swap` hold Linux, macOS and Windows to one contract. The last swaps a folder for a
link or junction by a seed (lane `windows-files` on Windows). In `windows::tests::live` the held folder itself becomes
a junction, and every call runs. On the stand-ins, `windows::tests::like` holds `create_new_like` to the told list.
Its `live` part asks Windows what it makes of a list in each case (run 51735419444). `sim_wide` holds the name rules
and both parsers to a model on every host. No test has a FAT volume, a cloud folder, an old Windows or a power loss:
the first three rest on stand-ins, and nothing is claimed of the last.
