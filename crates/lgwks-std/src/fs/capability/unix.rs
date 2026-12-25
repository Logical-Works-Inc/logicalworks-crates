//! [`super::Dir`] on Unix: one `*at` call per operation, through `rustix`.

use std::ffi::OsString;
use std::fs::{File, Permissions};
use std::io;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;

use rustix::fs::{AtFlags, Mode, OFlags};

use super::list::Collector;
use super::raw::{
    classify, errno_to_io, ordinary_directory_mode, ordinary_mode, single_component,
    user_directory_mode, user_writable_mode,
};
use super::{Access, FileKind, ListLimits, Listing, OpenFlags, SymlinkPolicy, refused};

/// The descriptor a [`super::Dir`] holds.
pub(super) type Held = OwnedFd;

/// The directory at `path`, by the one path-based open there is.
pub(super) fn open(path: &Path) -> io::Result<Held> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno_to_io)
}

/// Another descriptor of the same directory.
pub(super) fn duplicate(held: &Held) -> io::Result<Held> {
    // `fcntl_dupfd_cloexec`, not `dup(2)`. `dup` explicitly clears
    // FD_CLOEXEC, and every other descriptor this type creates sets it
    // explicitly, so a plain `dup` would make the clone the one leaked into
    // any child spawned during a walk — the exact case a walk cursor is
    // likely to have. `try_clone` is the method a caller uses to hold two
    // cursors over one directory, so it is the one that has to be right.
    rustix::io::fcntl_dupfd_cloexec(held.as_fd(), 0).map_err(errno_to_io)
}

/// The directory `name`, never through a link.
pub(super) fn open_subdir(held: &Held, name: &str) -> io::Result<Held> {
    let component = single_component(name)?;
    rustix::fs::openat(
        held.as_fd(),
        &component,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno_to_io)
}

/// The access word, which `O_RDONLY` is `0` rather than a named flag.
///
/// Exhaustive rather than defaulted, so adding a case is a compile error
/// instead of a silent fallthrough. `Neither` is refused by
/// [`OpenFlags::validate`] and so is unreachable here.
fn access_flags(access: Access) -> OFlags {
    match access {
        Access::ReadWrite => OFlags::RDWR,
        Access::Write => OFlags::WRONLY,
        Access::Read => OFlags::RDONLY,
        // Refused by `validate`; returning RDONLY here would turn a refused
        // request into a read, and with `truncate` set into data loss.
        Access::Neither => OFlags::RDONLY,
    }
}

/// The regular file `name` under `flags`.
pub(super) fn open_entry(held: &Held, name: &str, flags: OpenFlags) -> io::Result<File> {
    let component = single_component(name)?;
    flags.validate()?;
    let mut oflags =
        access_flags(flags.access) | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    if flags.create {
        oflags |= OFlags::CREATE;
    }
    if flags.truncate {
        oflags |= OFlags::TRUNC;
    }
    if flags.symlinks == SymlinkPolicy::NoFollow {
        oflags |= OFlags::NOFOLLOW;
    }
    let fd = rustix::fs::openat(held.as_fd(), component, oflags, user_writable_mode())
        .map_err(errno_to_io)?;
    let kind = classify(rustix::fs::fstat(&fd).map_err(errno_to_io)?.st_mode);
    if kind != FileKind::File {
        return refused(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("open_entry opens regular files only; {name:?} is a {kind:?}"),
        ));
    }
    let status = rustix::fs::fcntl_getfl(&fd).map_err(errno_to_io)?;
    rustix::fs::fcntl_setfl(&fd, status.difference(OFlags::NONBLOCK)).map_err(errno_to_io)?;
    Ok(File::from(fd))
}

