//! The Win32 seam against stand-ins (run by the `miri-unsafe` lane) and the
//! live kernel.
//!
//! Each stand-in reads and writes the whole of the buffer it is told of, so a
//! buffer shorter than its declared size, or aligned for less than what it
//! holds, is undefined behaviour Miri reports.

use std::cell::RefCell;

use super::*;

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Which call a test makes fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    /// `CreateFileW`.
    CreateFile,
    /// `CreateDirectoryW`.
    CreateDirectory,
    /// `GetVolumeInformationByHandleW`.
    Volume,
    /// `GetFileInformationByHandleEx`.
    Information,
    /// `GetTokenInformation(TokenUser)`.
    User,
    /// `GetTokenInformation(TokenOwner)`.
    MadeAs,
    /// `GetKernelObjectSecurity`.
    Security,
}

/// What a create was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    /// The name, without its closing zero.
    name: Vec<u16>,
    /// The access, share, disposition and flags of a file; `None` for a
    /// directory.
    file: Option<[u32; 4]>,
    /// Whether a child process would get the handle.
    inherit: Bool,
}

/// The stand-in kernel's state for one test.
struct Kernel {
    /// The call that fails, and its error.
    fails: Option<(Call, i32)>,
    /// The error the last failed call left.
    error: i32,
    /// The token's user.
    user: Vec<u8>,
    /// The token's default owner.
    made_as: Vec<u8>,
    /// How far past the token buffer the answer's pointer is moved.
    stray: usize,
    /// The volume's flags.
    volume_flags: u32,
    /// The object's attributes.
    attributes: u32,
    /// The object's descriptor: the one it was created with, unless a test
    /// puts another here.
    descriptor: Vec<u8>,
    /// Keeps `descriptor` over the one a create names.
    ignores_protection: bool,
    /// The room each read of a descriptor offered.
    rooms: Vec<u32>,
    /// Whether the descriptor is always four bytes longer than the room offered.
    grows: bool,
    /// The object's id.
    id: [u8; 16],
    /// The create that was asked for.
    asked: Option<Asked>,
    /// The handle a create returns.
    handle: Handle,
    /// Handles opened.
    opened: usize,
    /// Handles closed.
    closed: usize,
}

/// The handle the stand-in hands out: never dereferenced.
fn plain_handle() -> Handle {
    std::ptr::without_provenance_mut(0x40)
}

impl Default for Kernel {
    fn default() -> Self {
        Self {
            fails: None,
            error: 0,
            user: user_sid(),
            made_as: user_sid(),
            stray: 0,
            volume_flags: PERSISTENT_ACLS,
            attributes: 0x20,
            descriptor: Vec::new(),
            ignores_protection: false,
            rooms: Vec::new(),
            grows: false,
            id: [7; 16],
            asked: None,
            handle: plain_handle(),
            opened: 0,
            closed: 0,
        }
    }
}

thread_local! {
    /// The stand-in kernel this thread's test drives.
    static KERNEL: RefCell<Kernel> = RefCell::new(Kernel::default());
}

/// `S-1-5-21-9`, the stand-in's user.
fn user_sid() -> Vec<u8> {
    vec![1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 9, 0, 0, 0]
}

/// Start a test on a fresh kernel, changed by `with`.
fn serve(with: impl FnOnce(&mut Kernel)) {
    KERNEL.with_borrow_mut(|kernel| {
        *kernel = Kernel::default();
        with(kernel);
    });
}

/// Whether `call` is the one that fails, its error left when so.
fn failing(call: Call) -> bool {
    KERNEL.with_borrow_mut(|kernel| match kernel.fails {
        Some((which, error)) if which == call => {
            kernel.error = error;
            true
        }
        _ => false,
    })
}

/// Fail with `code` as the last error.
fn fail(code: i32) -> Bool {
    KERNEL.with_borrow_mut(|kernel| kernel.error = code);
    0
}

