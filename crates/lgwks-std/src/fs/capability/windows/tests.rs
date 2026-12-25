//! The system-call seam against stand-ins (run by the `miri-unsafe` lane) and
//! what only Windows has to answer, against the live kernel.
//!
//! Each stand-in reads and writes the whole of the buffer it is told of, so a
//! buffer shorter than its declared size, or aligned for less than what it
//! holds, is undefined behaviour Miri reports. A test scripts what each open
//! finds; every handle handed out is counted until it is closed.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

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
    found.unwrap_or(FILE)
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
        let address = kernel
            .real
            .unwrap_or_else(|| kernel.opened.saturating_mul(0x100));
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
    let units: Vec<u16> = told.name.to_vec();
    let length = usize::try_from(told.length.midpoint(0)).unwrap_or_default();
    let name = units.get(..length).unwrap_or_default();
    Told::Named(class, told.flags, String::from_utf16_lossy(name))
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
        kernel.changes.pop_front().unwrap_or(SUCCESS)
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
            match part.unwrap_or(Err(NO_MORE_FILES)) {
                Ok(bytes) => {
                    let mut whole = [0xff_u8; LISTING_BYTES];
                    for (slot, byte) in whole.iter_mut().zip(bytes) {
                        *slot = byte;
                    }
                    write(buffer, size, ListingBuffer { bytes: whole })
                }
                Err(code) => fail(code),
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
    let mut whole = [0xff_u8; 16 * 1024];
    for (slot, byte) in whole.iter_mut().zip(&stored) {
        *slot = *byte;
    }
    // SAFETY: the module passes a live `u32`.
    if let Some(slot) = unsafe { written.as_mut() } {
        *slot = u32::try_from(stored.len()).unwrap_or(u32::MAX);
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
    KERNEL
        .with_borrow_mut(|kernel| kernel.lists.pop_front())
        .unwrap_or(Err(1450))
        .map_err(io::Error::from_raw_os_error)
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
    Component::of("k").ok().unwrap_or_else(Component::itself)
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

/// Every call that takes the held directory and one name, or none.
const CALLS: [Call; 12] = [
    |root| directory_at(root, &name(), READ_DIRECTORY).map(drop),
    |root| entry_at(root, &name(), OpenFlags::read()).map(drop),
    |root| entry_at(root, &name(), OpenFlags::create_truncate()).map(drop),
    |root| create_at(root, &name(), GENERIC_WRITE, New::OwnersFile).map(drop),
    |root| create_at(root, &name(), GENERIC_WRITE, New::InheritingFile).map(drop),
    |root| create_at(root, &name(), 0, New::InheritingDirectory).map(drop),
    |root| remove_at(root, &name(), false),
    |root| replace_at(root, &name(), &name()),
    |root| link_at(root, &name(), &name()),
    |root| target_at(root, &name()).map(drop),
    |root| names_at(root, &mut Collector::new(ListLimits::default())),
    |root| Flusher::of(root).map(drop),
];

/// The whole of an ordinary open: the name, only the access it needs, the link
/// left as itself and none gone through, nothing created, one open.
#[test]
fn an_open_asks_for_the_name_itself() -> Outcome {
    served(&[Ok(DIRECTORY)], plain, |root| {
        directory_at(root, &name(), READ_DIRECTORY).map(drop)
    })?;
    assert_eq!(
        asked(),
        [Asked {
            name: "k".to_owned(),
            access: 0x10_0081,
            disposition: 1,
            options: 0x20_0021,
            object: 0x1040,
            list: None,
        }]
    );
    served(&[Ok(FILE)], plain, |root| {
        entry_at(root, &name(), OpenFlags::read()).map(drop)
    })?;
    let read = asked();
    let read = read.first().ok_or("one open")?;
    assert_eq!((read.access, read.disposition), (0x12_0089, 1));
    assert_eq!((read.options, read.object), ITSELF);
    Ok(())
}

/// Every refusal of an open is the system's own, keeps its kind, and opens
/// nothing more; "delete pending" is not made "access denied".
#[test]
fn a_refused_open_keeps_its_reason() {
    let cases = [
        (ABSENT, 2, io::ErrorKind::NotFound),
        (DENIED, 5, io::ErrorKind::PermissionDenied),
        (TAKEN, 183, io::ErrorKind::AlreadyExists),
        (IN_USE, 32, io::Error::from_raw_os_error(32).kind()),
        (
            STATUS_DELETE_PENDING,
            303,
            io::Error::from_raw_os_error(303).kind(),
        ),
    ];
    for (status, want, kind) in cases {
        for (index, call) in CALLS.into_iter().enumerate() {
            let refused = served(&[Err(status)], plain, call);
            assert_eq!(kind_of(refused), Some(kind), "{status:x}, call {index}");
            assert_eq!(code(served(&[Err(status)], plain, call)), Some(want));
        }
    }
}

/// A Windows without `OBJ_DONT_REPARSE` is asked again without it, for the same
/// name in the same way; every other refusal, and the second one, is final.
#[test]
fn an_unknown_flag_is_left_out_and_nothing_else() {
    for (index, call) in CALLS.into_iter().enumerate() {
        let finds = [Err(STATUS_INVALID_PARAMETER), Err(DENIED)];
        assert_eq!(code(served(&finds, plain, call)), Some(5), "call {index}");
        let opens = asked();
        let whole = opens.first().map(|first| Asked {
            object: 0x40,
            ..first.clone()
        });
        assert_eq!(opens.first().map(|first| first.object), Some(0x1040));
        assert_eq!(opens.last(), whole.as_ref(), "call {index}");
        assert_eq!(opens.len(), 2, "call {index}");
        let twice = [Err(STATUS_INVALID_PARAMETER); 2];
        assert_eq!(code(served(&twice, plain, call)), Some(87), "call {index}");
        let met = served(&[Err(STATUS_REPARSE_POINT)], plain, call);
        assert_eq!(code(met), Some(4395), "call {index}: the kernel's own");
    }
}

/// A held directory that has become a junction refuses every call by type, both
/// where the kernel met it, by either of its answers, and where the kernel does
/// not know the flag; it is not asked again. A directory that is no link keeps
/// the kernel's answer.
#[test]
fn a_held_directory_that_became_a_link_refuses_every_call() {
    for (index, call) in CALLS.into_iter().enumerate() {
        let kept = served(&[Err(NOT_RESOLVED)], plain, call);
        assert_eq!(code(kept), Some(1921), "call {index}");
    }
    for status in [STATUS_REPARSE_POINT, NOT_RESOLVED, STATUS_INVALID_PARAMETER] {
        for (index, call) in CALLS.into_iter().enumerate() {
            let refused = served(&[Err(status)], |kernel| kernel.root = LINKED, call);
            assert_eq!(code(refused), Some(267), "{status:x}, call {index}");
            assert_eq!((asked().len(), told()), (1, Vec::new()), "call {index}");
        }
    }
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    let followed = served(
        &[],
        |kernel| kernel.root = LINKED,
        |root| code(entry_at(root, &name(), flags).map(drop)),
    );
    assert_eq!(followed, Some(267), "before anything is followed");
    let cloud = served(
        &[Ok(DIRECTORY)],
        |kernel| kernel.root = CLOUD_DIRECTORY,
        |root| replace_at(root, &name(), &name()),
    );
    assert_eq!(code(cloud), None, "a driver's tag is no link");
}

/// A rename and a link ask the held directory just before each change: one that
/// became a junction after the source was opened, or after the newer form was
/// refused, changes nothing more.
#[test]
fn a_change_is_not_made_in_a_directory_that_became_a_link() {
    let turned = |turns: usize, changes: &[NtStatus], call: fn(&Open<'_>) -> io::Result<()>| {
        let refused = served(
            &[Ok(FILE)],
            |kernel| {
                kernel.turns = Some(turns);
                kernel.changes = changes.iter().copied().collect();
            },
            call,
        );
        (code(refused), told().len())
    };
    let replace: fn(&Open<'_>) -> io::Result<()> = |root| replace_at(root, &name(), &name());
    // The source is opened, then the name it is to take is looked at.
    assert_eq!(turned(2, &[], replace), (Some(267), 0));
    assert_eq!(turned(3, &[NOT_SUPPORTED], replace), (Some(267), 1));
    let both = [NOT_SUPPORTED; 2];
    assert_eq!(turned(4, &both, replace), (Some(267), 2));
    assert_eq!(
        turned(1, &[], |root| link_at(root, &name(), &name())),
        (Some(267), 0)
    );
}

/// A success with no handle is a refusal, not a null handle in use.
#[test]
fn a_null_handle_is_a_refusal() {
    let refused = served(
        &[Ok(FILE)],
        |kernel| kernel.real = Some(0),
        |root| {
            let refused = code(entry_at(root, &name(), OpenFlags::read()).map(drop));
            KERNEL.with_borrow_mut(|kernel| kernel.held.clear());
            refused
        },
    );
    assert_eq!(refused, Some(31));
    assert_eq!(asked().len(), 1, "nor asked again");
}

/// A link is refused by what each call would take it for, after the one open
/// that left it as itself.
#[test]
fn a_link_is_refused_and_never_opened_again() {
    let subdir = served(&[Ok(LINKED)], plain, |root| {
        code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
    });
    assert_eq!(subdir, Some(267), "as ENOTDIR");
    let entry = served(&[Ok(LINKED)], plain, |root| {
        code(entry_at(root, &name(), OpenFlags::create_truncate()).map(drop))
    });
    assert_eq!(entry, Some(1921), "as ELOOP");
    let removed = served(&[Ok(LINKED)], plain, |root| {
        code(remove_at(root, &name(), true))
    });
    assert_eq!((removed, told()), (Some(267), Vec::new()), "nor removed");
}

/// What a driver serves is opened through the driver, under the flag that stops
/// at a link, with nothing created the second time.
#[test]
fn a_drivers_file_is_opened_through_the_driver() -> Outcome {
    let flags = OpenFlags::create_truncate();
    served(&[Ok(CLOUD_FILE), Ok(CLOUD_FILE)], plain, |root| {
        entry_at(root, &name(), flags).map(drop)
    })?;
    let opens = asked();
    let [ref first, ref second] = opens[..] else {
        return Err("two opens".into());
    };
    assert_eq!(
        (first.disposition, first.list.clone()),
        (3, Some(owners(false)))
    );
    assert_eq!((first.options, first.object), ITSELF);
    assert_eq!((second.disposition, second.list.clone()), (1, None));
    assert_eq!((second.options, second.object), (0x20, 0x1040));
    assert_eq!(second.access, first.access);
    served(&[Ok(CLOUD_DIRECTORY), Ok(DIRECTORY)], plain, |root| {
        directory_at(root, &name(), READ_DIRECTORY).map(drop)
    })?;
    Ok(())
}

/// Where no driver takes the tag, or the kernel does not know the flag, a
/// directory is used as itself and a file, whose bytes would be a stub, is
/// refused. Any other refusal is passed on.
#[test]
fn an_unserved_tag_keeps_a_directory_and_refuses_a_file() -> Outcome {
    for status in [
        STATUS_REPARSE_POINT,
        STATUS_TAG_NOT_HANDLED,
        STATUS_INVALID_PARAMETER,
    ] {
        served(&[Ok(CLOUD_DIRECTORY), Err(status)], plain, |root| {
            directory_at(root, &name(), READ_DIRECTORY).map(drop)
        })?;
        let file = served(&[Ok(CLOUD_FILE), Err(status)], plain, |root| {
            code(entry_at(root, &name(), OpenFlags::read()).map(drop))
        });
        assert_eq!(file, Some(1920));
    }
    let other = served(&[Ok(CLOUD_DIRECTORY), Err(DENIED)], plain, |root| {
        code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
    });
    assert_eq!(other, Some(5));
    Ok(())
}

/// The second open is judged anew: a name that became a link, or another kind,
/// between the two is refused.
#[test]
fn a_swap_between_the_two_opens_is_judged() {
    for found in [LINKED, FILE] {
        let refused = served(&[Ok(CLOUD_DIRECTORY), Ok(found)], plain, |root| {
            code(directory_at(root, &name(), READ_DIRECTORY).map(drop))
        });
        assert_eq!(refused, Some(267), "{found:x?}");
    }
}

/// A question that fails refuses the call, whichever it is, and changes nothing.
#[test]
fn an_unanswered_question_is_a_refusal() {
    for answered in 0..4 {
        let refused = served(
            &vec![Ok(CLOUD_DIRECTORY); if answered < 2 { 1 } else { 2 }],
            |kernel| kernel.answers = Some(answered),
            |root| code(directory_at(root, &name(), READ_DIRECTORY).map(drop)),
        );
        assert_eq!(refused, Some(1450), "question {answered}");
    }
    for call in [
        |root: &Open<'_>| remove_at(root, &name(), false),
        |root: &Open<'_>| target_at(root, &name()).map(drop),
    ] {
        let refused = served(&[Ok(LINKED)], |kernel| kernel.answers = Some(1), call);
        assert_eq!((code(refused), told()), (Some(1450), Vec::new()));
    }
}

/// An entry that is no regular file is refused: a directory by what was asked of
/// it, a socket of WSL, and a pipe under an ordinary name.
#[test]
fn an_entry_is_a_regular_file_of_a_disk() {
    let entry = |finds: &[Result<Object, NtStatus>], file_type: u32, flags: OpenFlags| {
        served(
            finds,
            |kernel| kernel.file_type = file_type,
            |root| kind_of(entry_at(root, &name(), flags).map(drop)),
        )
    };
    let unsupported = Some(io::ErrorKind::Unsupported);
    let written = OpenFlags::read().with_access(Access::ReadWrite);
    assert_eq!(entry(&[Ok(DIRECTORY)], 1, OpenFlags::read()), unsupported);
    assert_eq!(
        entry(&[Ok(DIRECTORY)], 1, written),
        Some(io::ErrorKind::IsADirectory)
    );
    let socket = (ATTRIBUTE_REPARSE_POINT, TAG_AF_UNIX);
    let opens = [Ok(socket), Ok(socket)];
    assert_eq!(entry(&opens, 1, OpenFlags::read()), unsupported);
    assert_eq!(entry(&[Ok(FILE)], 3, OpenFlags::read()), unsupported);
    assert_eq!(entry(&[Ok(FILE)], 1, written), None);
    let access = asked().first().map(|asked| asked.access);
    assert_eq!(access, Some(0x12_019F), "to read and to write");
}

/// Following is one ordinary open, and only when it is stated.
#[test]
fn a_stated_follow_is_one_open_through_the_link() -> Outcome {
    let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    served(&[Ok(FILE)], plain, |root| {
        entry_at(root, &name(), flags).map(drop)
    })?;
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.options, open.object), (0x20, 0x40));
    Ok(())
}

/// Each kind in the terms of Unix; a link to a directory is a link.
#[test]
fn a_kind_is_read_from_the_attributes_and_the_tag() {
    let point = ATTRIBUTE_REPARSE_POINT;
    let cases = [
        (FILE, FileKind::File),
        (DIRECTORY, FileKind::Directory),
        (LINKED, FileKind::Symlink),
        ((point, 0xA000_000C), FileKind::Symlink),
        ((point, 0xA000_001D), FileKind::Symlink),
        (CLOUD_FILE, FileKind::File),
        (CLOUD_DIRECTORY, FileKind::Directory),
        ((point, 0x8000_0013), FileKind::File),
        ((point, 0x8000_0023), FileKind::Socket),
        ((point, 0x8000_0024), FileKind::Fifo),
        ((point, 0x8000_0025), FileKind::CharDevice),
        ((point, 0x8000_0026), FileKind::BlockDevice),
    ];
    for (found, want) in cases {
        let kind = served(&[Ok(found)], plain, |root| {
            let owned = open_one(root, &name(), Ask::itself(0))?;
            Facts::of(&owned.open()).map(Facts::kind)
        });
        assert_eq!(kind.ok(), Some(want), "{found:x?}");
    }
}

/// A create carries its access list in the call that makes the object, or none
/// where the directory's is wanted, replaces nothing, and follows nothing.
#[test]
fn a_create_carries_its_protection() -> Outcome {
    for (new, options, list) in [
        (New::OwnersFile, 0x20_0020, Some(owners(false))),
        (New::InheritingFile, 0x20_0020, None),
        (New::OwnersDirectory, 0x20_0021, Some(owners(true))),
        (New::InheritingDirectory, 0x20_0021, None),
    ] {
        served(&[Ok(FILE)], plain, |root| {
            create_at(root, &name(), GENERIC_WRITE, new).map(drop)
        })?;
        assert_eq!(
            asked(),
            [Asked {
                name: "k".to_owned(),
                access: 0x12_0196,
                disposition: 2,
                options,
                object: 0x1040,
                list,
            }]
        );
    }
    Ok(())
}

/// A list that cannot be made refuses the create before anything is made.
#[test]
fn a_create_without_a_list_is_not_made() {
    served(
        &[],
        |kernel| kernel.unlisted = true,
        |root| {
            assert!(create_at(root, &name(), GENERIC_WRITE, New::OwnersFile).is_err());
            assert!(entry_at(root, &name(), OpenFlags::create_truncate()).is_err());
        },
    );
    assert_eq!(asked(), []);
}

/// A removal takes the name of the kind it was asked for, a link with the files;
/// the wrong kind is refused before anything is told.
#[test]
fn a_removal_takes_its_own_kind_alone() -> Outcome {
    for (found, is_directory) in [(FILE, false), (LINKED, false), (DIRECTORY, true)] {
        served(&[Ok(found)], plain, |root| {
            remove_at(root, &name(), is_directory)
        })?;
        assert_eq!(told(), [Told::DisposeEx(0x13)], "{found:x?}");
        let access = asked().first().map(|asked| asked.access);
        assert_eq!(access, Some(0x11_0080));
        let refused = served(&[Ok(found)], plain, |root| {
            code(remove_at(root, &name(), !is_directory))
        });
        let want = if is_directory { 336 } else { 267 };
        assert_eq!((refused, told()), (Some(want), Vec::new()), "{found:x?}");
    }
    Ok(())
}

/// The statuses of a file system that lacks an operation, with their codes.
const MISSING: [(NtStatus, i32); 3] = [
    (NOT_IMPLEMENTED, 1),
    (NOT_SUPPORTED, 50),
    (STATUS_INVALID_PARAMETER, 87),
];

/// The newer delete is tried without the read-only flag, then the older one,
/// where the one before is missing, and nowhere else.
#[test]
fn a_removal_falls_back_only_where_the_new_one_is_missing() -> Outcome {
    let remove = |changes: &[NtStatus]| {
        served(
            &[Ok(DIRECTORY)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| remove_at(root, &name(), true),
        )
    };
    for (status, _code) in MISSING {
        remove(&[status])?;
        assert_eq!(told(), [Told::DisposeEx(0x13), Told::DisposeEx(3)]);
        remove(&[status, status])?;
        assert_eq!(
            told(),
            [Told::DisposeEx(0x13), Told::DisposeEx(3), Told::Dispose(1)]
        );
        assert_eq!(code(remove(&[status, NOT_EMPTY])), Some(145));
        assert_eq!(told().len(), 2, "the second form's answer is final");
        assert_eq!(code(remove(&[status, status, NOT_EMPTY])), Some(145));
    }
    assert_eq!(
        kind_of(remove(&[NOT_EMPTY])),
        Some(io::ErrorKind::DirectoryNotEmpty)
    );
    assert_eq!(told(), [Told::DisposeEx(0x13)], "asked once");
    Ok(())
}

/// A rename names the held directory and replaces; it is tried without the
/// read-only flag, then in the older form, where the one before is missing, and
/// nowhere else.
#[test]
fn a_replace_names_the_held_directory() -> Outcome {
    let to = Component::of("target")?;
    let replace = |changes: &[NtStatus]| {
        served(
            &[Ok(FILE)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| replace_at(root, &name(), &to),
        )
    };
    let new = Told::Named(65, 0x43, "target".to_owned());
    let plainer = Told::Named(65, 3, "target".to_owned());
    let old = Told::Named(10, 1, "target".to_owned());
    replace(&[])?;
    assert_eq!(told(), std::slice::from_ref(&new));
    assert_eq!(asked().first().map(|asked| asked.access), Some(0x11_0080));
    for (status, _code) in MISSING {
        replace(&[status])?;
        assert_eq!(told(), [new.clone(), plainer.clone()]);
        replace(&[status, status])?;
        assert_eq!(told(), [new.clone(), plainer.clone(), old.clone()]);
        assert_eq!(code(replace(&[status, DENIED])), Some(5));
        assert_eq!(told().len(), 2, "the second form's answer is final");
        assert_eq!(code(replace(&[status, status, DENIED])), Some(5));
    }
    assert_eq!(code(replace(&[IN_USE])), Some(32));
    assert_eq!(told(), [new], "asked once");
    Ok(())
}

/// A directory takes a directory's name alone, and nothing else takes one; a link
/// to a directory and a driver's directory are what they are to every call. A
/// refusal tells the kernel nothing. A look that was denied decides nothing: the
/// rename asks for another right.
#[test]
fn a_replace_looks_at_what_it_replaces() {
    let cases = [
        (FILE, Ok(FILE), None),
        (FILE, Ok(LINKED), None),
        (LINKED, Ok(FILE), None),
        (DIRECTORY, Ok(DIRECTORY), None),
        (FILE, Err(ABSENT), None),
        (FILE, Ok(DIRECTORY), Some(336)),
        (LINKED, Ok(DIRECTORY), Some(336)),
        (FILE, Ok(CLOUD_DIRECTORY), Some(336)),
        (DIRECTORY, Ok(FILE), Some(267)),
        (DIRECTORY, Ok(LINKED), Some(267)),
        (FILE, Err(DENIED), None),
        (FILE, Err(IN_USE), Some(32)),
    ];
    for (source, target, want) in cases {
        let done = served(&[Ok(source), target], plain, |root| {
            replace_at(root, &name(), &name())
        });
        assert_eq!(code(done), want, "{source:x?} over {target:x?}");
        let changes = usize::from(want.is_none());
        assert_eq!(told().len(), changes, "{source:x?} over {target:x?}");
        let look = asked().last().map(|look| (look.access, look.options));
        assert_eq!(look, Some((0x10_0080, 0x20_0020)), "a look, at the name");
    }
}

/// The longest name fits what a rename is told.
#[test]
fn the_longest_name_is_told_whole() -> Outcome {
    let longest = "n".repeat(255);
    let to = Component::of(&longest)?;
    served(&[Ok(FILE)], plain, |root| replace_at(root, &name(), &to))?;
    assert_eq!(told(), [Told::Named(65, 0x43, longest)]);
    Ok(())
}

/// A link never replaces, and a volume without links says so in a type.
#[test]
fn a_link_never_replaces() -> Outcome {
    let to = Component::of("target")?;
    let link = |changes: &[NtStatus]| {
        served(
            &[Ok(FILE)],
            |kernel| kernel.changes = changes.iter().copied().collect(),
            |root| link_at(root, &name(), &to),
        )
    };
    link(&[])?;
    assert_eq!(told(), [Told::Named(11, 0, "target".to_owned())]);
    assert_eq!(asked().first().map(|asked| asked.access), Some(0x10_0180));
    assert_eq!(kind_of(link(&[TAKEN])), Some(io::ErrorKind::AlreadyExists));
    for (status, code) in MISSING {
        let refused = link(&[status]).err().ok_or("no links is a refusal")?;
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert!(
            refused.to_string().contains(&format!("os error {code}")),
            "the system's own answer is kept: {refused}"
        );
    }
    Ok(())
}

/// A held directory that cannot be asked whether it is a link refuses with the
/// question's own error, even one that would mean a missing operation if the
/// change had answered it; nothing is changed, and no other form is tried.
#[test]
fn an_unanswered_look_is_not_a_missing_operation() {
    for (_status, missing) in MISSING {
        // A replace has asked its source what it is before.
        let link: Call = |root| link_at(root, &name(), &name());
        let replace: Call = |root| replace_at(root, &name(), &name());
        let calls = [(0, link), (1, replace)];
        for (answered, call) in calls {
            let refused = served(
                &[Ok(FILE)],
                |kernel| {
                    kernel.answers = Some(answered);
                    kernel.unanswered = missing;
                },
                call,
            );
            assert_eq!((code(refused), told()), (Some(missing), Vec::new()));
        }
    }
}

/// The target is read up to what the kernel wrote, and a failed read, a file
/// that is no link and a cut answer are refusals.
#[test]
fn a_link_target_is_read_from_what_was_written() -> Outcome {
    let mut stored = vec![3, 0, 0, 0xA0, 12, 0, 0, 0, 0, 0, 4, 0, 4, 0, 0, 0];
    stored.extend([b'a', 0, b'b', 0]);
    let read = |found: Object, stored: Result<Vec<u8>, i32>| {
        served(
            &[Ok(found)],
            |kernel| kernel.stored = stored,
            |root| target_at(root, &name()),
        )
    };
    assert_eq!(read(LINKED, Ok(stored.clone()))?, OsString::from("ab"));
    for found in [FILE, CLOUD_FILE] {
        let refused = read(found, Ok(stored.clone()));
        assert_eq!(kind_of(refused), Some(io::ErrorKind::InvalidInput));
    }
    assert_eq!(code(read(LINKED, Err(5))), Some(5));
    stored.pop();
    let cut = read(LINKED, Ok(stored));
    assert_eq!(kind_of(cut), Some(io::ErrorKind::InvalidData));
    Ok(())
}

/// One part of a listing: a single entry `name`.
fn entry(name: &str) -> Vec<u8> {
    let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut bytes = vec![0_u8; wide::ENTRY_NAME];
    bytes.splice(60..61, [u8::try_from(units.len()).unwrap_or(u8::MAX)]);
    bytes.extend(units);
    bytes
}

/// Lists a directory whose parts are `parts`.
fn list(parts: Vec<Result<Vec<u8>, i32>>, limits: ListLimits) -> io::Result<Vec<String>> {
    served(
        &[Ok(DIRECTORY)],
        |kernel| kernel.listing = parts.into(),
        |root| {
            let mut collector = Collector::new(limits);
            names_at(root, &mut collector)?;
            Ok(collector.finish().names().to_vec())
        },
    )
}

/// A listing reads the held directory through a handle of its own, part by part
/// to the end; the empty root of a volume is empty; an error anywhere else, and
/// an answer that does not read, are refusals.
#[test]
fn a_listing_ends_where_the_kernel_says() -> Outcome {
    let all = ListLimits::default();
    let parts = vec![Ok(entry(".")), Ok(entry("b")), Ok(entry("a"))];
    assert_eq!(list(parts.clone(), all)?, ["a", "b"]);
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.name.as_str(), open.access), ("", 0x10_0081));
    assert_eq!(list(Vec::new(), all)?, [""; 0]);
    assert_eq!(list(vec![Err(2)], all)?, [""; 0], "an empty root");
    assert_eq!(code(list(vec![Err(5)], all)), Some(5));
    assert_eq!(code(list(vec![Ok(entry("a")), Err(2)], all)), Some(2));
    let damaged = list(vec![Ok(vec![0xff; 80])], all);
    assert_eq!(kind_of(damaged), Some(io::ErrorKind::InvalidData));
    assert_eq!(
        list(parts, ListLimits::new(1, 9))?,
        ["b"],
        "a ceiling ends it"
    );
    Ok(())
}

/// A flush asks for the right to add files to the directory and no more, says so
/// when it is refused, flushes once, and passes a failed flush on.
#[test]
fn a_flush_opens_the_directory_for_writing() -> Outcome {
    let sync = |finds: &[Result<Object, NtStatus>], error: Option<i32>| {
        served(
            finds,
            |kernel| kernel.unflushed = error,
            |root| Flusher::of(root)?.flush(),
        )
    };
    sync(&[Ok(DIRECTORY)], None)?;
    let flushed = KERNEL.with_borrow(|kernel| kernel.flushed);
    assert_eq!(flushed, 1, "the kernel was asked to flush");
    let opens = asked();
    let open = opens.first().ok_or("one open")?;
    assert_eq!((open.name.as_str(), open.access), ("", 0x10_0082));
    assert_eq!(code(sync(&[Err(DENIED)], None)), Some(5));
    assert_eq!(code(sync(&[Ok(DIRECTORY)], Some(1117))), Some(1117));
    Ok(())
}

/// A handle that becomes a `File` is closed by the file and not here. The
/// handle is a real one, a finished thread's, so a second close would be an
/// error Miri stops at.
#[test]
fn a_handle_given_to_a_file_is_closed_by_the_file_alone() -> Outcome {
    use std::os::windows::io::IntoRawHandle as _;
    let real = std::thread::Builder::new().spawn(|| {})?.into_raw_handle();
    served(&[], plain, |root| {
        let file = Owned {
            api: root.api,
            handle: real,
        }
        .into_file();
        assert_eq!(file.as_raw_handle(), real);
        assert_eq!(Open::of(&STAND_IN, &file).handle, real);
        // The stand-in's close would end the test: it never opened this one.
        drop(file);
    });
    Ok(())
}

/// A new file with the access list of another.
mod like;

/// The live kernel, for what Unix has no word for.
#[cfg(not(miri))]
mod live {
    use std::fs;
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::super::super::{Dir, OpenFlags};
    use super::*;

    /// Names equal but for case are one name to every call.
    #[test]
    fn a_name_is_found_whatever_its_case() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_new("README")?.write_all(b"old")?;
        dir.create_dir("Folder")?;
        let taken = Some(io::ErrorKind::AlreadyExists);
        assert_eq!(kind_of(dir.create_new("readme")), taken);
        assert_eq!(kind_of(dir.create_dir("FOLDER")), taken);
        assert_eq!(dir.kind("ReadMe")?, FileKind::File);
        drop(dir.open_subdir("fOLDER")?);
        dir.create_new("part")?.write_all(b"new")?;
        assert_eq!(kind_of(dir.publish_new("PART", "Readme")), taken);
        assert_eq!(fs::read(tmp.path().join("README"))?, b"old");
        dir.replace("PART", "readme")?;
        assert_eq!(fs::read(tmp.path().join("README"))?, b"new");
        dir.remove_file("rEADME")?;
        assert_eq!(dir.entry_names(ListLimits::default())?.names(), ["Folder"]);
        Ok(())
    }

    /// What Windows reads specially never reaches the file it would reach.
    #[test]
    fn a_name_windows_reads_specially_reaches_nothing() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_new("f")?.write_all(b"kept")?;
        for name in ["f.", "f ", "f::$DATA", "f:s", "NUL", r".\f", r"..\f", "f?"] {
            let refused = Some(io::ErrorKind::InvalidInput);
            let flags = OpenFlags::create_truncate();
            assert_eq!(kind_of(dir.open_entry(name, flags)), refused, "{name:?}");
            assert_eq!(kind_of(dir.remove_file(name)), refused, "{name:?}");
        }
        assert_eq!(fs::read(tmp.path().join("f"))?, b"kept");
        Ok(())
    }

    /// A name another handle does not share is refused, and nothing changes.
    #[test]
    fn an_unshared_file_is_neither_replaced_nor_removed() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_new("f")?.write_all(b"kept")?;
        dir.create_new("new")?.write_all(b"new")?;
        let held = File::options()
            .read(true)
            .share_mode(1)
            .open(tmp.path().join("f"))?;
        assert!(dir.replace("new", "f").is_err(), "over a held name");
        assert_eq!(code(dir.remove_file("f")), Some(32));
        drop(held);
        assert_eq!(fs::read(tmp.path().join("f"))?, b"kept");
        assert_eq!(fs::read(tmp.path().join("new"))?, b"new");
        Ok(())
    }

    /// The right on the directory is enough to replace a file that names only
    /// others, as on Unix: here one that only the system may open.
    #[test]
    fn a_file_of_others_is_replaced_by_the_directorys_right() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_new("f")?.write_all(b"theirs")?;
        dir.create_new("new")?.write_all(b"new")?;
        let user = std::env::var("USERNAME")?;
        set_access(&tmp.path().join("f"), &["/remove", &user])?;
        let root = Open::of(&NATIVE, &dir.held);
        let look = open_one(&root, &Component::of("f")?, Ask::itself(0)).map(drop);
        writeln!(io::stderr(), "a look at it: {look:?}")?;
        assert_eq!(code(look), Some(5), "the look is denied");
        dir.replace("new", "f")?;
        assert_eq!(fs::read(tmp.path().join("f"))?, b"new");
        assert!(dir.kind("new").is_err(), "the old name is gone");
        Ok(())
    }

    /// `FSCTL_SET_REPARSE_POINT`.
    const SET_REPARSE_POINT: u32 = 0x9_00A4;

    /// Marks the directory `path` with a tag of no driver: `REPARSE_GUID_DATA_BUFFER`
    /// with one byte of data. Bit 28 lets a directory with the tag have children;
    /// bit 29, which would make it a link, is clear.
    fn mark(path: &Path) -> io::Result<()> {
        let mut told = [0_u8; 25];
        told[..4].copy_from_slice(&0x1000_7A21_u32.to_le_bytes());
        told[4] = 1;
        told[8..24].fill(0x5A);
        set_point(path, &told)
    }

    /// Turns the empty directory `path` itself into a junction to `target`:
    /// `REPARSE_DATA_BUFFER` with a mount point's names, the second of them empty.
    fn turn_into_junction(path: &Path, target: &Path) -> io::Result<()> {
        let text = format!(r"\??\{}", target.display());
        let names: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let short = |size: usize| u16::try_from(size).map_err(io::Error::other);
        let length = short(names.len())?;
        // Four lengths and offsets, the name, its zero, and the empty name's.
        let data = short(names.len().saturating_add(12))?;
        let mut told = JUNCTION.to_le_bytes().to_vec();
        for word in [data, 0, 0, length, length.saturating_add(2), 0] {
            told.extend(word.to_le_bytes());
        }
        told.extend(names);
        told.extend([0; 4]);
        set_point(path, &told)
    }

    /// Gives `path` the reparse point `told`, through a second handle, as any
    /// program with write access may.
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

    /// The names in `path`, each with its bytes, or `None` for a directory.
    fn contents(path: &Path) -> io::Result<BTreeMap<OsString, Option<Vec<u8>>>> {
        fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                let bytes = if entry.file_type()?.is_dir() {
                    None
                } else {
                    Some(fs::read(entry.path())?)
                };
                Ok((entry.file_name(), bytes))
            })
            .collect()
    }

    /// The held directory itself is turned into a junction to `outside`. Every
    /// call refuses, and nothing in `outside` is reached or changed, a rename and
    /// a link of a source opened before the turn and moved away included.
    #[test]
    fn a_held_directory_turned_into_a_junction_leads_nowhere() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let (inner, outside) = (tmp.path().join("held"), tmp.path().join("outside"));
        fs::create_dir(&inner)?;
        fs::create_dir(&outside)?;
        fs::create_dir(outside.join("sub"))?;
        fs::write(outside.join("victim"), b"kept")?;
        let before = contents(&outside)?;

        let dir = Dir::open(&inner)?;
        dir.create_new("part")?.write_all(b"in")?;
        let root = Open::of(&NATIVE, &dir.held);
        let part = Component::of("part")?;
        let source = open_one(&root, &part, Ask::itself(DELETE | WRITE_ATTRIBUTES))?;
        fs::rename(inner.join("part"), tmp.path().join("moved"))?;
        turn_into_junction(&inner, &outside)?;
        assert_eq!(contents(&inner)?, before, "the path leads to `outside` now");

        let planted = Component::of("planted")?;
        let source_file = File::open(tmp.path().join("moved"))?;
        let follow = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
        let calls = [
            ("subdir", dir.open_subdir("sub").map(drop)),
            (
                "read",
                dir.open_entry("victim", OpenFlags::read()).map(drop),
            ),
            ("follow", dir.open_entry("victim", follow).map(drop)),
            (
                "truncate",
                dir.open_entry("victim", OpenFlags::create_truncate())
                    .map(drop),
            ),
            ("kind", dir.kind("victim").map(drop)),
            ("read_link", dir.read_link("victim").map(drop)),
            ("create_new", dir.create_new("planted").map(drop)),
            (
                "create_new_inherited",
                dir.create_new_inherited("planted").map(drop),
            ),
            ("create_dir", dir.create_dir("planted")),
            ("create_dir_inherited", dir.create_dir_inherited("planted")),
            (
                "create_new_like",
                dir.create_new_like("planted", &source_file).map(drop),
            ),
            ("remove_file", dir.remove_file("victim")),
            ("remove_dir", dir.remove_dir("sub")),
            ("replace", dir.replace("victim", "planted")),
            ("publish_new", dir.publish_new("victim", "planted")),
            ("sync", dir.sync()),
            (
                "entry_names",
                dir.entry_names(ListLimits::default()).map(drop),
            ),
            ("link", link_as(&source.open(), &root, &planted)),
            ("rename", rename_over(&source.open(), &root, &planted)),
        ];
        for &(call, ref answered) in &calls {
            writeln!(io::stderr(), "{call}: {answered:?}")?;
        }
        assert_eq!(contents(&outside)?, before, "`outside` is untouched");
        for (call, answered) in calls {
            assert_eq!(code(answered), Some(267), "{call} refuses the held link");
        }
        // What stops a call that does not look first is Windows and the flag.
        let victim = Component::of("victim")?;
        let stopped = open_at(&root, &victim, Ask::itself(0)).map(drop);
        writeln!(io::stderr(), "the kernel's own answer: {stopped:x?}")?;
        let status = stopped.err().ok_or("the flag stops the open")?;
        assert_eq!(status_error(&NATIVE, status).raw_os_error(), Some(1921));
        assert_eq!(fs::read(tmp.path().join("moved"))?, b"in", "still there");
        Ok(())
    }

    /// What this Windows does when a rename meets a directory, without the look
    /// `replace` takes first: shown for the record, since Microsoft documents it
    /// for the older rename alone. What must hold is asserted: a directory with
    /// something in it is never lost, and neither is what was to be renamed.
    #[test]
    fn a_rename_never_loses_what_a_directory_holds() -> Outcome {
        for (source, target) in [
            ("file", "empty"),
            ("file", "full"),
            ("folder", "file"),
            ("folder", "empty"),
            ("folder", "full"),
        ] {
            let tmp = tempfile::tempdir()?;
            let dir = Dir::open(tmp.path())?;
            dir.create_new("file")?.write_all(b"file")?;
            for (name, inside) in [("empty", None), ("full", Some("a")), ("folder", Some("b"))] {
                dir.create_dir(name)?;
                if let Some(inside) = inside {
                    drop(dir.open_subdir(name)?.create_new(inside)?);
                }
            }
            let root = Open::of(&NATIVE, &dir.held);
            let opened = open_one(&root, &Component::of(source)?, Ask::itself(DELETE))?;
            let done = rename_over(&opened.open(), &root, &Component::of(target)?);
            drop(opened);
            writeln!(io::stderr(), "{source} over {target}: {done:?}")?;
            let full = contents(&tmp.path().join("full"))?;
            assert!(full.contains_key(&OsString::from("a")), "{source}: kept");
            let now = tmp.path().join(if done.is_ok() { target } else { source });
            if source == "file" {
                assert_eq!(fs::read(now)?, b"file", "over {target}");
            } else {
                let moved = contents(&now)?;
                assert!(moved.contains_key(&OsString::from("b")), "over {target}");
            }
        }
        Ok(())
    }

    /// Whether nobody else holds `path`: it opens for one handle alone.
    fn is_free(path: &Path) -> io::Result<bool> {
        let alone = File::options()
            .read(true)
            .share_mode(0)
            .custom_flags(BACKUP_SEMANTICS)
            .open(path);
        match alone {
            Ok(_alone) => Ok(true),
            Err(error) if error.raw_os_error() == Some(32) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether `path` is free before `limit` has passed. A scanner that holds a
    /// new file for a moment is waited out; a child that got the handle holds it
    /// for as long as it runs, so no wait makes that one free.
    fn becomes_free(path: &Path, limit: Duration) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            let free = is_free(path)?;
            if free || start.elapsed() >= limit {
                return Ok(free);
            }
            std::thread::yield_now();
        }
    }

    /// A child started while a `Dir` and its files are open gets none of them:
    /// once they are closed here, each name is free while the child still runs.
    /// The file the child is given on purpose is not, so the question works.
    #[test]
    fn no_child_process_gets_a_handle() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("root");
        fs::create_dir(&path)?;
        let dir = Dir::open(&path)?;
        dir.create_dir("sub")?;
        let sub = dir.open_subdir("sub")?;
        let clone = sub.try_clone()?;
        let files = [
            dir.create_new("new")?,
            dir.create_new_inherited("inherited")?,
            dir.open_entry("opened", OpenFlags::create_truncate())?,
        ];
        let mut child = Command::new("cmd")
            .args(["/D", "/C", "set /p line="])
            .stdin(Stdio::piped())
            .stdout(dir.create_new("given")?)
            .stderr(Stdio::null())
            .spawn()?;
        drop((dir, sub, clone, files));
        let free = ["", "sub", "new", "inherited", "opened"]
            .map(|name| becomes_free(&path.join(name), Duration::from_secs(5)));
        let given = is_free(&path.join("given"));
        let running = child.try_wait()?.is_none();
        // Its end of the pipe closes, so it reads the end and leaves.
        drop(child.stdin.take());
        child.wait()?;
        assert!(running, "the child ran all the while");
        let free = free.into_iter().collect::<io::Result<Vec<_>>>()?;
        assert_eq!(free, [true; 5], "the child holds none of them");
        assert!(!given?, "the child holds what it was given");
        Ok(())
    }

    /// What `icacls` says of `path`, without the path.
    pub(super) fn icacls(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
        let run = Command::new("icacls").arg(path).output()?;
        let said = String::from_utf8_lossy(&run.stdout).into_owned();
        let shown = path.display().to_string();
        Ok(said.replace(&shown, "").split_whitespace().collect())
    }

    /// Changes the access list of `path` by `icacls` with `told`.
    pub(super) fn set_access(path: &Path, told: &[&str]) -> Outcome {
        let run = Command::new("icacls").arg(path).args(told).output()?;
        if run.status.success() {
            Ok(())
        } else {
            Err(format!("icacls {told:?} failed: {run:?}").into())
        }
    }

    /// The lists of a file made in `path` by `create_new_inherited`, by
    /// `create_new` and by `std`.
    fn lists_of_new_files(path: &Path) -> Result<[String; 3], Box<dyn std::error::Error>> {
        let dir = Dir::open(path)?;
        drop(dir.create_new_inherited("inherited")?);
        drop(dir.create_new("owners")?);
        fs::write(path.join("ordinary"), b"")?;
        let lists = [
            icacls(&path.join("inherited"))?,
            icacls(&path.join("owners"))?,
            icacls(&path.join("ordinary"))?,
        ];
        writeln!(io::stderr(), "inherited, owners, ordinary: {lists:?}")?;
        assert!(lists.iter().all(|list| list.contains(":(")), "{lists:?}");
        Ok(lists)
    }

    /// `create_new_inherited` gives the list any program's new file has there:
    /// with the entry the directory hands down (`(I)`), for everyone (`S-1-1-0`)
    /// to read; `create_new` takes none.
    #[test]
    fn an_inherited_file_has_its_directorys_access() -> Outcome {
        let tmp = tempfile::tempdir()?;
        set_access(tmp.path(), &["/grant", "*S-1-1-0:(OI)(CI)(R)"])?;
        let [inherited, owners, ordinary] = lists_of_new_files(tmp.path())?;
        assert!(ordinary.contains("(I)(R)"), "an ordinary file: {ordinary}");
        assert_eq!(inherited, ordinary);
        assert!(!owners.contains("(I)"), "the owner's file: {owners}");
        // A directory takes the entry with what it hands on in its turn.
        Dir::open(tmp.path())?.create_dir_inherited("made")?;
        fs::create_dir(tmp.path().join("std"))?;
        let [made, plain] = ["made", "std"].map(|name| icacls(&tmp.path().join(name)));
        let (made, plain) = (made?, plain?);
        assert!(plain.contains("(I)(OI)(CI)(R)"), "a directory: {plain}");
        assert_eq!(made, plain);
        Ok(())
    }

    /// Where the directory hands nothing down, `create_new_inherited` gives the
    /// default list of the process, as any program's new file has it. The entry
    /// for everyone is the directory's own: no `(OI)`, so no file takes it. The others
    /// are removed by name too: a new directory may hold what it inherited without
    /// the mark that `/inheritance:r` goes by.
    #[test]
    fn a_file_has_the_default_access_where_nothing_is_inherited() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let bare = ["/inheritance:r", "/grant:r", "*S-1-1-0:(F)"];
        set_access(tmp.path(), &bare)?;
        let user = std::env::var("USERNAME")?;
        let others = ["/remove", "*S-1-5-18", "*S-1-5-32-544", "*S-1-3-0", &user];
        set_access(tmp.path(), &others)?;
        let [inherited, _owners, ordinary] = lists_of_new_files(tmp.path())?;
        assert!(!ordinary.contains("(I)"), "an ordinary file: {ordinary}");
        assert_eq!(inherited, ordinary);
        Ok(())
    }

    /// A directory with a reparse tag that is no link, and no driver, is an
    /// ordinary folder: described, entered, listed, written in and synced.
    #[test]
    fn a_directory_with_a_drivers_tag_is_usable() -> Outcome {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open(tmp.path())?;
        dir.create_dir("marked")?;
        mark(&tmp.path().join("marked"))?;
        assert_eq!(dir.kind("marked")?, FileKind::Directory);
        let marked = dir.open_subdir("marked")?;
        marked.create_new("f")?.write_all(b"in")?;
        marked.replace("f", "g")?;
        marked.sync()?;
        assert_eq!(marked.entry_names(ListLimits::default())?.names(), ["g"]);
        marked.remove_file("g")?;
        drop(marked);
        dir.remove_dir("marked")?;
        Ok(())
    }

    /// An empty root has no `.`; a directory below it lists nothing either way.
    /// The root of the system volume lists, through the same calls.
    #[test]
    fn a_volume_root_is_opened_and_listed() -> Outcome {
        let root = format!(r"{}\", std::env::var("SystemDrive")?);
        let dir = Dir::open(root)?;
        assert!(!dir.entry_names(ListLimits::default())?.names().is_empty());
        Ok(())
    }
}