/// What `name` denotes, itself.
pub(super) fn kind(held: &Held, name: &str) -> io::Result<FileKind> {
    let component = single_component(name)?;
    let stat = rustix::fs::statat(held.as_fd(), &component, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(errno_to_io)?;
    Ok(classify(stat.st_mode))
}

/// The target of the symlink `name`, exactly as stored.
pub(super) fn read_link(held: &Held, name: &str) -> io::Result<OsString> {
    let component = single_component(name)?;
    let target =
        rustix::fs::readlinkat(held.as_fd(), &component, Vec::new()).map_err(errno_to_io)?;
    Ok(OsString::from_vec(target.into_bytes()))
}

/// A new empty file `name`, its owner's alone.
pub(super) fn create_new(held: &Held, name: &str) -> io::Result<File> {
    create_file(held, name, user_writable_mode())
}

/// A new empty file `name`, as `std` makes one: `0666` less the umask.
pub(super) fn create_new_inherited(held: &Held, name: &str) -> io::Result<File> {
    create_file(held, name, ordinary_mode())
}

/// A new empty file `name`, asked for with `mode`.
fn create_file(held: &Held, name: &str, mode: Mode) -> io::Result<File> {
    let component = single_component(name)?;
    let fd = rustix::fs::openat(
        held.as_fd(),
        &component,
        // `O_EXCL` only ever creates a regular file, so this open cannot
        // reach a FIFO and needs no `O_NONBLOCK`; `O_NOCTTY` keeps it
        // from ever adopting a terminal (#913 item 5).
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::EXCL
            | OFlags::NOFOLLOW
            | OFlags::NOCTTY
            | OFlags::CLOEXEC,
        mode,
    )
    .map_err(errno_to_io)?;
    Ok(File::from(fd))
}

/// A new directory `name`, its owner's alone.
pub(super) fn create_dir(held: &Held, name: &str) -> io::Result<()> {
    let component = single_component(name)?;
    rustix::fs::mkdirat(held.as_fd(), &component, user_directory_mode()).map_err(errno_to_io)
}

/// A new directory `name`, as `std` makes one: `0777` less the umask.
pub(super) fn create_dir_inherited(held: &Held, name: &str) -> io::Result<()> {
    let component = single_component(name)?;
    rustix::fs::mkdirat(held.as_fd(), &component, ordinary_directory_mode()).map_err(errno_to_io)
}

/// A new empty file `name`, its owner's alone until it has the access of `old`.
pub(super) fn create_new_like(held: &Held, name: &str, old: &File) -> io::Result<File> {
    single_component(name)?;
    let found = old.metadata()?;
    if !found.is_file() {
        return refused(if found.is_dir() {
            errno_to_io(rustix::io::Errno::ISDIR)
        } else {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "only a regular file has an access to take",
            )
        });
    }
    #[cfg(target_os = "linux")]
    let list = posix_list(old)?;
    // No access list beside the mode is read elsewhere.
    #[cfg(not(target_os = "linux"))]
    let list: Option<Vec<u8>> = None;
    let made = create_new(held, name)?;
    if let Err(error) = open_like(&made, &found, list.as_deref()) {
        return refused(take_back(held, name, &made, error));
    }
    Ok(made)
}

/// `error`, once the new file `made` is removed; where it stays, `error` with the
/// reason for that beside it.
pub(super) fn take_back(held: &Held, name: &str, made: &File, error: io::Error) -> io::Error {
    match remove_made(held, name, made) {
        Ok(()) => error,
        Err(left) => io::Error::new(
            error.kind(),
            format!("{error}; and the new file, which is empty, is still there: {left}"),
        ),
    }
}

