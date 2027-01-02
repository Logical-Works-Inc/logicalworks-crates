//! The system-call seam against stand-ins (run by the `miri-unsafe` lane) and
//! what only Windows has to answer, against the live kernel.
//!
//! Each stand-in reads and writes the whole of the buffer it is told of, so a
//! buffer shorter than its declared size, or aligned for less than what it
//! holds, is undefined behaviour Miri reports. A test scripts what each open
//! finds; every handle handed out is counted until it is closed.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use super::super::list::Collector;
use super::super::{Access, FileKind, ListLimits, OpenFlags, SymlinkPolicy};
use super::names::*;
use super::words::*;
use super::*;
use crate::fs::windows::tests::descriptor_at;

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// `STATUS_SUCCESS`.
const SUCCESS: NtStatus = 0;
/// `STATUS_NOT_IMPLEMENTED`.
const NOT_IMPLEMENTED: NtStatus = 0xC000_0002_u32.cast_signed();
/// `STATUS_ACCESS_DENIED`.
const DENIED: NtStatus = 0xC000_0022_u32.cast_signed();
/// `STATUS_OBJECT_NAME_NOT_FOUND`.
const ABSENT: NtStatus = 0xC000_0034_u32.cast_signed();
/// `STATUS_OBJECT_NAME_COLLISION`.
const TAKEN: NtStatus = 0xC000_0035_u32.cast_signed();
/// `STATUS_SHARING_VIOLATION`.
const IN_USE: NtStatus = 0xC000_0043_u32.cast_signed();
/// `STATUS_NOT_SUPPORTED`.
const NOT_SUPPORTED: NtStatus = 0xC000_00BB_u32.cast_signed();
/// `STATUS_REPARSE_POINT_NOT_RESOLVED`, which the system's table makes 1921.
const NOT_RESOLVED: NtStatus = 0xC000_0280_u32.cast_signed();
/// `STATUS_DIRECTORY_NOT_EMPTY`.
const NOT_EMPTY: NtStatus = 0xC000_0101_u32.cast_signed();

/// `IO_REPARSE_TAG_CLOUD`: a driver's own.
const CLOUD: u32 = 0x9000_001A;
/// `IO_REPARSE_TAG_MOUNT_POINT`: a junction.
const JUNCTION: u32 = 0xA000_0003;

/// The attributes and the reparse tag of what an open finds.
type Object = (u32, u32);
/// An ordinary file.
const FILE: Object = (0x20, 0);
/// An ordinary directory.
const DIRECTORY: Object = (ATTRIBUTE_DIRECTORY, 0);
/// A junction.
const LINKED: Object = (ATTRIBUTE_DIRECTORY | ATTRIBUTE_REPARSE_POINT, JUNCTION);
/// A cloud file.
const CLOUD_FILE: Object = (ATTRIBUTE_REPARSE_POINT, CLOUD);
/// A cloud directory.
const CLOUD_DIRECTORY: Object = (ATTRIBUTE_DIRECTORY | ATTRIBUTE_REPARSE_POINT, CLOUD);

/// What an open was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    /// The name.
    name: String,
    /// The access mask.
    access: u32,
    /// The disposition.
    disposition: u32,
    /// The options.
    options: u32,
    /// The object attributes.
    object: u32,
    /// The descriptor, when one was given.
    list: Option<Vec<u8>>,
}

/// What a change was told.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Told {
    /// `FileDispositionInformationEx` and its flags.
    DisposeEx(u32),
    /// `FileDispositionInformation` and its byte.
    Dispose(u8),
    /// A rename or a link: the class, the flags and the name.
    Named(i32, u32, String),
}