/// The self-relative descriptor at `pointer`, read as the kernel reads it: the
/// header, then the list as far as the list itself says. Every byte is read
/// through the pointer, so one outside the buffer is an error Miri stops at.
///
/// # Safety
///
/// `pointer` is null, or points at a live descriptor aligned to four bytes.
pub(in crate::fs) unsafe fn descriptor_at(pointer: *const c_void) -> Option<Vec<u8>> {
    if pointer.is_null() {
        return None;
    }
    assert_eq!(pointer.addr() % 4, 0, "aligned for a descriptor");
    let start = pointer.cast::<u8>();
    // SAFETY: the caller passes a live descriptor, which starts with 20 bytes.
    let header = unsafe { start.cast::<[u8; 20]>().read() };
    let mut whole = header.to_vec();
    let at = usize::from(u16::from_le_bytes([header[16], header[17]]));
    if at != 0 {
        // SAFETY: the list is where the header says, and starts with its size.
        let list = unsafe { start.wrapping_add(at).cast::<[u8; 4]>().read() };
        let end = at.saturating_add(usize::from(u16::from_le_bytes([list[2], list[3]])));
        // SAFETY: the list goes as far as it says.
        whole.extend((20..end).map(|at| unsafe { start.wrapping_add(at).read() }));
    }
    Some(whole)
}

/// Record a create: its name read to the closing zero, and its protection.
fn record(name: *const u16, security: *const SecurityAttributes, file: Option<[u32; 4]>) {
    let mut read = Vec::new();
    let mut at = name;
    loop {
        // SAFETY: the module passes a zero-terminated name; the walk stops at
        // the zero.
        let unit = unsafe { at.read() };
        if unit == 0 {
            break;
        }
        read.push(unit);
        at = at.wrapping_add(1);
    }
    // SAFETY: the module passes live attributes.
    let Some(attributes) = (unsafe { security.as_ref() }) else {
        return;
    };
    assert_eq!(
        usize::try_from(attributes.length),
        Ok(std::mem::size_of::<SecurityAttributes>()),
        "nLength is the size of the struct"
    );
    // SAFETY: the module passes a live, aligned descriptor buffer.
    let Some(told) = (unsafe { descriptor_at(attributes.descriptor) }) else {
        return;
    };
    KERNEL.with_borrow_mut(|kernel| {
        kernel.asked = Some(Asked {
            name: read,
            file,
            inherit: attributes.inherit,
        });
        if !kernel.ignores_protection {
            kernel.descriptor = told;
        }
    });
}

unsafe extern "system" fn stand_create_file(
    name: *const u16,
    access: u32,
    share: u32,
    security: *const SecurityAttributes,
    disposition: u32,
    flags: u32,
    template: Handle,
) -> Handle {
    assert!(template.is_null(), "no template");
    if failing(Call::CreateFile) {
        return std::ptr::without_provenance_mut(usize::MAX);
    }
    record(name, security, Some([access, share, disposition, flags]));
    KERNEL.with_borrow_mut(|kernel| {
        kernel.opened = kernel.opened.saturating_add(1);
        kernel.handle
    })
}

unsafe extern "system" fn stand_create_directory(
    name: *const u16,
    security: *const SecurityAttributes,
) -> Bool {
    if failing(Call::CreateDirectory) {
        return 0;
    }
    record(name, security, None);
    1
}

unsafe extern "system" fn stand_close(_handle: Handle) -> Bool {
    KERNEL.with_borrow_mut(|kernel| {
        kernel.closed = kernel.closed.saturating_add(1);
        // A close leaves its own error, which no caller may read as another's.
        kernel.error = 6;
    });
    1
}

unsafe extern "system" fn stand_volume(
    _handle: Handle,
    name: *mut u16,
    name_len: u32,
    serial: *mut u32,
    component_len: *mut u32,
    flags: *mut u32,
    system: *mut u16,
    system_len: u32,
) -> Bool {
    assert!(
        name.is_null() && serial.is_null() && component_len.is_null() && system.is_null(),
        "only the flags are asked for"
    );
    assert_eq!((name_len, system_len), (0, 0));
    if failing(Call::Volume) {
        return 0;
    }
    // SAFETY: the module passes a live `u32`.
    if let Some(slot) = unsafe { flags.as_mut() } {
        *slot = KERNEL.with_borrow(|kernel| kernel.volume_flags);
    }
    1
}

