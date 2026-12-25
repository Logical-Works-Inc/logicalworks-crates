//! [`super::Dir`] on Windows, through `ntdll` and `kernel32`
//! (INV-STD-UNSAFE-1, INV-FS-DIR-1, ADR 0132).
//!
//! Win32 has no call that opens, renames or links a name relative to a held
//! directory; `NtCreateFile` and `NtSetInformationFile` do, and Microsoft
//! documents both. The Director admitted `unsafe` for this on 2026-12-24, in a
//! few Windows-only files under the convention of 2026-10-12: direct system
//! calls only, behind FFI isolation, with a Miri proof.
//!
//! The isolation is this file:
//!
//! - one `extern "system"` block naming eight functions; nothing else is
//!   foreign;
//! - every call goes through [`Api`], a table of function pointers, so the
//!   tests drive these exact `unsafe` call sites against Rust stand-ins under
//!   the `miri-unsafe` gate lane;
//! - a handle this module opens is an [`Owned`] that closes once, on drop,
//!   unless it is handed whole to a [`File`], which then closes it once; every
//!   other handle is borrowed from a live one as an [`Open`];
//! - every buffer handed to the kernel is a live `#[repr(C)]` value of the size
//!   it declares, with every field set. Bytes between and after the fields are
//!   not set, and nothing here reads them. What the kernel writes is read as
//!   integers, or as plain bytes by the safe code of [`wide`](super::wide).
//!
//! # How a name is opened
//!
//! First as itself, with `FILE_OPEN_REPARSE_POINT`, which takes the name for what
//! it is, and `OBJ_DONT_REPARSE`, under which the kernel goes through no reparse
//! point on the way. The one way there is, is the held directory: another program
//! can turn it into a junction while it is empty. NTFS does look at it: with the
//! flag, Windows refused each open below such a directory (measured,
//! windows-latest, CI run 51649293795). `std` opens so to remove a tree
//! (`sys/fs/windows/remove_dir_all.rs`), and like it a Windows that does not know
//! the second flag is asked again without it; here only once the held directory
//! is seen to be no link.
//!
//! The handle then says what it holds, so no later swap of the name matters. A
//! link is refused. A reparse point that is no link belongs to a driver (cloud
//! files, deduplication), and only that driver can serve it, so it is opened once
//! more without `FILE_OPEN_REPARSE_POINT` and with `OBJ_DONT_REPARSE`. A directory
//! whose driver is absent is used as itself.
//!
//! # What cannot carry the flag
//!
//! A rename and a hard link find their target in the kernel, which takes no such
//! flag there, and a followed link must be followed. Before each, the held
//! directory is asked whether it is a link. For a rename or a link to be led out
//! after that, another program must, between that question and the change, move
//! the source out of the held directory, find the directory empty, and turn it
//! into a junction: Microsoft documents that a directory with anything in it
//! cannot be made one ("Reparse Points"). A Windows without the flag has the same
//! window in every call, less the need to move a source out.
//!
//! Constants and layouts are those of Microsoft's reference pages for the named
//! function or structure, of `<winternl.h>`, `<ntifs.h>` and `<winbase.h>`, and,
//! where it has them, of `std`'s `sys/pal/windows/c/windows_sys.rs`.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::mem::{ManuallyDrop, offset_of};
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};
use std::path::Path;

use super::super::private::acl::AccessList;
use super::super::windows::{SecurityBuffer, access_list, protection};
use super::list::Collector;
use super::wide::{self, Component};
use super::{Access, FileKind, ListLimits, Listing, OpenFlags, SymlinkPolicy, refused};

/// The handle a [`super::Dir`] holds; `std` closes it.
pub(super) type Held = File;

/// A kernel object handle (`HANDLE`).
type Handle = *mut c_void;
/// The Win32 `BOOL`: zero is false.
type Bool = i32;
/// `NTSTATUS`: a negative one is a failure.
type NtStatus = i32;

/// `FILE_LIST_DIRECTORY`.
const LIST_DIRECTORY: u32 = 0x1;
/// `FILE_ADD_FILE`, which on a file is `FILE_WRITE_DATA`. `NtFlushBuffersFileEx`
/// refuses a handle with "neither write or append access", so this one is enough;
/// the page of `FlushFileBuffers` names the wider `GENERIC_WRITE`.
const ADD_FILE: u32 = 0x2;
/// `FILE_READ_ATTRIBUTES`.
const READ_ATTRIBUTES: u32 = 0x80;
/// `FILE_WRITE_ATTRIBUTES`, what a hard link asks of the file it names.
const WRITE_ATTRIBUTES: u32 = 0x100;
/// `DELETE`, what a removal and a rename ask.
const DELETE: u32 = 0x1_0000;
/// `SYNCHRONIZE`, which `FILE_SYNCHRONOUS_IO_NONALERT` needs.
const SYNCHRONIZE: u32 = 0x10_0000;
/// `FILE_GENERIC_READ`.
const GENERIC_READ: u32 = 0x12_0089;
/// `FILE_GENERIC_WRITE`.
const GENERIC_WRITE: u32 = 0x12_0116;
/// What reading a directory asks.
const READ_DIRECTORY: u32 = LIST_DIRECTORY | READ_ATTRIBUTES | SYNCHRONIZE;

/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, as `std` opens.
const SHARE_ALL: u32 = 0x7;
/// `FILE_FLAG_BACKUP_SEMANTICS`: `CreateFileW` may open a directory.
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// `FILE_OPEN`: a name that is absent is refused.
const OPEN: u32 = 1;
/// `FILE_CREATE`: a name that is set is refused.
const CREATE: u32 = 2;
/// `FILE_OPEN_IF`: opened, or created when absent.
const OPEN_OR_CREATE: u32 = 3;

/// `FILE_DIRECTORY_FILE`: only a directory.
const ONLY_DIRECTORY: u32 = 0x1;
/// `FILE_SYNCHRONOUS_IO_NONALERT`: each call on the handle waits for its end.
const SYNCHRONOUS: u32 = 0x20;
/// `FILE_OPEN_REPARSE_POINT`: a link is itself, never what it leads to.
const OPEN_REPARSE_POINT: u32 = 0x20_0000;

/// `OBJ_CASE_INSENSITIVE`, as Win32 opens.
const CASE_INSENSITIVE: u32 = 0x40;
/// `OBJ_DONT_REPARSE`: no reparse point is gone through.
const DONT_REPARSE: u32 = 0x1000;