/// The stand-in kernel's state for one test.
struct Kernel {
    /// What each open finds, in order.
    finds: VecDeque<Result<Object, NtStatus>>,
    /// What each open was asked for.
    asked: Vec<Asked>,
    /// The open handles, by address.
    held: BTreeMap<usize, Object>,
    /// Handles handed out.
    opened: usize,
    /// The handle an open returns, when it must be a real one.
    real: Option<usize>,
    /// The status of each change, in order; success once it is empty.
    changes: VecDeque<NtStatus>,
    /// What each change was told.
    told: Vec<Told>,
    /// How many questions about a handle are answered before one fails.
    answers: Option<usize>,
    /// The error a question fails with.
    unanswered: i32,
    /// Each part of a listing, in order: its bytes, or the error.
    listing: VecDeque<Result<Vec<u8>, i32>>,
    /// What `GetFileType` answers.
    file_type: u32,
    /// The stored link, or the error of asking for it.
    stored: Result<Vec<u8>, i32>,
    /// The access list of each object that is asked for one, in order, or the error.
    lists: VecDeque<Result<AccessList, i32>>,
    /// Whether an access list cannot be made.
    unlisted: bool,
    /// The error of a flush.
    unflushed: Option<i32>,
    /// How often a handle was flushed.
    flushed: usize,
    /// What the held directory is.
    root: Object,
    /// What the file whose list is taken is.
    old: Object,
    /// How many opens and changes are answered before the held directory has
    /// become a junction.
    turns: Option<usize>,
    /// The error the last failed call left.
    error: i32,
}

/// The directory every call is made in: never dereferenced, never closed.
const ROOT: usize = 0x40;
/// The open file whose list is taken: the same.
const OLD: usize = 0x80;

impl Default for Kernel {
    fn default() -> Self {
        Self {
            finds: VecDeque::new(),
            asked: Vec::new(),
            held: BTreeMap::new(),
            opened: 0,
            real: None,
            changes: VecDeque::new(),
            told: Vec::new(),
            answers: None,
            unanswered: 1450,
            listing: VecDeque::new(),
            file_type: TYPE_DISK,
            stored: Ok(Vec::new()),
            lists: VecDeque::new(),
            unlisted: false,
            unflushed: None,
            flushed: 0,
            root: DIRECTORY,
            old: FILE,
            turns: None,
            error: 0,
        }
    }
}

impl Kernel {
    /// One open or change is answered; the attacker counts them.
    fn turn(&mut self) {
        match self.turns {
            Some(0 | 1) => self.root = LINKED,
            Some(left) => self.turns = Some(left.saturating_sub(1)),
            None => {}
        }
    }
}

thread_local! {
    /// The stand-in kernel this thread's test drives.
    static KERNEL: RefCell<Kernel> = RefCell::new(Kernel::default());
}