/// Write `value` into `buffer` when `size` is its size.
fn answer<T>(buffer: *mut c_void, size: u32, value: T) -> Bool {
    if usize::try_from(size) != Ok(std::mem::size_of::<T>()) {
        return fail(24);
    }
    // SAFETY: the module passes a live, aligned buffer of the size it names,
    // which is the size of `T`.
    unsafe { buffer.cast::<T>().write(value) };
    1
}

unsafe extern "system" fn stand_information(
    _handle: Handle,
    class: i32,
    buffer: *mut c_void,
    size: u32,
) -> Bool {
    if failing(Call::Information) {
        return 0;
    }
    let (attributes, id) = KERNEL.with_borrow(|kernel| (kernel.attributes, kernel.id));
    match class {
        1 => answer(
            buffer,
            size,
            StandardInformation {
                links: 3,
                ..StandardInformation::EMPTY
            },
        ),
        9 => answer(
            buffer,
            size,
            AttributeInformation {
                attributes,
                _tag: 0,
            },
        ),
        18 => answer(
            buffer,
            size,
            IdInformation {
                volume: 0xfeed_0000_0001,
                file: id,
            },
        ),
        _ => fail(87),
    }
}

/// Fill all `size` bytes of `buffer` with ones and `data` at the front, or
/// fail as the kernel does when it does not fit.
fn fill(buffer: *mut c_void, size: u32, needed: *mut u32, data: &[u8]) -> Bool {
    let (Ok(len), Ok(size)) = (u32::try_from(data.len()), usize::try_from(size)) else {
        return fail(87);
    };
    // SAFETY: the module passes a live `u32`.
    if let Some(slot) = unsafe { needed.as_mut() } {
        *slot = len;
    }
    if data.len() > size {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    assert_eq!(buffer.addr() % 4, 0, "aligned for a descriptor");
    // SAFETY: the module passes a live, initialised buffer, `size` bytes long.
    let bytes = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
    let (front, rest) = bytes.split_at_mut(data.len());
    front.copy_from_slice(data);
    rest.fill(u8::MAX);
    1
}

unsafe extern "system" fn stand_token(
    token: Handle,
    class: i32,
    buffer: *mut c_void,
    size: u32,
    needed: *mut u32,
) -> Bool {
    assert_eq!(token.addr(), usize::MAX - 5, "the effective token, -6");
    assert_eq!(
        buffer.addr() % 8,
        0,
        "aligned for the pointer it starts with"
    );
    let (call, behind) = if class == TOKEN_USER {
        (Call::User, 16_usize)
    } else {
        (Call::MadeAs, 8)
    };
    if failing(call) {
        return 0;
    }
    let (sid, stray) = KERNEL.with_borrow(|kernel| {
        let sid = if class == TOKEN_USER {
            kernel.user.clone()
        } else {
            kernel.made_as.clone()
        };
        (sid, kernel.stray)
    });
    let pointer = buffer.addr().wrapping_add(behind).wrapping_add(stray);
    let mut data = pointer.to_le_bytes().to_vec();
    data.resize(behind, 0);
    data.extend(sid);
    fill(buffer, size, needed, &data)
}

unsafe extern "system" fn stand_security(
    _handle: Handle,
    parts: u32,
    buffer: *mut c_void,
    size: u32,
    needed: *mut u32,
) -> Bool {
    assert!(parts == OWNER_AND_LIST || parts == LIST, "{parts}");
    if failing(Call::Security) {
        return 0;
    }
    let descriptor = KERNEL.with_borrow_mut(|kernel| {
        kernel.rooms.push(size);
        if kernel.grows {
            vec![0; usize::try_from(size.saturating_add(4)).unwrap_or_default()]
        } else {
            kernel.descriptor.clone()
        }
    });
    fill(buffer, size, needed, &descriptor)
}

/// The last error the stand-in left.
fn stand_last_error() -> io::Error {
    io::Error::from_raw_os_error(KERNEL.with_borrow(|kernel| kernel.error))
}

/// The stand-in table of pointers.
const STAND_IN: Api = Api {
    create_file: stand_create_file,
    create_directory: stand_create_directory,
    close_handle: stand_close,
    volume_information: stand_volume,
    file_information: stand_information,
    token_information: stand_token,
    object_security: stand_security,
    last_error: stand_last_error,
};

/// Handles opened and closed since the test began.
fn handles() -> (usize, usize) {
    KERNEL.with_borrow(|kernel| (kernel.opened, kernel.closed))
}

/// `C:\k` as the module takes it.
fn name() -> WidePath {
    WidePath::closed(r"C:\k".encode_utf16().collect())
}

/// An object that is already there, borrowed for a question.
fn there() -> Open<'static> {
    Open {
        api: &STAND_IN,
        handle: plain_handle(),
    }
}

