//! Owner-only files and file identity on Windows, through `kernel32` and
//! `advapi32` (INV-STD-UNSAFE-1, INV-FS-PRIVATE-1).
//!
//! `std` can name neither the protection a file is created with, nor its owner
//! and access list, nor its 128-bit id, so these Win32 calls are the operating
//! system's own boundary for them. The Director admitted `unsafe` for this on
//! 2026-12-24, in a few Windows-only files under the convention of 2026-10-12:
//! direct system calls only, behind FFI isolation, with a Miri proof.
//!
//! The isolation is this file:
//!
//! - one `extern "system"` block naming seven functions; nothing else is
//!   foreign;
//! - every call goes through [`Api`], a table of function pointers, so the
//!   tests drive these exact `unsafe` call sites against Rust stand-ins under
//!   the `miri-unsafe` gate lane;
//! - the handle this module opens is an [`Owned`] that closes once, on drop,
//!   unless it is handed whole to a [`File`], which then closes it once; every
//!   other handle is borrowed from a live one as an [`Open`];
//! - every buffer handed to the kernel is a `#[repr(C)]` value, or a run of whole
//!   words, of the size it declares, zeroed first, and what the kernel wrote is read as plain bytes
//!   by the safe code of [`acl`]: no pointer the kernel wrote is followed.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};
use std::path::Path;

use super::private::acl::{self, AccessList, Descriptor, Sid};
use super::private::{Owner, PrivateError, Want, refused};

/// A kernel object handle (`HANDLE`).
type Handle = *mut c_void;
/// The Win32 `BOOL`: zero is false.
type Bool = i32;

/// `GENERIC_READ | GENERIC_WRITE`; the first carries `READ_CONTROL`.
const READ_AND_WRITE: u32 = 0xC000_0000;
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, as `std` opens.
const SHARE_ALL: u32 = 0x7;
/// `CREATE_NEW`: a name that exists is refused.
const CREATE_NEW: u32 = 1;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is itself, never what it leads to.
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// `FILE_FLAG_BACKUP_SEMANTICS`: a directory may be opened.
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// `FILE_ATTRIBUTE_DIRECTORY`.
const ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// `FILE_PERSISTENT_ACLS`: the volume keeps access lists.
const PERSISTENT_ACLS: u32 = 0x8;
/// `OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION`.
const OWNER_AND_LIST: u32 = 0x1 | 0x4;
/// `DACL_SECURITY_INFORMATION`.
const LIST: u32 = 0x4;
/// `TokenUser`: the user.
const TOKEN_USER: i32 = 1;
/// `TokenOwner`: the owner given to what is made without naming one.
const TOKEN_OWNER: i32 = 4;
/// What a file system without a class of `GetFileInformationByHandleEx` answers:
/// `ERROR_INVALID_FUNCTION`, `ERROR_NOT_SUPPORTED`, `ERROR_INVALID_PARAMETER`.
const NO_SUCH_CLASS: [i32; 3] = [1, 50, 87];
/// `ERROR_INSUFFICIENT_BUFFER`.
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
/// From this many UTF-16 units on, a path takes the `\\?\` form. The limit of
/// `CreateDirectoryW` is 248 with the closing zero.
const LONG_PATH: usize = 240;

/// `GetCurrentThreadEffectiveToken()`, the pseudo handle -6: the token a create
/// on this thread is judged by. It is a constant and is never closed.
fn effective_token() -> Handle {
    std::ptr::without_provenance_mut(usize::MAX.saturating_sub(5))
}

/// `SECURITY_ATTRIBUTES`.
#[repr(C)]
struct SecurityAttributes {
    /// `nLength`.
    length: u32,
    /// `lpSecurityDescriptor`.
    descriptor: *mut c_void,
    /// `bInheritHandle`: zero, so no child process gets the handle.
    inherit: Bool,
}

/// The room a descriptor is first read into. An owner-only one takes under 250
/// bytes.
const FIRST_ROOM: usize = 4096;
/// The most room it is given: a list counts its bytes in 16 bits, and the header
/// and the owner take under 100 more.
const MOST_ROOM: usize = 0x1_0000 + 256;
/// How often a descriptor that grows while it is read is asked for again.
const READS: usize = 4;

