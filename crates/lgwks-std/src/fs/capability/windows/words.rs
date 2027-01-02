//! The numbers of Microsoft's headers that the calls of a held directory take and
//! answer, under the names of this crate.

#![forbid(unsafe_code)]

use super::NtStatus;

/// `FILE_LIST_DIRECTORY`.
pub(super) const LIST_DIRECTORY: u32 = 0x1;
/// `FILE_ADD_FILE`, which on a file is `FILE_WRITE_DATA`. `NtFlushBuffersFileEx`
/// refuses a handle with "neither write or append access", so this one is enough;
/// the page of `FlushFileBuffers` names the wider `GENERIC_WRITE`.
pub(super) const ADD_FILE: u32 = 0x2;
/// `FILE_READ_ATTRIBUTES`.
pub(super) const READ_ATTRIBUTES: u32 = 0x80;
/// `FILE_WRITE_ATTRIBUTES`, what a hard link asks of the file it names.
pub(super) const WRITE_ATTRIBUTES: u32 = 0x100;
/// `DELETE`, what a removal and a rename ask.
pub(super) const DELETE: u32 = 0x1_0000;
/// `SYNCHRONIZE`, which `FILE_SYNCHRONOUS_IO_NONALERT` needs.
pub(super) const SYNCHRONIZE: u32 = 0x10_0000;
/// `FILE_GENERIC_READ`.
pub(super) const GENERIC_READ: u32 = 0x12_0089;
/// `FILE_GENERIC_WRITE`.
pub(super) const GENERIC_WRITE: u32 = 0x12_0116;
/// What reading a directory asks.
pub(super) const READ_DIRECTORY: u32 = LIST_DIRECTORY | READ_ATTRIBUTES | SYNCHRONIZE;

/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, as `std` opens.
pub(super) const SHARE_ALL: u32 = 0x7;
/// `FILE_FLAG_BACKUP_SEMANTICS`: `CreateFileW` may open a directory.
pub(super) const BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// `FILE_OPEN`: a name that is absent is refused.
pub(super) const OPEN: u32 = 1;
/// `FILE_CREATE`: a name that is set is refused.
pub(super) const CREATE: u32 = 2;
/// `FILE_OPEN_IF`: opened, or created when absent.
pub(super) const OPEN_OR_CREATE: u32 = 3;

/// `FILE_DIRECTORY_FILE`: only a directory.
pub(super) const ONLY_DIRECTORY: u32 = 0x1;
/// `FILE_SYNCHRONOUS_IO_NONALERT`: each call on the handle waits for its end.
pub(super) const SYNCHRONOUS: u32 = 0x20;
/// `FILE_OPEN_REPARSE_POINT`: a link is itself, never what it leads to.
pub(super) const OPEN_REPARSE_POINT: u32 = 0x20_0000;

/// `OBJ_CASE_INSENSITIVE`, as Win32 opens.
pub(super) const CASE_INSENSITIVE: u32 = 0x40;
/// `OBJ_DONT_REPARSE`: no reparse point is gone through.
pub(super) const DONT_REPARSE: u32 = 0x1000;

