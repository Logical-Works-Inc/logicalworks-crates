//! [`super::Dir`] on Windows, through `ntdll` and `kernel32`
//! (INV-STD-UNSAFE-1, INV-FS-DIR-1, ADR 0132).
//!
//! Win32 has no call that opens, renames or links a name relative to a held
//! directory; `NtCreateFile` and `NtSetInformationFile` do, and Microsoft
//! documents both. The Director admitted `unsafe` for this on 2026-12-24, in a
//! few Windows-only files under the convention of 2026-10-12: direct system
//! calls only, behind FFI isolation, with a Miri proof.
//!
//! The isolation is this file, and the safe code of [`names`] decides what to ask
//! for a name and what the answer means. The compiler refuses `unsafe` there, so a
//! new decision does not reopen this file, which keeps to:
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
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};

use super::super::private::acl::AccessList;
use super::super::windows::{SecurityBuffer, access_list, protection};
use super::refused;
use super::wide::{self, Component};

/// The calls of a `Dir`.
mod dir;
/// What is asked of the kernel for a name, and what its answer means.
mod names;
/// The numbers of the system's headers.
mod words;

pub(super) use dir::{
    Flusher, Held, create_dir, create_dir_inherited, create_new, create_new_inherited,
    create_new_like, duplicate, kind, link, list, open, open_entry, open_subdir, read_link,
    remove_dir, remove_file, replace,
};
use names::{Facts, open_one, traced};
use words::{
    ATTRIBUTE_NORMAL, CASE_INSENSITIVE, DELETE_PENDING, DONT_REPARSE, GET_REPARSE_POINT,
    NO_SUCH_OPERATION, OPEN, OPEN_REPARSE_POINT, READ_ATTRIBUTES, SHARE_ALL, STATUS_DELETE_PENDING,
    STATUS_UNSUCCESSFUL, SYNCHRONIZE, SYNCHRONOUS,
};

/// A kernel object handle (`HANDLE`).
type Handle = *mut c_void;
/// The Win32 `BOOL`: zero is false.
type Bool = i32;
/// `NTSTATUS`: a negative one is a failure.
type NtStatus = i32;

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
const _: () = assert!(size_of::<BasicInformation>() == 40, "FILE_BASIC_INFO");
const _: () = assert!(size_of::<TagInformation>() == 8, "FILE_ATTRIBUTE_TAG_INFO");
const _: () = assert!(
    size_of::<IoStatusBlock>() == size_of::<[usize; 2]>(),
    "IO_STATUS_BLOCK"
);
const _: () = assert!(size_of::<ListingBuffer>() == LISTING_BYTES, "its bytes");
const _: () = assert!(size_of::<ReparseBuffer>() == 16 * 1024, "its bytes");
const _: () = assert!(
    offset_of!(NameInformation, root) == size_of::<usize>(),
    "RootDirectory"
);
const _: () = assert!(
    offset_of!(NameInformation, length) == size_of::<[usize; 2]>(),
    "FileNameLength"
);
const _: () = assert!(
    offset_of!(NameInformation, name) == size_of::<[usize; 2]>().saturating_add(4),
    "FileName"
);
const _: () = assert!(
    offset_of!(UnicodeString, buffer) == size_of::<usize>(),
    "Buffer"
);
const _: () = assert!(
    size_of::<UnicodeString>() == size_of::<[usize; 2]>(),
    "UNICODE_STRING"
);
const _: () = assert!(
    size_of::<ObjectAttributes>() == size_of::<[usize; 6]>(),
    "OBJECT_ATTRIBUTES"
);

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
    let text = UnicodeString {
        length: name.bytes(),
        maximum: name.bytes(),
        buffer: name.units().as_ptr().cast_mut(),
    };
    let object = ObjectAttributes {
        length: OBJECT_ATTRIBUTES_LENGTH,
        root: directory.handle,
        name: &raw const text,
        attributes: CASE_INSENSITIVE | ask.object,
        descriptor: match ask.protection {
            Some(list) => list.pointer(),
            None => std::ptr::null(),
        },
        quality: std::ptr::null(),
    };
    let mut handle: Handle = std::ptr::null_mut();
    let mut block = IoStatusBlock::EMPTY;
    // SAFETY: `directory.handle` is open. `object`, the `text` it names, the
    // units of `name` and the self-relative access list are live and only
    // read; `text` counts the bytes of those units. `handle` and `block` are live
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

/// The access list of what `open` holds.
fn list_of(open: &Open<'_>) -> io::Result<AccessList> {
    // SAFETY: `open.handle` is open for as long as `open` is borrowed, and it is
    // neither null nor closed here.
    let handle = unsafe { BorrowedHandle::borrow_raw(open.handle) };
    (open.api.access_list)(handle)
}

/// Which kind of device serves what `open` holds (`FILE_TYPE_*`).
fn served_by(open: &Open<'_>) -> u32 {
    // SAFETY: `open.handle` is open, and the call takes nothing else.
    unsafe { (open.api.file_type)(open.handle) }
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
    win32(directory.api, || {
        // SAFETY: `owned.handle` is open; there is no input; `found` is a live,
        // aligned value of the `size` bytes named; `written` is live; the
        // handle is synchronous, so the null overlapped is "none".
        unsafe {
            (directory.api.control)(
                owned.handle,
                GET_REPARSE_POINT,
                std::ptr::null(),
                0,
                (&raw mut *found).cast::<c_void>(),
                size,
                &raw mut written,
                std::ptr::null_mut(),
            )
        }
    })?;
    let written = usize::try_from(written).map_err(io::Error::other)?;
    let Some(stored) = found.bytes.get(..written) else {
        return refused(io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer for the link is longer than its buffer",
        ));
    };
    wide::target(stored).map(|units| OsString::from_wide(&units))
}

/// Writes what the handle `open` holds to the device.
fn flush(open: &Open<'_>) -> io::Result<()> {
    win32(open.api, || {
        // SAFETY: `open.handle` is open, and the call takes nothing else.
        unsafe { (open.api.flush)(open.handle) }
    })
}

/// The stand-ins and the seam under Miri, and the live kernel.
#[cfg(test)]
mod tests;