/// Room for one self-relative security descriptor, in whole words: aligned as
/// `SECURITY_DESCRIPTOR` asks, and never empty. Every Windows is little endian.
pub(super) struct SecurityBuffer(Vec<u32>);

impl SecurityBuffer {
    /// Zeroed room for `size` bytes and at least one.
    fn room(size: usize) -> Self {
        Self(vec![0; size.div_ceil(size_of::<u32>()).max(1)])
    }

    /// The descriptor `bytes`, filled up with zeros to a whole word.
    pub(super) fn of(bytes: &[u8]) -> Self {
        let mut room = Self::room(bytes.len());
        for (word, part) in room.0.iter_mut().zip(bytes.chunks(size_of::<u32>())) {
            let mut whole = [0; size_of::<u32>()];
            for (slot, byte) in whole.iter_mut().zip(part) {
                *slot = *byte;
            }
            *word = u32::from_le_bytes(whole);
        }
        room
    }

    /// The size in bytes.
    fn size(&self) -> usize {
        size_of_val(self.0.as_slice())
    }

    /// The bytes.
    pub(super) fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    /// Where the kernel reads the descriptor.
    pub(super) fn pointer(&self) -> *const c_void {
        self.0.as_ptr().cast()
    }

    /// Where the kernel writes one.
    fn pointer_mut(&mut self) -> *mut c_void {
        self.0.as_mut_ptr().cast()
    }
}

/// Room for `TOKEN_USER` or `TOKEN_OWNER` with the longest SID behind it (88
/// bytes on a 64-bit target).
#[repr(C, align(8))]
struct TokenBuffer {
    /// A pointer into this buffer, then the attributes and the SID.
    bytes: [u8; 96],
}

/// A fixed-size answer of `GetFileInformationByHandleEx`: a `#[repr(C)]` struct
/// of plain integers, which any bytes the kernel writes are a value of.
trait Information {
    /// Its `FILE_INFO_BY_HANDLE_CLASS`.
    const CLASS: i32;
    /// The zeroed value the call fills.
    const EMPTY: Self;
}

/// `FILE_STANDARD_INFO`.
#[repr(C)]
struct StandardInformation {
    /// `AllocationSize` (unread).
    _allocated: i64,
    /// `EndOfFile` (unread).
    _end: i64,
    /// `NumberOfLinks`.
    links: u32,
    /// `DeletePending` (unread).
    _delete_pending: u8,
    /// `Directory` (unread).
    _directory: u8,
}

impl Information for StandardInformation {
    const CLASS: i32 = 1;
    const EMPTY: Self = Self {
        _allocated: 0,
        _end: 0,
        links: 0,
        _delete_pending: 0,
        _directory: 0,
    };
}

/// `FILE_ATTRIBUTE_TAG_INFO`.
#[repr(C)]
struct AttributeInformation {
    /// `FileAttributes`.
    attributes: u32,
    /// `ReparseTag` (unread: every kind of reparse point is refused).
    _tag: u32,
}

impl Information for AttributeInformation {
    const CLASS: i32 = 9;
    const EMPTY: Self = Self {
        attributes: 0,
        _tag: 0,
    };
}

/// `FILE_ID_INFO`.
#[repr(C)]
struct IdInformation {
    /// `VolumeSerialNumber`.
    volume: u64,
    /// `FileId`.
    file: [u8; 16],
}

impl Information for IdInformation {
    const CLASS: i32 = 18;
    const EMPTY: Self = Self {
        volume: 0,
        file: [0; 16],
    };
}