/// `FILE_ATTRIBUTE_DIRECTORY`.
pub(super) const ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_NORMAL`.
pub(super) const ATTRIBUTE_NORMAL: u32 = 0x80;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
pub(super) const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `STATUS_UNSUCCESSFUL`: here, a success that came without a handle.
pub(super) const STATUS_UNSUCCESSFUL: NtStatus = 0xC000_0001_u32.cast_signed();
/// `STATUS_INVALID_PARAMETER`: also a Windows that lacks `OBJ_DONT_REPARSE`.
pub(super) const STATUS_INVALID_PARAMETER: NtStatus = 0xC000_000D_u32.cast_signed();
/// `STATUS_DELETE_PENDING`: the name is being removed.
pub(super) const STATUS_DELETE_PENDING: NtStatus = 0xC000_0056_u32.cast_signed();
/// `STATUS_IO_REPARSE_TAG_NOT_HANDLED`: no driver here serves the tag.
pub(super) const STATUS_TAG_NOT_HANDLED: NtStatus = 0xC000_0279_u32.cast_signed();
/// `STATUS_REPARSE_POINT_ENCOUNTERED`: what `OBJ_DONT_REPARSE` answers.
pub(super) const STATUS_REPARSE_POINT: NtStatus = 0xC000_050B_u32.cast_signed();

/// `ERROR_FILE_NOT_FOUND`.
pub(super) const NOT_FOUND: i32 = 2;
/// `ERROR_ACCESS_DENIED`.
pub(super) const ACCESS_DENIED: i32 = 5;
/// `ERROR_NO_MORE_FILES`: the end of a listing.
pub(super) const NO_MORE_FILES: i32 = 18;
/// `ERROR_DIRECTORY`, as `ENOTDIR`.
pub(super) const NOT_A_DIRECTORY: i32 = 267;
/// `ERROR_DELETE_PENDING`.
pub(super) const DELETE_PENDING: i32 = 303;
/// `ERROR_DIRECTORY_NOT_SUPPORTED`, as `EISDIR`.
pub(super) const IS_A_DIRECTORY: i32 = 336;
/// `ERROR_CANT_ACCESS_FILE`: a file whose driver is absent.
pub(super) const CANNOT_ACCESS: i32 = 1920;
/// `ERROR_CANT_RESOLVE_FILENAME`, as the `ELOOP` of a link not followed. Windows
/// itself answers it where `OBJ_DONT_REPARSE` stopped an open at a held directory
/// that is a junction (measured, windows-latest, CI run 51649293795).
pub(super) const IS_A_LINK: i32 = 1921;
/// `ERROR_REPARSE_POINT_ENCOUNTERED`, the error named after the status that
/// Microsoft documents for the same.
pub(super) const MET_A_LINK: i32 = 4395;
/// What a file system without an operation answers: `ERROR_INVALID_FUNCTION`,
/// `ERROR_NOT_SUPPORTED`, `ERROR_INVALID_PARAMETER`. `std` falls back on these.
pub(super) const NO_SUCH_OPERATION: [i32; 3] = [1, 50, 87];

/// `FILE_TYPE_DISK`: not a pipe, not a console.
pub(super) const TYPE_DISK: u32 = 1;
/// `FSCTL_GET_REPARSE_POINT`.
pub(super) const GET_REPARSE_POINT: u32 = 0x9_00A8;

/// `FileRenameInformation`: the first byte is `ReplaceIfExists`.
pub(super) const RENAME: i32 = 10;
/// `FileLinkInformation`: the first byte is `ReplaceIfExists`.
pub(super) const LINK: i32 = 11;
/// `FileDispositionInformation`: one byte, `DeleteFile`.
pub(super) const DISPOSE: i32 = 13;
/// `FileDispositionInformationEx`: a word of flags.
pub(super) const DISPOSE_EX: i32 = 64;
/// `FileRenameInformationEx`: the first word is flags.
pub(super) const RENAME_EX: i32 = 65;
/// `FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS`, first with
/// `FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE`, then without, for a system that
/// knows the class and not that flag.
pub(super) const DISPOSE_NOW: [u32; 2] = [0x1 | 0x2 | 0x10, 0x1 | 0x2];
/// `FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS`, first with
/// `FILE_RENAME_IGNORE_READONLY_ATTRIBUTE`, then without.
pub(super) const RENAME_OVER: [u32; 2] = [0x1 | 0x2 | 0x40, 0x1 | 0x2];

/// `IO_REPARSE_TAG_AF_UNIX`: a socket (`<winnt.h>`).
pub(super) const TAG_AF_UNIX: u32 = 0x8000_0023;
/// `IO_REPARSE_TAG_LX_FIFO`, `_LX_CHR` and `_LX_BLK`: what the Linux subsystem
/// keeps on a Windows volume (MS-FSCC 2.1.2.1).
pub(super) const TAG_LX_FIFO: u32 = 0x8000_0024;
/// See [`TAG_LX_FIFO`].
pub(super) const TAG_LX_CHR: u32 = 0x8000_0025;
/// See [`TAG_LX_FIFO`].
pub(super) const TAG_LX_BLK: u32 = 0x8000_0026;