/// `FILE_ATTRIBUTE_DIRECTORY`.
const ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_NORMAL`.
const ATTRIBUTE_NORMAL: u32 = 0x80;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `STATUS_UNSUCCESSFUL`: here, a success that came without a handle.
const STATUS_UNSUCCESSFUL: NtStatus = 0xC000_0001_u32.cast_signed();
/// `STATUS_INVALID_PARAMETER`: also a Windows that lacks `OBJ_DONT_REPARSE`.
const STATUS_INVALID_PARAMETER: NtStatus = 0xC000_000D_u32.cast_signed();
/// `STATUS_DELETE_PENDING`: the name is being removed.
const STATUS_DELETE_PENDING: NtStatus = 0xC000_0056_u32.cast_signed();
/// `STATUS_IO_REPARSE_TAG_NOT_HANDLED`: no driver here serves the tag.
const STATUS_TAG_NOT_HANDLED: NtStatus = 0xC000_0279_u32.cast_signed();
/// `STATUS_REPARSE_POINT_ENCOUNTERED`: what `OBJ_DONT_REPARSE` answers.
const STATUS_REPARSE_POINT: NtStatus = 0xC000_050B_u32.cast_signed();

/// `ERROR_FILE_NOT_FOUND`.
const NOT_FOUND: i32 = 2;
/// `ERROR_ACCESS_DENIED`.
const ACCESS_DENIED: i32 = 5;
/// `ERROR_NO_MORE_FILES`: the end of a listing.
const NO_MORE_FILES: i32 = 18;
/// `ERROR_DIRECTORY`, as `ENOTDIR`.
const NOT_A_DIRECTORY: i32 = 267;
/// `ERROR_DELETE_PENDING`.
const DELETE_PENDING: i32 = 303;
/// `ERROR_DIRECTORY_NOT_SUPPORTED`, as `EISDIR`.
const IS_A_DIRECTORY: i32 = 336;
/// `ERROR_CANT_ACCESS_FILE`: a file whose driver is absent.
const CANNOT_ACCESS: i32 = 1920;
/// `ERROR_CANT_RESOLVE_FILENAME`, as the `ELOOP` of a link not followed. Windows
/// itself answers it where `OBJ_DONT_REPARSE` stopped an open at a held directory
/// that is a junction (measured, windows-latest, CI run 51649293795).
const IS_A_LINK: i32 = 1921;
/// `ERROR_REPARSE_POINT_ENCOUNTERED`, the error named after the status that
/// Microsoft documents for the same.
const MET_A_LINK: i32 = 4395;
/// What a file system without an operation answers: `ERROR_INVALID_FUNCTION`,
/// `ERROR_NOT_SUPPORTED`, `ERROR_INVALID_PARAMETER`. `std` falls back on these.
const NO_SUCH_OPERATION: [i32; 3] = [1, 50, 87];

/// `FILE_TYPE_DISK`: not a pipe, not a console.
const TYPE_DISK: u32 = 1;
/// `FSCTL_GET_REPARSE_POINT`.
const GET_REPARSE_POINT: u32 = 0x9_00A8;

/// `FileRenameInformation`: the first byte is `ReplaceIfExists`.
const RENAME: i32 = 10;
/// `FileLinkInformation`: the first byte is `ReplaceIfExists`.
const LINK: i32 = 11;
/// `FileDispositionInformation`: one byte, `DeleteFile`.
const DISPOSE: i32 = 13;
/// `FileDispositionInformationEx`: a word of flags.
const DISPOSE_EX: i32 = 64;
/// `FileRenameInformationEx`: the first word is flags.
const RENAME_EX: i32 = 65;
/// `FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS`, first with
/// `FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE`, then without, for a system that
/// knows the class and not that flag.
const DISPOSE_NOW: [u32; 2] = [0x1 | 0x2 | 0x10, 0x1 | 0x2];
/// `FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS`, first with
/// `FILE_RENAME_IGNORE_READONLY_ATTRIBUTE`, then without.
const RENAME_OVER: [u32; 2] = [0x1 | 0x2 | 0x40, 0x1 | 0x2];

/// `IO_REPARSE_TAG_AF_UNIX`: a socket (`<winnt.h>`).
const TAG_AF_UNIX: u32 = 0x8000_0023;
/// `IO_REPARSE_TAG_LX_FIFO`, `_LX_CHR` and `_LX_BLK`: what the Linux subsystem
/// keeps on a Windows volume (MS-FSCC 2.1.2.1).
const TAG_LX_FIFO: u32 = 0x8000_0024;
/// See [`TAG_LX_FIFO`].
const TAG_LX_CHR: u32 = 0x8000_0025;
/// See [`TAG_LX_FIFO`].
const TAG_LX_BLK: u32 = 0x8000_0026;

/// `UNICODE_STRING`.
#[repr(C)]
struct UnicodeString {
    /// `Length`, in bytes.
    length: u16,
    /// `MaximumLength`, in bytes.
    maximum: u16,
    /// `Buffer`; the kernel only reads it.
    buffer: *mut u16,
}

/// `OBJECT_ATTRIBUTES`.
#[repr(C)]
struct ObjectAttributes {
    /// `Length`, of this structure.
    length: u32,
    /// `RootDirectory`: what the name is resolved from.
    root: Handle,
    /// `ObjectName`.
    name: *const UnicodeString,
    /// `Attributes`: `OBJ_*`. Without `OBJ_INHERIT` no child gets the handle.
    attributes: u32,
    /// `SecurityDescriptor`, or null for the directory's own rules.
    descriptor: *const c_void,
    /// `SecurityQualityOfService`: null.
    quality: *const c_void,
}

/// `OBJECT_ATTRIBUTES.Length`: six words, asserted below.
#[cfg(target_pointer_width = "64")]
const OBJECT_ATTRIBUTES_LENGTH: u32 = 48;
/// `OBJECT_ATTRIBUTES.Length`: six words, asserted below.
#[cfg(target_pointer_width = "32")]
const OBJECT_ATTRIBUTES_LENGTH: u32 = 24;

/// `IO_STATUS_BLOCK`, unread: the calls return the same status.
#[repr(C)]
struct IoStatusBlock {
    /// `Status`, a union with a pointer.
    status: usize,
    /// `Information`.
    information: usize,
}

impl IoStatusBlock {
    /// The zeroed block a call fills.
    const EMPTY: Self = Self {
        status: 0,
        information: 0,
    };
}

/// `FILE_BASIC_INFO`.
#[repr(C)]
struct BasicInformation {
    /// `CreationTime`, `LastAccessTime`, `LastWriteTime`, `ChangeTime` (unread).
    _times: [i64; 4],
    /// `FileAttributes`.
    attributes: u32,
}

/// `FILE_ATTRIBUTE_TAG_INFO`.
#[repr(C)]
struct TagInformation {
    /// `FileAttributes` (unread).
    _attributes: u32,
    /// `ReparseTag`.
    tag: u32,
}

/// `FILE_RENAME_INFORMATION` and `FILE_LINK_INFORMATION`, which share a layout,
/// with room for the longest name.
#[repr(C)]
struct NameInformation {
    /// `Flags`, a union with the byte `ReplaceIfExists`.
    flags: u32,
    /// `RootDirectory`: the directory the new name is made in.
    root: Handle,
    /// `FileNameLength`, in bytes.
    length: u32,
    /// `FileName`.
    name: [u16; wide::LONGEST],
}

/// How many bytes of entries one call reads.
const LISTING_BYTES: usize = 16 * 1024;

/// Room for entries of `FILE_FULL_DIR_INFO`, whose times ask for this alignment.
#[repr(C, align(8))]
struct ListingBuffer {
    /// The bytes.
    bytes: [u8; LISTING_BYTES],
}

/// Room for `REPARSE_DATA_BUFFER`: `MAXIMUM_REPARSE_DATA_BUFFER_SIZE`.
#[repr(C, align(8))]
struct ReparseBuffer {
    /// The bytes.
    bytes: [u8; 16 * 1024],
}

// The layouts, held to the headers at compile time. `FILE_FULL_DIR_INFO` is read
// by offset in `wide`.
const _: () = {
    assert!(size_of::<BasicInformation>() == 40, "FILE_BASIC_INFO");
    assert!(size_of::<TagInformation>() == 8, "FILE_ATTRIBUTE_TAG_INFO");
    assert!(
        size_of::<IoStatusBlock>() == size_of::<[usize; 2]>(),
        "IO_STATUS_BLOCK"
    );
    assert!(size_of::<ListingBuffer>() == LISTING_BYTES, "its bytes");
    assert!(size_of::<ReparseBuffer>() == 16 * 1024, "its bytes");
    assert!(
        offset_of!(NameInformation, root) == size_of::<usize>(),
        "RootDirectory"
    );
    assert!(
        offset_of!(NameInformation, length) == size_of::<[usize; 2]>(),
        "FileNameLength"
    );
    assert!(
        offset_of!(NameInformation, name) == size_of::<[usize; 2]>().saturating_add(4),
        "FileName"
    );
    assert!(
        offset_of!(UnicodeString, buffer) == size_of::<usize>(),
        "Buffer"
    );
    assert!(
        size_of::<UnicodeString>() == size_of::<[usize; 2]>(),
        "UNICODE_STRING"
    );
    assert!(
        size_of::<ObjectAttributes>() == size_of::<[usize; 6]>(),
        "OBJECT_ATTRIBUTES"
    );
};

/// A fixed-size answer of `GetFileInformationByHandleEx`.
///
/// # Safety
///
/// The type is `#[repr(C)]`, each of its fields is an integer or an array of
/// them, so whatever the kernel writes is a value of it, and it is laid out and
/// aligned as [`Self::CLASS`] answers.
unsafe trait Answer {
    /// Its `FILE_INFO_BY_HANDLE_CLASS`.
    const CLASS: i32;
    /// The zeroed value the call fills.
    const EMPTY: Self;
}