/// The calls this module makes, as pointers, so the tests drive the same
/// `unsafe` call sites against stand-ins.
struct Api {
    /// `CreateFileW(name, access, share, security, disposition, flags, template)`.
    create_file: unsafe extern "system" fn(
        *const u16,
        u32,
        u32,
        *const SecurityAttributes,
        u32,
        u32,
        Handle,
    ) -> Handle,
    /// `CreateDirectoryW(name, security)`.
    create_directory: unsafe extern "system" fn(*const u16, *const SecurityAttributes) -> Bool,
    /// `CloseHandle(handle)`.
    close_handle: unsafe extern "system" fn(Handle) -> Bool,
    /// `GetVolumeInformationByHandleW(handle, name, name_len, serial,
    /// component_len, flags, system, system_len)`.
    volume_information: unsafe extern "system" fn(
        Handle,
        *mut u16,
        u32,
        *mut u32,
        *mut u32,
        *mut u32,
        *mut u16,
        u32,
    ) -> Bool,
    /// `GetFileInformationByHandleEx(handle, class, buffer, size)`.
    file_information: unsafe extern "system" fn(Handle, i32, *mut c_void, u32) -> Bool,
    /// `GetTokenInformation(token, class, buffer, size, needed)`.
    token_information: unsafe extern "system" fn(Handle, i32, *mut c_void, u32, *mut u32) -> Bool,
    /// `GetKernelObjectSecurity(handle, parts, descriptor, size, needed)`.
    object_security: unsafe extern "system" fn(Handle, u32, *mut c_void, u32, *mut u32) -> Bool,
    /// The error the last failed call left (`GetLastError`).
    last_error: fn() -> io::Error,
}

// SAFETY (declaration): each function is `kernel32`'s or `advapi32`'s, with the
// signature `<fileapi.h>`, `<handleapi.h>`, `<winbase.h>` and
// `<securitybaseapi.h>` declare, in the `system` (stdcall on x86, C on
// x64/arm64) convention.
#[link(name = "kernel32")]
#[link(name = "advapi32")]
unsafe extern "system" {
    #[link_name = "CreateFileW"]
    fn create_file_w(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const SecurityAttributes,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    #[link_name = "CreateDirectoryW"]
    fn create_directory_w(name: *const u16, security: *const SecurityAttributes) -> Bool;
    #[link_name = "CloseHandle"]
    fn close_handle(handle: Handle) -> Bool;
    #[link_name = "GetVolumeInformationByHandleW"]
    fn get_volume_information_by_handle_w(
        handle: Handle,
        name: *mut u16,
        name_len: u32,
        serial: *mut u32,
        component_len: *mut u32,
        flags: *mut u32,
        system: *mut u16,
        system_len: u32,
    ) -> Bool;
    #[link_name = "GetFileInformationByHandleEx"]
    fn get_file_information_by_handle_ex(
        handle: Handle,
        class: i32,
        buffer: *mut c_void,
        size: u32,
    ) -> Bool;
    #[link_name = "GetTokenInformation"]
    fn get_token_information(
        token: Handle,
        class: i32,
        buffer: *mut c_void,
        size: u32,
        needed: *mut u32,
    ) -> Bool;
    #[link_name = "GetKernelObjectSecurity"]
    fn get_kernel_object_security(
        handle: Handle,
        parts: u32,
        descriptor: *mut c_void,
        size: u32,
        needed: *mut u32,
    ) -> Bool;
}

/// The real kernel.
const NATIVE: Api = Api {
    create_file: create_file_w,
    create_directory: create_directory_w,
    close_handle,
    volume_information: get_volume_information_by_handle_w,
    file_information: get_file_information_by_handle_ex,
    token_information: get_token_information,
    object_security: get_kernel_object_security,
    last_error: io::Error::last_os_error,
};

/// A handle this module opened, closed exactly once when dropped.
struct Owned<'api> {
    /// The table the handle was opened through, which closes it.
    api: &'api Api,
    /// The open handle: never null, never `INVALID_HANDLE_VALUE`.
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
    /// This handle, borrowed for a question.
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
struct Open<'held> {
    /// The table the questions go through.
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
    u32::try_from(std::mem::size_of::<T>()).map_err(io::Error::other)
}

/// `source` as the refusal of the step `action`.
fn step(action: &'static str) -> impl FnOnce(io::Error) -> PrivateError {
    move |source| PrivateError::Io { action, source }
}

/// The refusal of a create that failed with `source`.
fn not_made(action: &'static str, source: io::Error) -> PrivateError {
    if source.kind() == io::ErrorKind::AlreadyExists {
        PrivateError::Exists
    } else {
        PrivateError::Io { action, source }
    }
}

/// One fixed-size fact about the object `open` holds.
fn information<T: Information>(open: &Open<'_>) -> io::Result<T> {
    let mut found = T::EMPTY;
    let size = size_of_u32::<T>()?;
    // SAFETY: `open.handle` is open; `found` is a live `#[repr(C)]` value of the
    // `size` bytes named, laid out as the class `T::CLASS` answers.
    let read = unsafe {
        (open.api.file_information)(
            open.handle,
            T::CLASS,
            (&raw mut found).cast::<c_void>(),
            size,
        )
    };
    if read == 0 {
        return refused((open.api.last_error)());
    }
    Ok(found)
}