/// Removes `name` while it is still the name of `made`. Where another program has
/// removed `made` meanwhile there is nothing to do; where it has moved it, the file
/// is out of reach.
fn remove_made(held: &Held, name: &str, made: &File) -> io::Result<()> {
    let component = single_component(name)?;
    let ours = rustix::fs::fstat(made).map_err(errno_to_io)?;
    if ours.st_nlink == 0 {
        return Ok(());
    }
    let named = rustix::fs::statat(held.as_fd(), &component, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(errno_to_io)?;
    if (named.st_dev, named.st_ino) != (ours.st_dev, ours.st_ino) {
        return refused(io::Error::other("another file has its name now"));
    }
    remove_file(held, name)
}

/// Gives `made` the access of a file with the facts `old` and the access list
/// `list`, each step no wider than the last one allows.
///
/// The group comes first, since the mode's middle bits would else open the file
/// to another group; it is left where those bits give no more and no less than
/// everyone has. The set-id bits stay behind: they lend an owner that is not
/// copied.
fn open_like(made: &File, old: &std::fs::Metadata, list: Option<&[u8]>) -> io::Result<()> {
    let mut mode = old.mode() & 0o777;
    let says_nothing_of_the_group = list.is_none() && (mode >> 3) & 0o7 == mode & 0o7;
    if made.metadata()?.gid() != old.gid()
        && !says_nothing_of_the_group
        && let Err(error) = give_group(made, old.gid())
    {
        mode = without_the_group(mode, list.is_some(), error)?;
    }
    #[cfg(target_os = "linux")]
    set_posix_list(made, list)?;
    made.set_permissions(Permissions::from_mode(mode))
}

/// Gives `made` the group `group`, or answers why it does not have it. A volume that
/// ignores owners, as a disk image on a Mac does, says yes and keeps the group it had.
/// That is answered as a group that this process may not give.
fn give_group(made: &File, group: u32) -> io::Result<()> {
    std::os::unix::fs::fchown(made, None, Some(group))?;
    if made.metadata()?.gid() == group {
        Ok(())
    } else {
        refused(errno_to_io(rustix::io::Errno::PERM))
    }
}

/// The mode of a new file whose group could not be made the old one's, because of
/// `error`: `mode`, with the group's rights cut to those that everyone has.
///
/// The members of the new file's own group had everyone's rights on the old file,
/// so they gain nothing. The old group's members have everyone's rights on the new
/// one. So `error` stands where the old group had less than that, and where the file
/// `has_list`, since that names what its own group may do. It also stands where it is
/// not that this process may not give the group.
pub(super) fn without_the_group(mode: u32, has_list: bool, error: io::Error) -> io::Result<u32> {
    let (group, everyone) = ((mode >> 3) & 0o7, mode & 0o7);
    let not_permitted = error.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error());
    if has_list || !not_permitted || everyone & !group != 0 {
        return refused(error);
    }
    Ok((mode & 0o707) | ((group & everyone) << 3))
}

/// The extended attribute that holds a file's POSIX access list.
#[cfg(target_os = "linux")]
const POSIX_LIST: &std::ffi::CStr = c"system.posix_acl_access";

/// The POSIX access list of `file`, as the kernel stores it. The group bits of a
/// file that has one are the most that any of its entries grants, so a copy of the
/// mode alone could be wider.
#[cfg(target_os = "linux")]
fn posix_list(file: &File) -> io::Result<Option<Vec<u8>>> {
    use rustix::io::Errno;
    // `XATTR_SIZE_MAX`: no attribute is longer.
    let mut value = vec![0_u8; 0x1_0000];
    match rustix::fs::fgetxattr(file, POSIX_LIST, value.as_mut_slice()) {
        Ok(size) => {
            value.truncate(size);
            Ok(Some(value))
        }
        Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(None),
        Err(errno) => refused(errno_to_io(errno)),
    }
}

/// Gives `file` the POSIX access list `list`, or takes away the one it got from its
/// directory, whose entries the mode would else open.
#[cfg(target_os = "linux")]
fn set_posix_list(file: &File, list: Option<&[u8]>) -> io::Result<()> {
    use rustix::io::Errno;
    let done = match list {
        Some(list) => {
            let flags = rustix::fs::XattrFlags::empty();
            rustix::fs::fsetxattr(file, POSIX_LIST, list, flags)
        }
        None => match rustix::fs::fremovexattr(file, POSIX_LIST) {
            Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(()),
            done => done,
        },
    };
    done.map_err(errno_to_io)
}

/// `rmdir(2)` of `name`.
pub(super) fn remove_dir(held: &Held, name: &str) -> io::Result<()> {
    let component = single_component(name)?;
    rustix::fs::unlinkat(held.as_fd(), &component, AtFlags::REMOVEDIR).map_err(errno_to_io)
}

/// `unlink(2)` of `name`.
pub(super) fn remove_file(held: &Held, name: &str) -> io::Result<()> {
    let component = single_component(name)?;
    rustix::fs::unlinkat(held.as_fd(), &component, AtFlags::empty()).map_err(errno_to_io)
}