// SAFETY: `FILE_BASIC_INFO`, four `LARGE_INTEGER`s and a word: integers alone.
unsafe impl Answer for BasicInformation {
    const CLASS: i32 = 0;
    const EMPTY: Self = Self {
        _times: [0; 4],
        attributes: 0,
    };
}

// SAFETY: `FILE_ATTRIBUTE_TAG_INFO`, two words: integers alone.
unsafe impl Answer for TagInformation {
    const CLASS: i32 = 9;
    const EMPTY: Self = Self {
        _attributes: 0,
        tag: 0,
    };
}

// SAFETY: bytes, aligned as `FILE_FULL_DIR_INFO`, which the class writes into
// as many bytes as it is told of.
unsafe impl Answer for ListingBuffer {
    /// `FileFullDirectoryInfo`: from where the handle's last listing ended.
    const CLASS: i32 = 14;
    const EMPTY: Self = Self {
        bytes: [0; LISTING_BYTES],
    };
}

/// The calls this module makes, as pointers, so the tests drive the same
/// `unsafe` call sites against stand-ins.
struct Api {
    /// `NtCreateFile(handle, access, object, status, allocation, attributes,
    /// share, disposition, options, extended, extended_len)`.
    create_file: unsafe extern "system" fn(
        *mut Handle,
        u32,
        *const ObjectAttributes,
        *mut IoStatusBlock,
        *const i64,
        u32,
        u32,
        u32,
        u32,
        *const c_void,
        u32,
    ) -> NtStatus,
    /// `NtSetInformationFile(handle, status, information, size, class)`.
    set_information:
        unsafe extern "system" fn(Handle, *mut IoStatusBlock, *const c_void, u32, i32) -> NtStatus,
    /// `RtlNtStatusToDosError(status)`.
    dos_error: unsafe extern "system" fn(NtStatus) -> u32,
    /// `CloseHandle(handle)`.
    close_handle: unsafe extern "system" fn(Handle) -> Bool,
    /// `GetFileInformationByHandleEx(handle, class, buffer, size)`.
    file_information: unsafe extern "system" fn(Handle, i32, *mut c_void, u32) -> Bool,
    /// `GetFileType(handle)`.
    file_type: unsafe extern "system" fn(Handle) -> u32,
    /// `DeviceIoControl(handle, code, input, input_len, output, output_len,
    /// written, overlapped)`.
    control: unsafe extern "system" fn(
        Handle,
        u32,
        *const c_void,
        u32,
        *mut c_void,
        u32,
        *mut u32,
        *mut c_void,
    ) -> Bool,
    /// `FlushFileBuffers(handle)`.
    flush: unsafe extern "system" fn(Handle) -> Bool,
    /// The error the last failed Win32 call left (`GetLastError`).
    last_error: fn() -> io::Error,
    /// The owner-only access list of a new directory (`true`) or file.
    protection: fn(bool) -> io::Result<SecurityBuffer>,
    /// The access list of what an open handle holds.
    access_list: fn(BorrowedHandle<'_>) -> io::Result<AccessList>,
}

// SAFETY (declaration): each function is `ntdll`'s or `kernel32`'s, with the
// signature `<winternl.h>`, `<ntifs.h>`, `<handleapi.h>`, `<winbase.h>`,
// `<fileapi.h>` and `<ioapiset.h>` declare, in the `system` (stdcall on x86, C
// on x64/arm64) convention.
#[link(name = "ntdll")]
#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "NtCreateFile"]
    fn nt_create_file(
        handle: *mut Handle,
        access: u32,
        object: *const ObjectAttributes,
        status: *mut IoStatusBlock,
        allocation: *const i64,
        attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        extended: *const c_void,
        extended_len: u32,
    ) -> NtStatus;
    #[link_name = "NtSetInformationFile"]
    fn nt_set_information_file(
        handle: Handle,
        status: *mut IoStatusBlock,
        information: *const c_void,
        size: u32,
        class: i32,
    ) -> NtStatus;
    #[link_name = "RtlNtStatusToDosError"]
    fn rtl_nt_status_to_dos_error(status: NtStatus) -> u32;
    #[link_name = "CloseHandle"]
    fn close_handle(handle: Handle) -> Bool;
    #[link_name = "GetFileInformationByHandleEx"]
    fn get_file_information_by_handle_ex(
        handle: Handle,
        class: i32,
        buffer: *mut c_void,
        size: u32,
    ) -> Bool;
    #[link_name = "GetFileType"]
    fn get_file_type(handle: Handle) -> u32;
    #[link_name = "DeviceIoControl"]
    fn device_io_control(
        handle: Handle,
        code: u32,
        input: *const c_void,
        input_len: u32,
        output: *mut c_void,
        output_len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;
    #[link_name = "FlushFileBuffers"]
    fn flush_file_buffers(handle: Handle) -> Bool;
}

/// The real kernel.
const NATIVE: Api = Api {
    create_file: nt_create_file,
    set_information: nt_set_information_file,
    dos_error: rtl_nt_status_to_dos_error,
    close_handle,
    file_information: get_file_information_by_handle_ex,
    file_type: get_file_type,
    control: device_io_control,
    flush: flush_file_buffers,
    last_error: io::Error::last_os_error,
    protection,
    access_list,
};

/// A handle this module opened, closed exactly once when dropped.
struct Owned<'api> {
    /// The table the handle was opened through, which closes it.
    api: &'api Api,
    /// The open handle: never null.
    handle: Handle,
}