/// Refuses a volume that keeps no access lists: a create there drops the
/// protection it was asked for without an error.
fn keeps_lists(open: &Open<'_>) -> Result<(), PrivateError> {
    let mut flags: u32 = 0;
    // SAFETY: `open.handle` is open; `flags` is a live `u32`, and each other
    // out-pointer is null, which the call takes as "not wanted".
    let read = unsafe {
        (open.api.volume_information)(
            open.handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    if read == 0 {
        return refused(step("reading what its volume keeps")(
            (open.api.last_error)(),
        ));
    }
    if flags & PERSISTENT_ACLS == 0 {
        return refused(PrivateError::NoAccessControl);
    }
    Ok(())
}

/// The account the effective token names as `class`.
fn token_account(api: &Api, class: i32) -> Result<Sid, PrivateError> {
    let action = "reading the account this process runs as";
    let mut answer = TokenBuffer { bytes: [0; 96] };
    let size = size_of_u32::<TokenBuffer>().map_err(step(action))?;
    let mut needed: u32 = 0;
    let buffer = (&raw mut answer).cast::<c_void>();
    // SAFETY: the token is a pseudo handle that is always open; `buffer` points
    // at a live `#[repr(C)]` value of the `size` bytes named, aligned for the
    // pointer the answer starts with, and `needed` is a live `u32`.
    let read =
        unsafe { (api.token_information)(effective_token(), class, buffer, size, &raw mut needed) };
    if read == 0 {
        return refused(step(action)((api.last_error)()));
    }
    // The answer starts with a pointer to the SID behind it. Only its distance
    // from the buffer is used, so a pointer elsewhere is a refusal.
    answer
        .bytes
        .first_chunk()
        .and_then(|first| usize::from_le_bytes(*first).checked_sub(buffer.addr()))
        .and_then(|offset| answer.bytes.get(offset..))
        .and_then(Sid::read)
        .ok_or(PrivateError::Unreadable {
            what: "the account this process runs as",
        })
}

/// The `parts` of the security descriptor of the object `open` holds, whole: the
/// room grows to what the kernel says it needs, up to [`MOST_ROOM`].
fn security(open: &Open<'_>, parts: u32) -> Result<Vec<u8>, PrivateError> {
    let action = "reading its owner and access list";
    let mut room = FIRST_ROOM;
    for _ in 0..READS {
        let mut found = SecurityBuffer::room(room);
        let size = u32::try_from(found.size()).map_err(|error| PrivateError::Io {
            action,
            source: io::Error::other(error),
        })?;
        let mut needed: u32 = 0;
        // SAFETY: `open.handle` is open; `found` is live, zeroed, aligned for a
        // descriptor and of the `size` bytes named, and `needed` is a live `u32`.
        let read = unsafe {
            (open.api.object_security)(
                open.handle,
                parts,
                found.pointer_mut(),
                size,
                &raw mut needed,
            )
        };
        if read != 0 {
            return Ok(found.bytes());
        }
        let error = (open.api.last_error)();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER) {
            return refused(step(action)(error));
        }
        match usize::try_from(needed) {
            Ok(needed) if needed > room && needed <= MOST_ROOM => room = needed,
            _ => break,
        }
    }
    refused(PrivateError::Unreadable {
        what: "the access list is longer than is read here",
    })
}

/// The owner and access list of the object `open` holds.
fn descriptor(open: &Open<'_>) -> Result<Descriptor, PrivateError> {
    Descriptor::read(&security(open, OWNER_AND_LIST)?)
        .map_err(|what| PrivateError::Unreadable { what })
}

/// The access list alone of the object `open` holds.
fn list(open: &Open<'_>) -> Result<AccessList, PrivateError> {
    AccessList::read(&security(open, LIST)?).map_err(|what| PrivateError::Unreadable { what })
}

/// The access list of the object `handle` holds: what [`super::capability`] gives
/// to a new file.
pub(super) fn access_list(handle: BorrowedHandle<'_>) -> io::Result<AccessList> {
    list(&Open {
        api: &NATIVE,
        handle: handle.as_raw_handle(),
    })
    .map_err(io::Error::from)
}

/// Whose the object `open` holds is, once it is on a volume that keeps lists, no
/// link, of the kind `want` names, and that owner's alone.
///
/// The volume is asked first: FAT refuses the attribute query, and that error
/// would hide why nothing there is private.
fn inspect(open: &Open<'_>, want: Option<Want>) -> Result<Owner, PrivateError> {
    keeps_lists(open)?;
    let found: AttributeInformation = information(open).map_err(step("reading its attributes"))?;
    if found.attributes & ATTRIBUTE_REPARSE_POINT != 0 {
        return refused(PrivateError::Link);
    }
    let kind = if found.attributes & ATTRIBUTE_DIRECTORY == 0 {
        Want::File
    } else {
        Want::Directory
    };
    if want.is_some_and(|want| want != kind) {
        return refused(PrivateError::WrongKind);
    }
    let user = token_account(open.api, TOKEN_USER)?;
    let made_as = token_account(open.api, TOKEN_OWNER)?;
    acl::decide(&descriptor(open)?, &user, &made_as)
}

/// The descriptor a new object is made with, open to this user alone.
fn owner_only(api: &Api, directory: bool) -> Result<SecurityBuffer, PrivateError> {
    let user = token_account(api, TOKEN_USER)?;
    let Some(made) = acl::owner_only(&user, directory) else {
        return refused(PrivateError::Unreadable {
            what: "the account this process runs as",
        });
    };
    Ok(SecurityBuffer::of(&made))
}

/// The descriptor of a new file, or of a new directory when `directory` is true,
/// open to this user alone: what [`super::capability`] creates with.
pub(super) fn protection(directory: bool) -> io::Result<SecurityBuffer> {
    owner_only(&NATIVE, directory).map_err(io::Error::from)
}

/// Runs `create` with the security attributes that make an object this user's
/// alone.
fn with_protection<T>(
    api: &Api,
    directory: bool,
    create: impl FnOnce(&SecurityAttributes) -> Result<T, PrivateError>,
) -> Result<T, PrivateError> {
    let mut descriptor = owner_only(api, directory)?;
    let length = size_of_u32::<SecurityAttributes>().map_err(step("sizing the protection"))?;
    let attributes = SecurityAttributes {
        length,
        descriptor: descriptor.pointer_mut(),
        inherit: 0,
    };
    create(&attributes)
}

/// A path as the wide functions take it: UTF-16 with one closing zero.
struct WidePath(Vec<u16>);

impl WidePath {
    /// `path`, absolute and in the `\\?\` form when it is long.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] for an empty path or a zero in it.
    fn of(path: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(path)?;
        let units: Vec<u16> = absolute.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return refused(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path holds a zero character",
            ));
        }
        Ok(Self::closed(verbatim(units)))
    }

    /// `units` with the closing zero.
    fn closed(mut units: Vec<u16>) -> Self {
        units.push(0);
        Self(units)
    }
}