/// The error code a refusal carries, when the system gave one.
fn code(refusal: &PrivateError) -> Option<i32> {
    if let PrivateError::Io { ref source, .. } = *refusal {
        source.raw_os_error()
    } else {
        None
    }
}

/// The whole of a create: the name, `CREATE_NEW`, no link followed, no handle
/// inherited, the protection in the call, and one close.
#[test]
fn a_create_carries_its_protection_and_closes_once() -> Outcome {
    serve(|_kernel| {});
    let made = make_file(&STAND_IN, &name())?;
    assert_eq!(handles(), (1, 0), "open while held");
    drop(made);
    assert_eq!(handles(), (1, 1), "closed once");
    let user = Sid::read(&user_sid()).ok_or("a whole SID")?;
    let (asked, sent) =
        KERNEL.with_borrow(|kernel| (kernel.asked.clone(), kernel.descriptor.clone()));
    let mut expected = Asked {
        name: r"C:\k".encode_utf16().collect(),
        file: Some([0xC000_0000, 7, 1, 0x0220_0000]),
        inherit: 0,
    };
    assert_eq!(asked.as_ref(), Some(&expected));
    assert!(
        sent.starts_with(&acl::owner_only(&user, false).ok_or("it fits")?),
        "the file is made with the owner-only descriptor"
    );

    serve(|_kernel| {});
    make_directory(&STAND_IN, &name())?;
    let (asked, sent) =
        KERNEL.with_borrow(|kernel| (kernel.asked.clone(), kernel.descriptor.clone()));
    expected.file = None;
    assert_eq!(asked, Some(expected));
    assert!(
        sent.starts_with(&acl::owner_only(&user, true).ok_or("it fits")?),
        "the directory is made with the inheritable one"
    );
    assert_eq!(handles(), (0, 0), "a directory create opens nothing");
    Ok(())
}

/// Each call that fails is that call's own error, and the handle a create
/// opened is closed once whatever failed after it.
#[test]
fn a_failure_of_any_call_is_its_own_error_and_leaks_nothing() -> Outcome {
    for (call, opened) in [
        (Call::User, 0),
        (Call::CreateFile, 0),
        (Call::Information, 1),
        (Call::Volume, 1),
        (Call::MadeAs, 1),
        (Call::Security, 1),
    ] {
        serve(|kernel| kernel.fails = Some((call, 5)));
        let refused = make_file(&STAND_IN, &name()).err();
        let refused = refused.ok_or("a failed call is a refusal")?;
        assert_eq!(code(&refused), Some(5), "{call:?}: {refused:?}");
        assert_eq!(handles(), (opened, opened), "{call:?}");
    }
    for call in [Call::User, Call::CreateDirectory] {
        serve(|kernel| kernel.fails = Some((call, 5)));
        let refused = make_directory(&STAND_IN, &name()).err();
        assert_eq!(refused.as_ref().and_then(code), Some(5), "{call:?}");
    }
    serve(|kernel| kernel.fails = Some((Call::Information, 5)));
    assert_eq!(
        identity(&there()).map_err(|error| error.raw_os_error()),
        Err(Some(5))
    );
    assert_eq!(
        links(&there()).map_err(|error| error.raw_os_error()),
        Err(Some(5))
    );
    Ok(())
}