impl Drop for Owned<'_> {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful open through `api` and is
        // closed here once; a failed close has nothing left to release.
        let _closed = unsafe { (self.api.close_handle)(self.handle) };
    }
}

impl Owned<'_> {
    /// This handle, borrowed for a call.
    fn open(&self) -> Open<'_> {
        Open {
            api: self.api,
            handle: self.handle,
        }
    }

    /// The handle as a [`File`], which closes it from here on.
    fn into_file(self) -> File {
        let kept = ManuallyDrop::new(self);
        // SAFETY: `handle` is an open handle this value alone owns, and `kept`
        // never runs the drop that would close it a second time.
        let handle = unsafe { OwnedHandle::from_raw_handle(kept.handle) };
        File::from(handle)
    }
}

/// An open handle borrowed from the [`File`] or [`Owned`] that closes it, which
/// outlives `'held`.
#[derive(Clone, Copy)]
struct Open<'held> {
    /// The table the calls go through.
    api: &'held Api,
    /// The open handle.
    handle: Handle,
}

impl<'held> Open<'held> {
    /// The handle `file` holds.
    fn of(api: &'held Api, file: &'held File) -> Self {
        Self {
            api,
            handle: file.as_raw_handle(),
        }
    }
}

/// The size of `T` as the kernel takes it.
fn size_of_u32<T>() -> io::Result<u32> {
    u32::try_from(size_of::<T>()).map_err(io::Error::other)
}

/// Runs `call`, a Win32 function that answers zero when it fails.
fn win32(api: &Api, call: impl FnOnce() -> Bool) -> io::Result<()> {
    if call() == 0 {
        return refused((api.last_error)());
    }
    Ok(())
}

/// The error a failed `status` stands for, as `std` reads it: "delete pending"
/// keeps its own code, where the system's table answers "access denied".
fn status_error(api: &Api, status: NtStatus) -> io::Error {
    if status == STATUS_DELETE_PENDING {
        return io::Error::from_raw_os_error(DELETE_PENDING);
    }
    // SAFETY: the function takes any status and reads nothing else.
    let code = unsafe { (api.dos_error)(status) };
    io::Error::from_raw_os_error(code.cast_signed())
}

/// Whether `error` says that the file system lacks the operation.
fn is_missing(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| NO_SUCH_OPERATION.contains(&code))
}

/// What one open asks for.
#[derive(Clone, Copy)]
struct Ask<'ask> {
    /// The access mask.
    access: u32,
    /// `FILE_OPEN`, `FILE_CREATE` or `FILE_OPEN_IF`.
    disposition: u32,
    /// The `FILE_*` options; [`SYNCHRONOUS`] is added.
    options: u32,
    /// The `OBJ_*` attributes; [`CASE_INSENSITIVE`] is added.
    object: u32,
    /// The access list of what is created.
    protection: Option<&'ask SecurityBuffer>,
}

impl Ask<'_> {
    /// An open of what a name itself denotes, with `access`, through nothing.
    const fn itself(access: u32) -> Self {
        Self {
            access: access | READ_ATTRIBUTES | SYNCHRONIZE,
            disposition: OPEN,
            options: OPEN_REPARSE_POINT,
            object: DONT_REPARSE,
            protection: None,
        }
    }
}

/// Opens `name` relative to `directory`, or answers the kernel's refusal.
fn open_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    ask: Ask<'_>,
) -> Result<Owned<'api>, NtStatus> {
    let units = name.units();
    let bytes = name.bytes();
    let text = UnicodeString {
        length: bytes,
        maximum: bytes,
        buffer: units.as_ptr().cast_mut(),
    };
    let object = ObjectAttributes {
        length: OBJECT_ATTRIBUTES_LENGTH,
        root: directory.handle,
        name: &raw const text,
        attributes: CASE_INSENSITIVE | ask.object,
        descriptor: ask
            .protection
            .map_or(std::ptr::null(), SecurityBuffer::pointer),
        quality: std::ptr::null(),
    };
    let mut handle: Handle = std::ptr::null_mut();
    let mut block = IoStatusBlock::EMPTY;
    // SAFETY: `directory.handle` is open. `object`, the `text` it names, the
    // `units` that names and the self-relative access list are live and only
    // read; `text` counts the bytes of `units`. `handle` and `block` are live
    // and written; the null allocation and attributes are "none".
    let status = unsafe {
        (directory.api.create_file)(
            &raw mut handle,
            ask.access,
            &raw const object,
            &raw mut block,
            std::ptr::null(),
            ATTRIBUTE_NORMAL,
            SHARE_ALL,
            ask.disposition,
            ask.options | SYNCHRONOUS,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        Err(status)
    } else if handle.is_null() {
        Err(STATUS_UNSUCCESSFUL)
    } else {
        Ok(Owned {
            api: directory.api,
            handle,
        })
    }
}