/// Runs `call` on a fresh kernel in which each open finds the next of `finds`,
/// changed by `with`, and checks that every handle it opened is closed.
fn served<T>(
    finds: &[Result<Object, NtStatus>],
    with: impl FnOnce(&mut Kernel),
    call: impl FnOnce(&Open<'static>) -> T,
) -> T {
    KERNEL.with_borrow_mut(|kernel| {
        *kernel = Kernel {
            finds: finds.iter().copied().collect(),
            ..Kernel::default()
        };
        with(kernel);
    });
    let done = call(&Open {
        api: &STAND_IN,
        handle: std::ptr::without_provenance_mut(ROOT),
    });
    KERNEL.with_borrow(|kernel| {
        assert!(kernel.held.is_empty(), "every handle is closed");
        assert!(kernel.finds.is_empty(), "every scripted open was made");
        assert!(kernel.changes.is_empty(), "every scripted change was made");
        assert!(kernel.lists.is_empty(), "every scripted list was read");
    });
    done
}

/// What the opens of the last [`served`] call were asked for.
fn asked() -> Vec<Asked> {
    KERNEL.with_borrow(|kernel| kernel.asked.clone())
}

/// What its changes were told.
fn told() -> Vec<Told> {
    KERNEL.with_borrow(|kernel| kernel.told.clone())
}

/// Fail with `code` as the last error.
fn fail(code: i32) -> Bool {
    KERNEL.with_borrow_mut(|kernel| kernel.error = code);
    0
}

/// The object `handle` holds; a handle that is closed or was never opened ends
/// the test.
fn object(handle: Handle) -> Object {
    if handle.addr() == ROOT {
        return KERNEL.with_borrow(|kernel| kernel.root);
    }
    if handle.addr() == OLD {
        return KERNEL.with_borrow(|kernel| kernel.old);
    }
    let found = KERNEL.with_borrow(|kernel| kernel.held.get(&handle.addr()).copied());
    assert!(found.is_some(), "the handle is open");
    let Some(found) = found else {
        return FILE;
    };
    found
}

unsafe extern "system" fn stand_create_file(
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
) -> NtStatus {
    assert!(allocation.is_null() && extended.is_null(), "none is given");
    assert_eq!((extended_len, attributes, share), (0, ATTRIBUTE_NORMAL, 7));
    // SAFETY: the module passes a live out-value.
    let handle = unsafe { handle.as_mut() };
    // SAFETY: the module passes a live block.
    let status = unsafe { status.as_mut() };
    // SAFETY: the module passes a live structure.
    let object = unsafe { object.as_ref() };
    let (Some(handle), Some(status), Some(object)) = (handle, status, object) else {
        return STATUS_INVALID_PARAMETER;
    };
    *status = IoStatusBlock {
        status: usize::MAX,
        information: 1,
    };
    assert_eq!(
        usize::try_from(object.length),
        Ok(size_of::<ObjectAttributes>()),
        "Length is the size of the structure"
    );
    assert!(object.quality.is_null(), "no quality of service");
    // SAFETY: the module passes a live name.
    let Some(name) = (unsafe { object.name.as_ref() }) else {
        return STATUS_INVALID_PARAMETER;
    };
    assert_eq!(name.length, name.maximum, "the buffer is the name");
    // SAFETY: the module passes `length` bytes of live, initialised units; an
    // empty name still has an aligned, non-null buffer.
    let units =
        unsafe { std::slice::from_raw_parts(name.buffer, usize::from(name.length.midpoint(0))) };
    if object.root.addr() != ROOT {
        let _held = self::object(object.root);
        assert!(
            units.is_empty(),
            "only the object itself is asked for there"
        );
    }
    // SAFETY: the module passes null or a live, aligned descriptor buffer.
    let list = unsafe { descriptor_at(object.descriptor) };
    KERNEL.with_borrow_mut(|kernel| {
        kernel.asked.push(Asked {
            name: String::from_utf16_lossy(units),
            access,
            disposition,
            options,
            object: object.attributes,
            list,
        });
        kernel.turn();
        let found = match kernel.finds.pop_front() {
            Some(Ok(found)) => found,
            Some(Err(status)) => return status,
            None => return ABSENT,
        };
        kernel.opened = kernel.opened.saturating_add(1);
        let address = match kernel.real {
            Some(real) => real,
            None => kernel.opened.saturating_mul(0x100),
        };
        kernel.held.insert(address, found);
        *handle = std::ptr::without_provenance_mut(address);
        SUCCESS
    })
}

/// The name a rename or a link was told, read as the kernel reads it.
fn read_named(class: i32, information: *const c_void, size: u32) -> Told {
    assert_eq!(usize::try_from(size), Ok(size_of::<NameInformation>()));
    // SAFETY: the module passes a live, aligned value of the size it names.
    let told = unsafe { information.cast::<NameInformation>().as_ref() };
    let Some(told) = told else {
        return Told::Dispose(0);
    };
    assert_eq!(told.root.addr(), ROOT, "into the held directory");
    let units = told.name.iter().copied();
    let length = 0..told.length.midpoint(0);
    let name: Vec<u16> = units.zip(length).map(|(unit, _)| unit).collect();
    Told::Named(class, told.flags, String::from_utf16_lossy(&name))
}

unsafe extern "system" fn stand_set(
    handle: Handle,
    status: *mut IoStatusBlock,
    information: *const c_void,
    size: u32,
    class: i32,
) -> NtStatus {
    let _held = object(handle);
    // SAFETY: the module passes a live block.
    if let Some(status) = unsafe { status.as_mut() } {
        status.information = 1;
    }
    let told = match (class, size) {
        // SAFETY: the module passes a live, aligned word, as `size` says.
        (DISPOSE_EX, 4) => Told::DisposeEx(unsafe { information.cast::<u32>().read() }),
        // SAFETY: the module passes a live byte, as `size` says.
        (DISPOSE, 1) => Told::Dispose(unsafe { information.cast::<u8>().read() }),
        (RENAME | RENAME_EX | LINK, _) => read_named(class, information, size),
        _ => return STATUS_INVALID_PARAMETER,
    };
    KERNEL.with_borrow_mut(|kernel| {
        kernel.turn();
        kernel.told.push(told);
        let Some(status) = kernel.changes.pop_front() else {
            return SUCCESS;
        };
        status
    })
}

unsafe extern "system" fn stand_dos_error(status: NtStatus) -> u32 {
    match status {
        NOT_IMPLEMENTED => 1,
        ABSENT => 2,
        DENIED | STATUS_DELETE_PENDING => 5,
        STATUS_UNSUCCESSFUL => 31,
        IN_USE => 32,
        NOT_SUPPORTED => 50,
        STATUS_INVALID_PARAMETER => 87,
        NOT_EMPTY => 145,
        TAKEN => 183,
        NOT_RESOLVED => 1921,
        STATUS_REPARSE_POINT => 4395,
        _ => 317,
    }
}

unsafe extern "system" fn stand_close(handle: Handle) -> Bool {
    KERNEL.with_borrow_mut(|kernel| {
        assert!(
            kernel.held.remove(&handle.addr()).is_some(),
            "closed once, and never the held directory"
        );
        // A close leaves its own error, which no caller may read as another's.
        kernel.error = 6;
    });
    1
}

/// Write `value` into `buffer` when `size` is its size.
fn write<T>(buffer: *mut c_void, size: u32, value: T) -> Bool {
    if usize::try_from(size) != Ok(size_of::<T>()) {
        return fail(24);
    }
    // SAFETY: the module passes a live, aligned buffer of the size it names,
    // which is the size of `T`.
    unsafe { buffer.cast::<T>().write(value) };
    1
}

unsafe extern "system" fn stand_information(
    handle: Handle,
    class: i32,
    buffer: *mut c_void,
    size: u32,
) -> Bool {
    let (attributes, tag) = object(handle);
    let answered = KERNEL.with_borrow_mut(|kernel| match kernel.answers {
        Some(0) => false,
        Some(left) => {
            kernel.answers = Some(left.saturating_sub(1));
            true
        }
        None => true,
    });
    if !answered {
        return fail(KERNEL.with_borrow(|kernel| kernel.unanswered));
    }
    match class {
        BasicInformation::CLASS => write(
            buffer,
            size,
            BasicInformation {
                attributes,
                ..BasicInformation::EMPTY
            },
        ),
        TagInformation::CLASS if attributes & ATTRIBUTE_REPARSE_POINT == 0 => fail(87),
        TagInformation::CLASS => write(
            buffer,
            size,
            TagInformation {
                _attributes: attributes,
                tag,
            },
        ),
        ListingBuffer::CLASS => {
            let part = KERNEL.with_borrow_mut(|kernel| kernel.listing.pop_front());
            match part {
                None => fail(NO_MORE_FILES),
                Some(Err(code)) => fail(code),
                Some(Ok(bytes)) => {
                    let mut whole = [0xff_u8; LISTING_BYTES];
                    for (slot, byte) in whole.iter_mut().zip(bytes) {
                        *slot = byte;
                    }
                    write(buffer, size, ListingBuffer { bytes: whole })
                }
            }
        }
        _ => fail(87),
    }
}

unsafe extern "system" fn stand_file_type(handle: Handle) -> u32 {
    let _held = object(handle);
    KERNEL.with_borrow(|kernel| kernel.file_type)
}

unsafe extern "system" fn stand_control(
    handle: Handle,
    code: u32,
    input: *const c_void,
    input_len: u32,
    output: *mut c_void,
    output_len: u32,
    written: *mut u32,
    overlapped: *mut c_void,
) -> Bool {
    let _held = object(handle);
    assert!(input.is_null() && overlapped.is_null(), "neither is given");
    assert_eq!((code, input_len), (0x9_00A8, 0));
    let stored = KERNEL.with_borrow(|kernel| kernel.stored.clone());
    let stored = match stored {
        Ok(stored) => stored,
        Err(code) => return fail(code),
    };
    let Ok(length) = u32::try_from(stored.len()) else {
        return fail(24);
    };
    let mut whole = [0xff_u8; 16 * 1024];
    for (slot, byte) in whole.iter_mut().zip(&stored) {
        *slot = *byte;
    }
    // SAFETY: the module passes a live `u32`.
    if let Some(slot) = unsafe { written.as_mut() } {
        *slot = length;
    }
    write(output, output_len, ReparseBuffer { bytes: whole })
}

unsafe extern "system" fn stand_flush(handle: Handle) -> Bool {
    let _held = object(handle);
    KERNEL.with_borrow_mut(|kernel| kernel.flushed = kernel.flushed.saturating_add(1));
    match KERNEL.with_borrow(|kernel| kernel.unflushed) {
        Some(code) => fail(code),
        None => 1,
    }
}

/// The last error the stand-in left.
fn stand_last_error() -> io::Error {
    io::Error::from_raw_os_error(KERNEL.with_borrow(|kernel| kernel.error))
}

/// The owner-only descriptor of the stand-in, for a directory or a file: no list,
/// and a first byte that says which.
fn owners(directory: bool) -> Vec<u8> {
    let mut told = vec![if directory { 2 } else { 1 }];
    told.resize(20, 0);
    told
}

/// [`owners`], unless the test says that there is none.
fn stand_protection(directory: bool) -> io::Result<SecurityBuffer> {
    if KERNEL.with_borrow(|kernel| kernel.unlisted) {
        Err(io::Error::other("no list"))
    } else {
        Ok(SecurityBuffer::of(&owners(directory)))
    }
}

/// The next list of the script.
fn stand_access_list(handle: BorrowedHandle<'_>) -> io::Result<AccessList> {
    let _held = object(handle.as_raw_handle());
    match KERNEL.with_borrow_mut(|kernel| kernel.lists.pop_front()) {
        Some(list) => list.map_err(io::Error::from_raw_os_error),
        None => Err(io::Error::from_raw_os_error(1450)),
    }
}

/// The stand-in table of pointers.
const STAND_IN: Api = Api {
    create_file: stand_create_file,
    set_information: stand_set,
    dos_error: stand_dos_error,
    close_handle: stand_close,
    file_information: stand_information,
    file_type: stand_file_type,
    control: stand_control,
    flush: stand_flush,
    last_error: stand_last_error,
    protection: stand_protection,
    access_list: stand_access_list,
};

/// The name every test asks for.
fn name() -> Component {
    match Component::of("k") {
        Ok(name) => name,
        Err(_) => Component::itself(),
    }
}

/// The system's error code of a refusal.
fn code<T>(result: io::Result<T>) -> Option<i32> {
    result.err().and_then(|error| error.raw_os_error())
}

/// The kind of a refusal.
fn kind_of<T>(result: io::Result<T>) -> Option<io::ErrorKind> {
    result.err().map(|error| error.kind())
}

/// Nothing changed in the kernel.
fn plain(_kernel: &mut Kernel) {}

/// The options and object attributes of an open of a name itself.
const ITSELF: (u32, u32) = (0x20_0020, 0x1040);

/// A call in the held directory.
type Call = fn(&Open<'_>) -> io::Result<()>;

/// `FSCTL_SET_REPARSE_POINT`.
#[cfg(not(miri))]
const SET_REPARSE_POINT: u32 = 0x9_00A4;

/// Gives `path` the reparse point `told`, through a second handle, as any
/// program with write access may.
#[cfg(not(miri))]
fn set_point(path: &Path, told: &[u8]) -> io::Result<()> {
    let held = File::options()
        .write(true)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)?;
    let size = u32::try_from(told.len()).map_err(io::Error::other)?;
    let mut written = 0_u32;
    win32(&NATIVE, || {
        // SAFETY: `held` is open; `told` is live, `size` bytes long and only
        // read; there is no output; `written` is live.
        unsafe {
            (NATIVE.control)(
                held.as_raw_handle(),
                SET_REPARSE_POINT,
                told.as_ptr().cast(),
                size,
                std::ptr::null_mut(),
                0,
                &raw mut written,
                std::ptr::null_mut(),
            )
        }
    })
}

/// What each call asks of the kernel and makes of the answer.
mod calls;

/// A new file with the access list of another.
mod like;

/// A hostile or odd kernel.
mod strange;

/// The live kernel, for what Unix has no word for.
#[cfg(not(miri))]
mod live;