/// Both codes Windows gives a taken name are `Exists`.
#[test]
fn a_taken_name_is_exists() {
    for taken in [80, 183] {
        serve(|kernel| kernel.fails = Some((Call::CreateFile, taken)));
        assert!(
            matches!(make_file(&STAND_IN, &name()), Err(PrivateError::Exists)),
            "{taken}"
        );
        serve(|kernel| kernel.fails = Some((Call::CreateDirectory, taken)));
        assert!(
            matches!(
                make_directory(&STAND_IN, &name()),
                Err(PrivateError::Exists)
            ),
            "{taken}"
        );
    }
}

/// A null handle is a failure too, and is never closed.
#[test]
fn a_null_handle_is_no_handle() {
    serve(|kernel| {
        kernel.handle = std::ptr::null_mut();
        kernel.error = 8;
    });
    let refused = make_file(&STAND_IN, &name()).err();
    assert_eq!(refused.as_ref().and_then(code), Some(8));
    assert_eq!(handles().1, 0, "nothing to close");
}

/// The volume drops the protection without an error, as FAT does: refused.
/// Such a volume may refuse the attribute query too, which hides no reason.
#[test]
fn a_volume_without_access_lists_is_refused() {
    serve(|kernel| kernel.volume_flags = !PERSISTENT_ACLS);
    assert!(matches!(
        make_file(&STAND_IN, &name()),
        Err(PrivateError::NoAccessControl)
    ));
    assert_eq!(handles(), (1, 1));
    assert!(matches!(
        keeps_lists(&there()),
        Err(PrivateError::NoAccessControl)
    ));
    // Go's `os` package records that FAT answers the attribute class with 87.
    serve(|kernel| {
        kernel.volume_flags = !PERSISTENT_ACLS;
        kernel.fails = Some((Call::Information, 87));
    });
    for want in [None, Some(Want::File), Some(Want::Directory)] {
        let refused = inspect(&there(), want).err();
        assert!(
            matches!(refused, Some(PrivateError::NoAccessControl)),
            "{want:?}: {refused:?}"
        );
    }
}

/// A volume that claims lists and answers another one than was asked for is
/// caught by the read back.
#[test]
fn a_create_whose_protection_was_ignored_is_refused() -> Outcome {
    let user = Sid::read(&user_sid()).ok_or("a whole SID")?;
    let mut open = acl::owner_only(&user, false).ok_or("it fits")?;
    // The second entry's SID, S-1-5-18, becomes S-1-5-11: any signed-in user.
    let last = open.len().checked_sub(4).ok_or("longer than a word")?;
    *open.get_mut(last).ok_or("in bounds")? = 11;
    serve(|kernel| {
        kernel.ignores_protection = true;
        kernel.descriptor = open;
    });
    let refused = make_file(&STAND_IN, &name()).err();
    assert!(
        matches!(refused, Some(PrivateError::OtherAccess { ref who, .. }) if who == "S-1-5-11"),
        "{refused:?}"
    );
    assert_eq!(handles(), (1, 1));
    Ok(())
}

/// Reparse points and kinds, before anything is asked of the access list.
#[test]
fn a_reparse_point_or_another_kind_is_refused_by_name() {
    for attributes in [0x400, 0x410, 0x420] {
        serve(|kernel| kernel.attributes = attributes);
        for want in [None, Some(Want::File), Some(Want::Directory)] {
            assert!(
                matches!(inspect(&there(), want), Err(PrivateError::Link)),
                "{attributes:#x} {want:?}"
            );
        }
    }
    serve(|kernel| kernel.attributes = 0x10);
    assert!(matches!(
        inspect(&there(), Some(Want::File)),
        Err(PrivateError::WrongKind)
    ));
    serve(|kernel| kernel.attributes = 0x80);
    assert!(matches!(
        inspect(&there(), Some(Want::Directory)),
        Err(PrivateError::WrongKind)
    ));
}