/// [`open_at`], with the refusal as an error, and asked again without
/// `OBJ_DONT_REPARSE` by a Windows that does not know it. A held directory that
/// has become a link is refused as one.
fn open_one<'api>(
    directory: &Open<'api>,
    name: &Component,
    ask: Ask<'_>,
) -> io::Result<Owned<'api>> {
    let status = match open_at(directory, name, ask) {
        Ok(owned) => return Ok(owned),
        Err(status) => status,
    };
    let error = status_error(directory.api, status);
    let unknown = status == STATUS_INVALID_PARAMETER && ask.object & DONT_REPARSE != 0;
    // The name itself is not gone through, so what stopped the open is the held
    // directory, if it is a link now. Any other cause keeps its own error.
    let stopped = matches!(error.raw_os_error(), Some(IS_A_LINK | MET_A_LINK));
    if unknown || stopped {
        no_link_held(directory)?;
    }
    if !unknown {
        return refused(error);
    }
    open_at(directory, name, Ask { object: 0, ..ask })
        .or_else(|status| refused(status_error(directory.api, status)))
}

/// Refuses a held directory that another program has turned into a link: the
/// check just before a call that cannot carry `OBJ_DONT_REPARSE`.
fn no_link_held(directory: &Open<'_>) -> io::Result<()> {
    if traced(Facts::of(directory))?.is_link() {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(())
}

/// One fixed-size answer about the object `open` holds.
fn answer<T: Answer>(open: &Open<'_>, found: &mut T) -> io::Result<()> {
    let size = size_of_u32::<T>()?;
    let buffer = std::ptr::from_mut(found).cast::<c_void>();
    // SAFETY: `open.handle` is open; `buffer` points at a live value of the
    // `size` bytes named, which by the contract of `Answer` is laid out as the
    // class `T::CLASS` answers and holds whatever is written.
    let read = unsafe { (open.api.file_information)(open.handle, T::CLASS, buffer, size) };
    if read == 0 {
        // Not traced: the end of a listing is one of these.
        Err((open.api.last_error)())
    } else {
        Ok(())
    }
}

/// What an open handle holds.
#[derive(Clone, Copy, Debug)]
struct Facts {
    /// It is a directory; a link to one is, too.
    directory: bool,
    /// Its reparse tag, when it is a reparse point.
    tag: Option<u32>,
}

impl Facts {
    /// Reads them. The tag is asked for only where there is one: FAT refuses
    /// the question.
    fn of(open: &Open<'_>) -> io::Result<Self> {
        let mut basic = BasicInformation::EMPTY;
        answer(open, &mut basic)?;
        let tag = if basic.attributes & ATTRIBUTE_REPARSE_POINT == 0 {
            None
        } else {
            let mut found = TagInformation::EMPTY;
            answer(open, &mut found)?;
            Some(found.tag)
        };
        Ok(Self {
            directory: basic.attributes & ATTRIBUTE_DIRECTORY != 0,
            tag,
        })
    }

    /// Whether it is a directory and no link to one.
    fn is_real_directory(self) -> bool {
        self.directory && !self.is_link()
    }

    /// Whether it stands for another name: a symlink, a junction, a mount point.
    fn is_link(self) -> bool {
        self.tag.is_some_and(wide::is_link)
    }

    /// Its kind, in the terms both systems share.
    fn kind(self) -> FileKind {
        match self.tag {
            Some(tag) if wide::is_link(tag) => FileKind::Symlink,
            Some(TAG_AF_UNIX) => FileKind::Socket,
            Some(TAG_LX_FIFO) => FileKind::Fifo,
            Some(TAG_LX_CHR) => FileKind::CharDevice,
            Some(TAG_LX_BLK) => FileKind::BlockDevice,
            _ if self.directory => FileKind::Directory,
            _ => FileKind::File,
        }
    }
}

/// Opens `name` without following it, and says what it is. What a driver serves
/// is opened through that driver; a link comes back as itself, for the caller to
/// refuse. `ask` opens the name itself.
fn open_judged<'api>(
    directory: &Open<'api>,
    name: &Component,
    ask: Ask<'_>,
) -> io::Result<(Owned<'api>, Facts)> {
    let itself = open_one(directory, name, ask)?;
    let facts = traced(Facts::of(&itself.open()))?;
    if facts.tag.is_none() || facts.is_link() {
        return Ok((itself, facts));
    }
    let served = Ask {
        disposition: OPEN,
        options: ask.options & !OPEN_REPARSE_POINT,
        object: DONT_REPARSE,
        protection: None,
        ..ask
    };
    match open_at(directory, name, served) {
        Ok(served) => {
            // Asked anew: the name may denote another object by now.
            let facts = traced(Facts::of(&served.open()))?;
            Ok((served, facts))
        }
        // No driver took the tag, or this Windows has no `OBJ_DONT_REPARSE`. A
        // directory's names are its own all the same; a file's bytes are not.
        Err(STATUS_REPARSE_POINT | STATUS_TAG_NOT_HANDLED | STATUS_INVALID_PARAMETER) => {
            if facts.directory {
                Ok((itself, facts))
            } else {
                refused(io::Error::from_raw_os_error(CANNOT_ACCESS))
            }
        }
        Err(status) => refused(status_error(directory.api, status)),
    }
}

/// `result`, its error traced as a refusal.
fn traced<T>(result: io::Result<T>) -> io::Result<T> {
    result.or_else(refused)
}

/// The directory `name` below `directory`, or `directory` itself anew when
/// `name` is [`Component::itself`]; never through a link.
fn directory_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    access: u32,
) -> io::Result<Owned<'api>> {
    let mut ask = Ask::itself(access);
    ask.options |= ONLY_DIRECTORY;
    let (owned, facts) = open_judged(directory, name, ask)?;
    if facts.is_link() || !facts.directory {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(owned)
}

/// The access an entry is opened with. Attributes are always readable, since the
/// handle is asked what it holds.
const fn entry_access(access: Access) -> u32 {
    match access {
        Access::ReadWrite => GENERIC_READ | GENERIC_WRITE,
        Access::Write => GENERIC_WRITE,
        // `Neither` is refused by `OpenFlags::validate`.
        Access::Read | Access::Neither => GENERIC_READ,
    }
}