/// `rename(2)` of `from` over `to`, both in the held directory.
pub(super) fn replace(held: &Held, from: &str, to: &str) -> io::Result<()> {
    let source = single_component(from)?;
    let target = single_component(to)?;
    rustix::fs::renameat(held.as_fd(), &source, held.as_fd(), &target).map_err(errno_to_io)
}

/// `link(2)` of `part` as `name`, refused when `name` is set.
pub(super) fn link(held: &Held, part: &str, name: &str) -> io::Result<()> {
    let target = single_component(name)?;
    let source = single_component(part)?;
    let fd = held.as_fd();
    rustix::fs::linkat(fd, &source, fd, &target, AtFlags::empty()).map_err(errno_to_io)
}

/// What writes the held directory's names to the device.
pub(super) struct Flusher<'held>(BorrowedFd<'held>);

impl<'held> TryFrom<&'held Held> for Flusher<'held> {
    type Error = io::Error;

    /// The held directory: here the descriptor a [`super::Dir`] holds will do.
    fn try_from(held: &'held Held) -> io::Result<Self> {
        Ok(Self(held.as_fd()))
    }
}

impl Flusher<'_> {
    /// Make the names in the directory durable: `F_FULLFSYNC` on Apple, where
    /// plain `fsync` leaves the drive cache unflushed (the flush `File::sync_all`
    /// makes there), and `fsync(2)` elsewhere.
    pub(super) fn flush(&self) -> io::Result<()> {
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "tvos",
            target_os = "watchos"
        ))]
        let synced = rustix::fs::fcntl_fullfsync(self.0);
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "tvos",
            target_os = "watchos"
        )))]
        let synced = rustix::fs::fsync(self.0);
        synced.map_err(errno_to_io)
    }
}

/// The names of the held directory, read through a fresh open of `.`: a new open
/// file description with a read position of its own.
pub(super) fn list(held: &Held, limits: ListLimits) -> io::Result<Listing> {
    let fresh = rustix::fs::openat(
        held.as_fd(),
        c".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno_to_io)?;
    let mut collector = Collector::new(limits);
    drain(fresh, &mut collector)?;
    Ok(collector.finish())
}

/// Offer one raw name; `false` means a ceiling was reached and the listing ends
/// here.
fn offer(collector: &mut Collector, name: &[u8]) -> bool {
    // The readers report `.` and `..`; `std::fs::read_dir` does not, and no
    // caller can act on either: passing one back to `kind` or `open_subdir`
    // is refused as a non-component.
    if name == b"." || name == b".." {
        return true;
    }
    collector.offer(std::str::from_utf8(name).ok())
}

/// Offer every name of the directory `fresh` holds, by `getdents64` into one
/// stack page.
#[cfg(target_os = "linux")]
fn drain(fresh: OwnedFd, collector: &mut Collector) -> io::Result<()> {
    use std::mem::MaybeUninit;

    /// One page is the kernel's own `getdents64` granularity: a wide directory
    /// costs this much stack, not one `PathBuf` per sibling.
    const DIRENT_BUFFER_BYTES: usize = 4_096;

    let mut buffer = [MaybeUninit::<u8>::uninit(); DIRENT_BUFFER_BYTES];
    // The reader owns the fresh descriptor and closes it when the listing ends.
    let mut directory = rustix::fs::RawDir::new(fresh, &mut buffer);
    while let Some(entry) = directory.next() {
        let entry = entry.map_err(errno_to_io)?;
        if !offer(collector, entry.file_name().to_bytes()) {
            break;
        }
    }
    Ok(())
}

/// Offer every name of the directory `fresh` holds, by `readdir(3)` on a `DIR`
/// that owns `fresh` (macOS and the BSDs have no `getdents64`; rustix wraps the
/// libc stream safely).
#[cfg(not(target_os = "linux"))]
fn drain(fresh: OwnedFd, collector: &mut Collector) -> io::Result<()> {
    let directory = rustix::fs::Dir::new(fresh).map_err(errno_to_io)?;
    for entry in directory {
        let entry = entry.map_err(errno_to_io)?;
        if !offer(collector, entry.file_name().to_bytes()) {
            break;
        }
    }
    Ok(())
}