/// An elevated process: what it creates here is the user's, and what a library
/// made there without a descriptor is the group's, told apart.
#[test]
fn an_elevated_process_reads_its_own_owner_and_the_groups() -> Outcome {
    let group = Sid::administrators().bytes().to_vec();
    serve(|kernel| kernel.made_as.clone_from(&group));
    drop(make_file(&STAND_IN, &name())?);
    assert_eq!(inspect(&there(), None)?, Owner::User);

    // The descriptor's owner is the group; the list still names only the user.
    let mut theirs = vec![
        1, 0, 4, 0x80, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 36, 0, 0, 0,
    ];
    theirs.extend(&group);
    theirs.extend([2, 0, 32, 0, 1, 0, 0, 0, 0, 0, 24, 0, 0xff, 1, 0x1f, 0]);
    theirs.extend(user_sid());
    KERNEL.with_borrow_mut(|kernel| kernel.descriptor.clone_from(&theirs));
    assert_eq!(inspect(&there(), None)?, Owner::Administrators);
    KERNEL.with_borrow_mut(|kernel| kernel.made_as = user_sid());
    assert!(
        matches!(
            inspect(&there(), None),
            Err(PrivateError::OtherOwner { .. })
        ),
        "the same file, asked by a process that is not elevated"
    );
    Ok(())
}

/// The longest SID fits; an answer that points outside its buffer, and a
/// descriptor cut short or too long, are refusals and never reads.
#[test]
fn an_answer_that_does_not_read_is_a_refusal() -> Outcome {
    let mut longest = vec![1, 15, 0, 0, 0, 0, 0, 5];
    longest.extend([3; 60]);
    serve(|kernel| kernel.user = longest);
    let user = token_account(&STAND_IN, TOKEN_USER)?;
    assert_eq!(user.bytes().len(), 68);

    for stray in [60, 96, 4096, usize::MAX - 200] {
        serve(|kernel| kernel.stray = stray);
        assert!(
            matches!(
                make_file(&STAND_IN, &name()),
                Err(PrivateError::Unreadable { .. })
            ),
            "{stray}"
        );
        assert_eq!(handles(), (0, 0), "refused before anything was made");
    }
    let whole = acl::owner_only(&user, false).ok_or("it fits")?;
    let cut = whole.get(..24).ok_or("longer than its header")?.to_vec();
    for descriptor in [Vec::new(), cut, vec![0; 5000]] {
        serve(|kernel| kernel.descriptor = descriptor);
        assert!(matches!(
            inspect(&there(), None),
            Err(PrivateError::Unreadable { .. })
        ));
    }
    Ok(())
}

/// Enough entries to pass the first room; as Miri is slow, fewer there.
const MANY: usize = if cfg!(miri) { 175 } else { 2000 };

/// The rooms that were offered since the test began.
fn rooms() -> Vec<u32> {
    KERNEL.with_borrow(|kernel| kernel.rooms.clone())
}

/// A long list is read whole, in the room the kernel says it needs, and the
/// decision goes over its last entry too. One that never fits, or that no list can
/// be as long as, ends in a refusal.
#[test]
fn a_long_list_is_read_whole_or_refused() -> Outcome {
    let user = Sid::read(&user_sid()).ok_or("a whole SID")?;
    let entry = |kind: u8, who: &[u8]| [&[kind, 0, 24, 0, 1, 0, 0, 0], who].concat();
    let mut long = AccessList {
        protected: true,
        auto_inherited: false,
        revision: 2,
        entries: Some(vec![entry(1, &user_sid()); MANY]),
    };
    for (last, private) in [
        (user_sid(), true),
        (vec![1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 8, 0, 0, 0], false),
    ] {
        long.entries.get_or_insert_default().push(entry(0, &last));
        let mut whole = long.descriptor().ok_or("it fits")?;
        serve(|kernel| kernel.descriptor.clone_from(&whole));
        assert_eq!(list(&there())?, long, "every entry");
        let needed = u32::try_from(whole.len())?;
        assert_eq!(rooms(), [4096, needed], "asked again for what it needs");

        // The same with an owner behind it, for the decision.
        let owner = u32::try_from(whole.len())?;
        whole.extend(user.bytes());
        drop(whole.splice(4..8, owner.to_le_bytes()));
        serve(|kernel| kernel.descriptor = whole);
        assert_eq!(inspect(&there(), None).is_ok(), private);
    }
    serve(|kernel| kernel.grows = true);
    let refused = list(&there());
    assert!(
        matches!(refused, Err(PrivateError::Unreadable { .. })),
        "{refused:?}"
    );
    assert_eq!(rooms(), [4096, 4100, 4104, 4108], "and not for ever");
    serve(|kernel| kernel.descriptor = vec![0; 0x2_0000]);
    let refused = list(&there());
    assert!(
        matches!(refused, Err(PrivateError::Unreadable { .. })),
        "{refused:?}"
    );
    assert_eq!(rooms(), [4096], "no list is as long as that");
    serve(|kernel| kernel.fails = Some((Call::Security, 5)));
    assert_eq!(list(&there()).err().as_ref().and_then(code), Some(5));
    Ok(())
}