/// The regular file `name` under `flags`, not truncated yet.
fn entry_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    flags: OpenFlags,
) -> io::Result<Owned<'api>> {
    let list = if flags.create {
        Some((directory.api.protection)(false)?)
    } else {
        None
    };
    let mut ask = Ask::itself(entry_access(flags.access));
    if flags.create {
        ask.disposition = OPEN_OR_CREATE;
        ask.protection = list.as_ref();
    }
    let (owned, facts) = if flags.symlinks == SymlinkPolicy::FollowFinal {
        // Stated by the caller, for the name alone; never with `create`.
        ask.options = 0;
        ask.object = 0;
        no_link_held(directory)?;
        let owned = open_one(directory, name, ask)?;
        let facts = traced(Facts::of(&owned.open()))?;
        (owned, facts)
    } else {
        open_judged(directory, name, ask)?
    };
    if flags.symlinks == SymlinkPolicy::NoFollow && facts.is_link() {
        return refused(io::Error::from_raw_os_error(IS_A_LINK));
    }
    if facts.directory && (flags.access != Access::Read || flags.create) {
        return refused(io::Error::from_raw_os_error(IS_A_DIRECTORY));
    }
    // SAFETY: `owned.handle` is open, and the call takes nothing else.
    let served_by = unsafe { (directory.api.file_type)(owned.handle) };
    let kind = facts.kind();
    if kind != FileKind::File || served_by != TYPE_DISK {
        return refused(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("open_entry opens regular files only; this is a {kind:?} of type {served_by}"),
        ));
    }
    Ok(owned)
}

/// What a create makes.
#[derive(Clone, Copy)]
enum New<'told> {
    /// A file, its owner's alone.
    OwnersFile,
    /// A file with the access list its directory gives: no descriptor is told.
    InheritingFile,
    /// A file told this access list.
    ToldFile(&'told SecurityBuffer),
    /// A directory, its owner's alone.
    OwnersDirectory,
    /// A directory with the access list its parent gives.
    InheritingDirectory,
}

/// A new object `name`, or a refusal when the name is set.
///
/// A file is not asked for as "no directory": the kernel would answer "access
/// denied" when the name is a directory's, not "exists".
fn create_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    access: u32,
    new: New<'_>,
) -> io::Result<Owned<'api>> {
    let owners;
    let list = match new {
        New::OwnersFile | New::OwnersDirectory => {
            owners = (directory.api.protection)(matches!(new, New::OwnersDirectory))?;
            Some(&owners)
        }
        New::ToldFile(told) => Some(told),
        New::InheritingFile | New::InheritingDirectory => None,
    };
    let mut ask = Ask::itself(access);
    ask.disposition = CREATE;
    ask.protection = list;
    if matches!(new, New::OwnersDirectory | New::InheritingDirectory) {
        ask.options |= ONLY_DIRECTORY;
    }
    open_one(directory, name, ask)
}

/// The access list of what `open` holds.
fn list_of(open: &Open<'_>) -> io::Result<AccessList> {
    // SAFETY: `open.handle` is open for as long as `open` is borrowed, and it is
    // neither null nor closed here.
    let handle = unsafe { BorrowedHandle::borrow_raw(open.handle) };
    (open.api.access_list)(handle)
}

/// Refuses what is not a regular file of a disk. A pipe is asked for nothing but
/// its type, since the other question may wait for its peer.
fn is_regular_file(open: &Open<'_>) -> io::Result<()> {
    // SAFETY: `open.handle` is open, and the call takes nothing else.
    let served_by = unsafe { (open.api.file_type)(open.handle) };
    if served_by == TYPE_DISK {
        match traced(Facts::of(open))?.kind() {
            FileKind::File => return Ok(()),
            FileKind::Directory => {
                return refused(io::Error::from_raw_os_error(IS_A_DIRECTORY));
            }
            FileKind::Symlink => return refused(io::Error::from_raw_os_error(IS_A_LINK)),
            FileKind::Fifo
            | FileKind::CharDevice
            | FileKind::BlockDevice
            | FileKind::Socket
            | FileKind::Unknown => {}
        }
    }
    refused(io::Error::new(
        io::ErrorKind::Unsupported,
        "only a regular file has an access list to take",
    ))
}

/// A new file `name` with the access list of the file `old` holds, told in the
/// creating call and read back from the new handle.
///
/// Windows kept every list it was told, an unprotected one in a folder that hands
/// down an entry included (measured, builds 26100.34034 and 26200.10251). Microsoft
/// documents a merge with the parent's entries there ("DACL for a New Object"), so
/// the list is still read back. A file with another one is removed, still empty,
/// and this is an error.
fn create_like_at<'api>(
    directory: &Open<'api>,
    name: &Component,
    old: &Open<'_>,
) -> io::Result<Owned<'api>> {
    is_regular_file(old)?;
    let wanted = list_of(old)?;
    let Some(told) = wanted.descriptor() else {
        return refused(io::Error::new(
            io::ErrorKind::InvalidData,
            "the access list of the old file does not fit a list",
        ));
    };
    let told = SecurityBuffer::of(&told);
    let made = create_at(directory, name, GENERIC_WRITE, New::ToldFile(&told))?;
    let error = match list_of(&made.open()) {
        Ok(got) => match wanted.lost_in(&got) {
            None => return Ok(made),
            Some(lost) => io::Error::new(
                io::ErrorKind::Unsupported,
                format!("Windows gave the new file another access list than the old one's: {lost}"),
            ),
        },
        Err(error) => error,
    };
    // The file itself is opened anew, so no other that has taken its name goes.
    let removed = open_at(&made.open(), &Component::itself(), Ask::itself(DELETE))
        .map_err(|status| status_error(directory.api, status))
        .and_then(|file| dispose(&file.open()));
    refused(match removed {
        Ok(()) => error,
        Err(left) => io::Error::new(
            error.kind(),
            format!("{error}; and the new file, which is empty, is still there: {left}"),
        ),
    })
}

/// What became of a change the file system did not refuse.
enum Change {
    /// It is made.
    Made,
    /// The file system lacks the operation, by this answer; nothing changed.
    Missing(io::Error),
}

impl Change {
    /// The change, where no other form is left to try.
    fn made(self) -> io::Result<()> {
        match self {
            Self::Made => Ok(()),
            Self::Missing(error) => refused(error),
        }
    }
}

/// Changes the object `open` holds by the class `class`, told `information`.
fn set<T>(open: &Open<'_>, class: i32, information: &T) -> io::Result<Change> {
    let size = size_of_u32::<T>()?;
    let mut block = IoStatusBlock::EMPTY;
    // SAFETY: `open.handle` is open; `information` is a live value of the `size`
    // bytes named, laid out as `class` asks and only read; `block` is live.
    let status = unsafe {
        (open.api.set_information)(
            open.handle,
            &raw mut block,
            std::ptr::from_ref(information).cast::<c_void>(),
            size,
            class,
        )
    };
    if status >= 0 {
        return Ok(Change::Made);
    }
    let error = status_error(open.api, status);
    if is_missing(&error) {
        Ok(Change::Missing(error))
    } else {
        refused(error)
    }
}