/// `absolute` in the `\\?\` form when it is too long for the plain one. A path
/// already in a `\\?\` or `\\.\` form is left as it is.
fn verbatim(absolute: Vec<u16>) -> Vec<u16> {
    let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    if absolute.len() < LONG_PATH
        || absolute.starts_with(&wide(r"\\?\"))
        || absolute.starts_with(&wide(r"\\.\"))
    {
        return absolute;
    }
    if let Some(share) = absolute.strip_prefix(wide(r"\\").as_slice()) {
        return [wide(r"\\?\UNC\").as_slice(), share].concat();
    }
    [wide(r"\\?\"), absolute].concat()
}

/// Make the file `path` as this user's alone, and read that back from the
/// handle that made it.
///
/// `BACKUP_SEMANTICS` lets the name of a directory be found taken. Without it
/// the kernel answers "access denied", since what is asked for is no directory.
fn make_file<'api>(api: &'api Api, path: &WidePath) -> Result<Owned<'api>, PrivateError> {
    let made = with_protection(api, false, |attributes| {
        // SAFETY: `path` ends in a zero and is live, as are `attributes` and the
        // self-relative descriptor it points at, all only read; the template is
        // null, which the call takes as "none".
        let handle = unsafe {
            (api.create_file)(
                path.0.as_ptr(),
                READ_AND_WRITE,
                SHARE_ALL,
                &raw const *attributes,
                CREATE_NEW,
                BACKUP_SEMANTICS | OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || handle.addr() == usize::MAX {
            return refused(not_made("making the file", (api.last_error)()));
        }
        Ok(Owned { api, handle })
    })?;
    inspect(&made.open(), Some(Want::File))?;
    Ok(made)
}

/// Make the directory `path` as this user's alone.
fn make_directory(api: &Api, path: &WidePath) -> Result<(), PrivateError> {
    with_protection(api, true, |attributes| {
        // SAFETY: `path` ends in a zero and is live, as are `attributes` and the
        // self-relative descriptor it points at, all only read.
        let made = unsafe { (api.create_directory)(path.0.as_ptr(), &raw const *attributes) };
        if made == 0 {
            return refused(not_made("making the directory", (api.last_error)()));
        }
        Ok(())
    })
}

/// `path` as the kernel takes it, once the directory it is made in is shown to
/// be on a volume that keeps access lists.
fn new_name(path: &Path) -> Result<WidePath, PrivateError> {
    let wide = WidePath::of(path).map_err(step("reading the path"))?;
    let absolute = std::path::absolute(path).map_err(step("reading the path"))?;
    let parent = File::options()
        .access_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(absolute.parent().unwrap_or(&absolute))
        .map_err(step("opening the directory it is made in"))?;
    keeps_lists(&Open::of(&NATIVE, &parent))?;
    Ok(wide)
}

/// Make the directory `path`, open to this user alone.
pub(super) fn create_dir(path: &Path) -> Result<(), PrivateError> {
    make_directory(&NATIVE, &new_name(path)?)
}

/// Make the file `path`, open to this user alone.
pub(super) fn create_file(path: &Path) -> Result<File, PrivateError> {
    Ok(make_file(&NATIVE, &new_name(path)?)?.into_file())
}

/// Open `path` for reading, a link as itself, and check it.
pub(super) fn open(path: &Path, want: Want) -> Result<File, PrivateError> {
    let file = File::options()
        .read(true)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)
        .map_err(step("opening it"))?;
    inspect(&Open::of(&NATIVE, &file), Some(want))?;
    Ok(file)
}

/// Whose the object `file` holds is, once it is shown to be theirs alone.
pub(super) fn check(file: &File) -> Result<Owner, PrivateError> {
    inspect(&Open::of(&NATIVE, file), None)
}

/// The volume serial number and the 128-bit id of what `open` holds.
fn identity(open: &Open<'_>) -> io::Result<(u64, u128)> {
    // The class is the only argument that is not known good here, so an error
    // about the arguments is one about the class.
    let found: IdInformation = information(open).map_err(|error| match error.raw_os_error() {
        Some(code) if NO_SUCH_CLASS.contains(&code) => io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this file system gives its files no identity: {error}"),
        ),
        _ => error,
    })?;
    let file = u128::from_le_bytes(found.file);
    // MS-FSCC 2.1.10: a file system with no such ids answers zero or all ones.
    if file == 0 || file == u128::MAX {
        return refused(io::Error::new(
            io::ErrorKind::Unsupported,
            "this file system gives its files no identity",
        ));
    }
    Ok((found.volume, file))
}

/// The identity of what `file` holds open.
pub(super) fn identity_of(file: &File) -> io::Result<(u64, u128)> {
    identity(&Open::of(&NATIVE, file))
}

/// The identity of what `path` leads to. The open asks for no access, so a file
/// another handle holds unshared still answers.
pub(super) fn identity_at(path: &Path) -> io::Result<(u64, u128)> {
    let file = File::options()
        .access_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)?;
    identity_of(&file)
}

/// The number of names of what `open` holds.
fn links(open: &Open<'_>) -> io::Result<u64> {
    let found: StandardInformation = information(open)?;
    Ok(u64::from(found.links))
}

/// The link count of what `file` holds open.
pub(super) fn links_of(file: &File) -> io::Result<u64> {
    links(&Open::of(&NATIVE, file))
}

/// The stand-ins, the seam under Miri, and the live kernel.
#[cfg(test)]
pub(super) mod tests;