/// The id is the volume and all 128 bits; the two values that mean "none", and
/// the codes of a file system that has no such query, are `Unsupported`.
#[test]
fn an_identity_is_whole_or_refused() -> Outcome {
    serve(|kernel| {
        kernel.id = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80];
    });
    assert_eq!(
        identity(&there())?,
        (0xfeed_0000_0001, 0x8000_0000_0000_0000_0000_0000_0000_0001)
    );
    assert_eq!(links(&there())?, 3);
    for none in [[0; 16], [0xff; 16]] {
        serve(|kernel| kernel.id = none);
        assert_eq!(
            identity(&there()).map_err(|error| error.kind()),
            Err(io::ErrorKind::Unsupported)
        );
    }
    for code in [1, 50, 87] {
        serve(|kernel| kernel.fails = Some((Call::Information, code)));
        let refused = identity(&there()).err().ok_or("no identity is a refusal")?;
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported, "{code}");
        assert!(
            refused.to_string().contains(&format!("os error {code}")),
            "the system's own answer is kept: {refused}"
        );
    }
    Ok(())
}

/// A handle that becomes a `File` is closed by the file and not here. The
/// handle is a real one, a finished thread's, so a second close would be an
/// error Miri stops at.
#[test]
fn a_handle_given_to_a_file_is_closed_by_the_file_alone() -> Outcome {
    use std::os::windows::io::IntoRawHandle as _;
    let real = std::thread::Builder::new().spawn(|| {})?.into_raw_handle();
    serve(|kernel| kernel.handle = real);
    let file = make_file(&STAND_IN, &name())?.into_file();
    assert_eq!(file.as_raw_handle(), real);
    assert_eq!(Open::of(&STAND_IN, &file).handle, real);
    drop(file);
    assert_eq!(handles(), (1, 0), "the table closed nothing");
    Ok(())
}

/// Long paths take the verbatim form, and forms that already bypass parsing do
/// not take it twice.
#[test]
fn a_long_path_is_made_verbatim_once() -> Outcome {
    let long = "x".repeat(LONG_PATH);
    for (given, expected) in [
        (r"C:\short".to_owned(), r"C:\short".to_owned()),
        (format!(r"C:\{long}"), format!(r"\\?\C:\{long}")),
        (format!(r"\\srv\s\{long}"), format!(r"\\?\UNC\srv\s\{long}")),
        (format!(r"\\?\C:\{long}"), format!(r"\\?\C:\{long}")),
        (format!(r"\\.\C:\{long}"), format!(r"\\.\C:\{long}")),
    ] {
        let made = verbatim(given.encode_utf16().collect());
        assert_eq!(String::from_utf16(&made)?, expected);
    }
    Ok(())
}

/// What only the Windows kernel can answer.
#[cfg(not(miri))]
mod live {
    use std::process::{Command, Stdio};

    use super::*;
    use crate::fs::private::{create_dir, create_file, open_dir, open_file};