/// Makes `change` in the first of `forms` that the file system has, or answers
/// `false` where it has neither.
fn newest(forms: [u32; 2], mut change: impl FnMut(u32) -> io::Result<Change>) -> io::Result<bool> {
    for flags in forms {
        if matches!(change(flags)?, Change::Made) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Removes the name `open` was opened by. Where the file system has no POSIX
/// delete (FAT), the older one: a name that is held elsewhere then goes when the
/// last handle does.
fn dispose(open: &Open<'_>) -> io::Result<()> {
    if newest(DISPOSE_NOW, |flags| set(open, DISPOSE_EX, &flags))? {
        return Ok(());
    }
    set(open, DISPOSE, &1_u8)?.made()
}

/// Removes `name` itself, a directory or, when `is_directory` is false, anything
/// else. A link is no directory, whatever it leads to.
fn remove_at(directory: &Open<'_>, name: &Component, is_directory: bool) -> io::Result<()> {
    let owned = open_one(directory, name, Ask::itself(DELETE))?;
    let facts = traced(Facts::of(&owned.open()))?;
    let found = facts.is_real_directory();
    if found != is_directory {
        return refused(io::Error::from_raw_os_error(if found {
            IS_A_DIRECTORY
        } else {
            NOT_A_DIRECTORY
        }));
    }
    dispose(&owned.open())
}

/// What a rename or a link is told: `flags`, and `name` in `directory`. The
/// directory is always named, so an object that has been moved away meanwhile
/// still gets its new name here.
fn named(directory: &Open<'_>, name: &Component, flags: u32) -> Box<NameInformation> {
    let mut told = Box::new(NameInformation {
        flags,
        root: directory.handle,
        length: u32::from(name.bytes()),
        name: [0; wide::LONGEST],
    });
    for (slot, unit) in told.name.iter_mut().zip(name.units()) {
        *slot = *unit;
    }
    told
}

/// Gives what `source` holds the name `name` in `directory`, by the class
/// `class`, told `flags`; the directory is asked first whether it is a link. A
/// failure of that question is an error, never a missing operation.
fn set_name(
    source: &Open<'_>,
    directory: &Open<'_>,
    name: &Component,
    (class, flags): (i32, u32),
) -> io::Result<Change> {
    let told = named(directory, name, flags);
    no_link_held(directory)?;
    set(source, class, &*told)
}

/// Renames `from` over `to`, both in `directory`. A directory takes the name of a
/// directory alone, and anything else never does, as `rename(2)` has it.
///
/// NTFS keeps to that by itself (measured, CI run 51652095739); for the errors of
/// Unix, and for other volumes, the target is looked at first. Another program can
/// put a directory there between the look and the rename, and a target that this
/// process may not look at can still be its to replace, by its right to delete what
/// the directory holds: in both the file system answers.
fn replace_at(directory: &Open<'_>, from: &Component, to: &Component) -> io::Result<()> {
    let owned = open_one(directory, from, Ask::itself(DELETE))?;
    let moved = traced(Facts::of(&owned.open()))?.is_real_directory();
    match open_one(directory, to, Ask::itself(0)) {
        Ok(target) => {
            let found = traced(Facts::of(&target.open()))?.is_real_directory();
            if found != moved {
                return refused(io::Error::from_raw_os_error(if found {
                    IS_A_DIRECTORY
                } else {
                    NOT_A_DIRECTORY
                }));
            }
        }
        Err(error) if matches!(error.raw_os_error(), Some(NOT_FOUND | ACCESS_DENIED)) => {}
        Err(error) => return refused(error),
    }
    rename_over(&owned.open(), directory, to)
}

/// Renames what `source` holds over `to` in `directory`. Where the file system
/// has no POSIX rename (FAT), the older one, which refuses a target that is
/// read-only or held open and leaves it whole.
fn rename_over(source: &Open<'_>, directory: &Open<'_>, to: &Component) -> io::Result<()> {
    let made = newest(RENAME_OVER, |flags| {
        set_name(source, directory, to, (RENAME_EX, flags))
    })?;
    if made {
        return Ok(());
    }
    // One: `ReplaceIfExists`, the first byte.
    set_name(source, directory, to, (RENAME, 1))?.made()
}

/// Links `part` as `name` too, both in `directory`; a name that is set refuses.
fn link_at(directory: &Open<'_>, part: &Component, name: &Component) -> io::Result<()> {
    let owned = open_one(directory, part, Ask::itself(WRITE_ATTRIBUTES))?;
    link_as(&owned.open(), directory, name)
}

/// Links what `source` holds as `name` in `directory`.
fn link_as(source: &Open<'_>, directory: &Open<'_>, name: &Component) -> io::Result<()> {
    // Zero: not `ReplaceIfExists`.
    match set_name(source, directory, name, (LINK, 0))? {
        Change::Made => Ok(()),
        Change::Missing(error) => refused(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this file system has no hard links: {error}"),
        )),
    }
}

/// The stored target of the link `name` in `directory`.
fn target_at(directory: &Open<'_>, name: &Component) -> io::Result<OsString> {
    let owned = open_one(directory, name, Ask::itself(0))?;
    if !traced(Facts::of(&owned.open()))?.is_link() {
        return refused(wide::no_link());
    }
    let mut found = Box::new(ReparseBuffer {
        bytes: [0; 16 * 1024],
    });
    let size = size_of_u32::<ReparseBuffer>()?;
    let mut written: u32 = 0;
    let buffer = (&raw mut *found).cast::<c_void>();
    win32(directory.api, || {
        // SAFETY: `owned.handle` is open; there is no input; `buffer` points at a
        // live, aligned value of the `size` bytes named; `written` is live; the
        // handle is synchronous, so the null overlapped is "none".
        unsafe {
            (directory.api.control)(
                owned.handle,
                GET_REPARSE_POINT,
                std::ptr::null(),
                0,
                buffer,
                size,
                &raw mut written,
                std::ptr::null_mut(),
            )
        }
    })?;
    let written = usize::try_from(written).map_err(io::Error::other)?;
    let stored = found.bytes.get(..written).unwrap_or_default();
    wide::target(stored).map(|units| OsString::from_wide(&units))
}

/// Feeds every name of `directory` to `collector`, through a fresh handle to the
/// same directory with a read position of its own.
fn names_at(directory: &Open<'_>, collector: &mut Collector) -> io::Result<()> {
    let fresh = directory_at(directory, &Component::itself(), READ_DIRECTORY)?;
    let mut buffer = Box::new(ListingBuffer::EMPTY);
    let mut first = true;
    loop {
        match answer(&fresh.open(), &mut *buffer) {
            Ok(()) => {}
            Err(error) => {
                return match error.raw_os_error() {
                    Some(NO_MORE_FILES) => Ok(()),
                    // The root of a volume has no `.`, so an empty one matches
                    // nothing (MS-FSA 2.1.5.6.3).
                    Some(NOT_FOUND) if first => Ok(()),
                    _ => refused(error),
                };
            }
        }
        first = false;
        if !wide::entries(&buffer.bytes, |name| collector.offer(name))? {
            return Ok(());
        }
    }
}

/// Writes what the handle `open` holds to the device.
fn flush(open: &Open<'_>) -> io::Result<()> {
    win32(open.api, || {
        // SAFETY: `open.handle` is open, and the call takes nothing else.
        unsafe { (open.api.flush)(open.handle) }
    })
}

/// The directory at `path`, by the one path-based open there is.
pub(super) fn open(path: &Path) -> io::Result<Held> {
    let file = File::options()
        .access_mode(READ_DIRECTORY)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)?;
    if !traced(Facts::of(&Open::of(&NATIVE, &file)))?.directory {
        return refused(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
    }
    Ok(file)
}

/// Another handle to the same directory, which no child process gets.
pub(super) fn duplicate(held: &Held) -> io::Result<Held> {
    held.try_clone()
}

/// The directory `name`, never through a link.
pub(super) fn open_subdir(held: &Held, name: &str) -> io::Result<Held> {
    let name = Component::of(name)?;
    directory_at(&Open::of(&NATIVE, held), &name, READ_DIRECTORY).map(Owned::into_file)
}

/// The regular file `name` under `flags`.
pub(super) fn open_entry(held: &Held, name: &str, flags: OpenFlags) -> io::Result<File> {
    let name = Component::of(name)?;
    flags.validate()?;
    let file = entry_at(&Open::of(&NATIVE, held), &name, flags)?.into_file();
    if flags.truncate {
        // Only now, when the handle is known to hold a regular file.
        file.set_len(0)?;
    }
    Ok(file)
}

/// What `name` denotes, itself.
pub(super) fn kind(held: &Held, name: &str) -> io::Result<FileKind> {
    let name = Component::of(name)?;
    let owned = open_one(&Open::of(&NATIVE, held), &name, Ask::itself(0))?;
    traced(Facts::of(&owned.open())).map(Facts::kind)
}

/// The target of the link `name`, as stored.
pub(super) fn read_link(held: &Held, name: &str) -> io::Result<OsString> {
    target_at(&Open::of(&NATIVE, held), &Component::of(name)?)
}

/// A new empty file `name`, its owner's alone.
pub(super) fn create_new(held: &Held, name: &str) -> io::Result<File> {
    let name = Component::of(name)?;
    create_at(
        &Open::of(&NATIVE, held),
        &name,
        GENERIC_WRITE,
        New::OwnersFile,
    )
    .map(Owned::into_file)
}

/// A new empty file `name`, with the access list its directory gives.
pub(super) fn create_new_inherited(held: &Held, name: &str) -> io::Result<File> {
    let name = Component::of(name)?;
    create_at(
        &Open::of(&NATIVE, held),
        &name,
        GENERIC_WRITE,
        New::InheritingFile,
    )
    .map(Owned::into_file)
}

/// A new directory `name`, its owner's alone.
pub(super) fn create_dir(held: &Held, name: &str) -> io::Result<()> {
    let name = Component::of(name)?;
    create_at(&Open::of(&NATIVE, held), &name, 0, New::OwnersDirectory).map(drop)
}

/// A new empty file `name`, with the access list of the open file `old`.
pub(super) fn create_new_like(held: &Held, name: &str, old: &File) -> io::Result<File> {
    let name = Component::of(name)?;
    let old = Open::of(&NATIVE, old);
    create_like_at(&Open::of(&NATIVE, held), &name, &old).map(Owned::into_file)
}

/// A new directory `name`, with the access list the held one gives.
pub(super) fn create_dir_inherited(held: &Held, name: &str) -> io::Result<()> {
    let name = Component::of(name)?;
    let held = Open::of(&NATIVE, held);
    create_at(&held, &name, 0, New::InheritingDirectory).map(drop)
}

/// Remove the empty directory `name`.
pub(super) fn remove_dir(held: &Held, name: &str) -> io::Result<()> {
    remove_at(&Open::of(&NATIVE, held), &Component::of(name)?, true)
}

/// Remove `name`, anything but a directory.
pub(super) fn remove_file(held: &Held, name: &str) -> io::Result<()> {
    remove_at(&Open::of(&NATIVE, held), &Component::of(name)?, false)
}

/// Rename `from` over `to`, both in the held directory.
pub(super) fn replace(held: &Held, from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (Component::of(from)?, Component::of(to)?);
    replace_at(&Open::of(&NATIVE, held), &from, &to)
}

/// Link `part` as `name`, refused when `name` is set.
pub(super) fn link(held: &Held, part: &str, name: &str) -> io::Result<()> {
    let (part, name) = (Component::of(part)?, Component::of(name)?);
    link_at(&Open::of(&NATIVE, held), &part, &name)
}

/// What writes the held directory's names to the device: a handle of its own,
/// since a flush asks for the right to write and a [`super::Dir`] is held for
/// reading.
pub(super) struct Flusher<'held>(Owned<'held>);

impl<'held> TryFrom<&'held Held> for Flusher<'held> {
    type Error = io::Error;

    /// The held directory, opened anew for writing.
    fn try_from(held: &'held Held) -> io::Result<Self> {
        Self::of(&Open::of(&NATIVE, held))
    }
}

impl<'held> Flusher<'held> {
    /// `directory`, opened anew with the one right a flush needs.
    fn of(directory: &Open<'held>) -> io::Result<Self> {
        directory_at(directory, &Component::itself(), ADD_FILE).map(Self)
    }

    /// Flush the directory.
    pub(super) fn flush(&self) -> io::Result<()> {
        flush(&self.0.open())
    }
}

/// The names of the held directory.
pub(super) fn list(held: &Held, limits: ListLimits) -> io::Result<Listing> {
    let mut collector = Collector::new(limits);
    names_at(&Open::of(&NATIVE, held), &mut collector)?;
    Ok(collector.finish())
}

/// The stand-ins and the seam under Miri, and the live kernel.
#[cfg(test)]
mod tests;