    /// Run a system tool, its failure an error.
    fn run(program: &str, arguments: &[&std::ffi::OsStr]) -> Outcome {
        let status = Command::new(program)
            .args(arguments)
            .stdout(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program}: {status}").into())
        }
    }

    /// A file made beside this module's own, with the parent's entries: the
    /// group or the machine's users may open it, so it is refused.
    #[test]
    fn a_file_made_the_ordinary_way_is_refused_when_its_parent_is_open() -> Outcome {
        let root = tempfile::tempdir()?;
        run(
            "icacls",
            &[
                root.path().as_os_str(),
                "/grant".as_ref(),
                "*S-1-5-11:(OI)(CI)R".as_ref(),
            ],
        )?;
        let plain = root.path().join("plain");
        std::fs::write(&plain, b"")?;
        assert!(open_file(&plain).is_err(), "it took the parent's grant");
        assert!(open_dir(root.path()).is_err(), "and so did the parent");
        let key = root.path().join("key");
        assert_eq!(
            check(&create_file(&key)?)?,
            Owner::User,
            "a protected list takes nothing from the same parent"
        );
        Ok(())
    }

    /// A grant added later is found, by name.
    #[test]
    fn a_grant_added_later_is_refused_by_name() -> Outcome {
        let root = tempfile::tempdir()?;
        let key = root.path().join("key");
        let made = create_file(&key)?;
        run(
            "icacls",
            &[key.as_os_str(), "/grant".as_ref(), "*S-1-1-0:R".as_ref()],
        )?;
        let refused = check(&made).err();
        assert!(
            matches!(refused, Some(PrivateError::OtherAccess { ref who, .. }) if who == "S-1-1-0"),
            "{refused:?}"
        );
        Ok(())
    }

    /// What a library makes inside a private directory with no descriptor of
    /// its own, as SQLite makes its log, is private too. An elevated process
    /// reads it as the group's.
    #[test]
    fn a_file_made_the_ordinary_way_inside_a_private_directory_is_private() -> Outcome {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        create_dir(&state)?;
        let log = state.join("executor.db-wal");
        std::fs::write(&log, b"log")?;
        std::fs::create_dir(state.join("below"))?;
        let made_as = token_account(&NATIVE, TOKEN_OWNER)?;
        let expected = if made_as == Sid::administrators() {
            Owner::Administrators
        } else {
            Owner::User
        };
        assert_eq!(check(&open_file(&log)?)?, expected);
        assert_eq!(check(&open_dir(state.join("below"))?)?, expected);
        Ok(())
    }

    /// A junction to a private directory is a link, and is a taken name.
    #[test]
    fn a_junction_is_refused() -> Outcome {
        let root = tempfile::tempdir()?;
        let (state, junction) = (root.path().join("state"), root.path().join("junction"));
        create_dir(&state)?;
        run(
            "cmd",
            &[
                "/C".as_ref(),
                "mklink".as_ref(),
                "/J".as_ref(),
                junction.as_os_str(),
                state.as_os_str(),
            ],
        )?;
        assert!(matches!(open_dir(&junction), Err(PrivateError::Link)));
        assert!(matches!(create_dir(&junction), Err(PrivateError::Exists)));
        assert!(matches!(create_file(&junction), Err(PrivateError::Exists)));
        Ok(())
    }

    /// Names past `MAX_PATH` are made and checked.
    #[test]
    fn a_long_path_is_made() -> Outcome {
        let root = tempfile::tempdir()?;
        let mut path = root.path().to_path_buf();
        for _ in 0..4 {
            path.push("d".repeat(100));
            create_dir(&path)?;
        }
        path.push("key");
        assert_eq!(check(&create_file(&path)?)?, Owner::User);
        Ok(())
    }

    /// The names a path cannot hold are refused before anything is made.
    #[test]
    fn a_zero_in_a_path_is_refused() {
        for path in ["", "a\0b"] {
            assert!(
                matches!(create_file(Path::new(path)), Err(PrivateError::Io { .. })),
                "{path:?}"
            );
        }
    }
}
