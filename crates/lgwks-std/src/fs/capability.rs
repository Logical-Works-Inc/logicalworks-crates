//! Handle-relative filesystem access: the answer to a hostile tree.
//!
//! [`crate::fs::walk_dir`] identifies files by *path*, and INV-FS-2 says
//! plainly that its identity rechecks are best-effort. That is the right
//! tradeoff for a trusted tree and the wrong one for a directory another
//! process can rewrite while you walk it: between the `stat` that says "this is
//! a directory" and the `open` that reads it, the name can be repointed at
//! something else, and every path-based check you did becomes a check on a
//! name that no longer refers to the object you checked.
//!
//! This module closes that gap by never resolving a name after the first one.
//! [`Dir`] opens a directory once and holds the resulting handle, and every
//! operation on it names one entry relative to that handle: the `*at` calls on
//! Unix, and `NtCreateFile` with a root directory on Windows (ADR 0132). The
//! kernel resolves each component from that handle at the instant of the call,
//! so a name swapped underneath the walk cannot redirect it. The worst outcome
//! becomes `NotFound` on the entry that changed, and the caller reports an
//! omission rather than silently reading someone else's file.
//!
//! What this does *not* claim: holding a [`Dir`] does not freeze the tree. A
//! file's *contents* can still change while you read them, and a subdirectory
//! opened relative to `Dir` can be renamed elsewhere while you descend into it.
//! What it does claim is that the directory you admitted is the directory the
//! OS resolved your name against, so re-checking identity is not needed to know
//! it.
//!
//! Symlinks are not followed implicitly. [`Dir::open_entry`] takes
//! [`OpenFlags`] where the caller states [`SymlinkPolicy`], because "follow" is
//! a policy decision with a security consequence and the default must be the one
//! that cannot escape. A Windows junction or volume mount point is a symlink
//! here: [`Dir::kind`] calls it [`FileKind::Symlink`] and nothing goes through
//! it.
//!
//! # Windows
//!
//! The same calls, with these differences:
//!
//! | | Unix | Windows |
//! |---|---|---|
//! | names refused before any call | empty, `.`, `..`, a `/`, a zero | those, and what Windows reads specially: `\ : < > " \| ? *`, a control character, a trailing dot or space, a device name such as `NUL` or `com1.txt`; and a name over 255 UTF-16 units |
//! | a listing | counts names that are not UTF-8 as unaddressable | counts names that are not Unicode, and those refused above |
//! | upper and lower case | as the file system has it | every name is asked for without regard to case |
//! | a link to a directory | removed by [`Dir::remove_file`] | the same, for a junction too |
//! | a short name such as `PROGRA~1` | no such thing | taken as it is given, and denotes the long name it stands for, where the volume makes them; a listing gives the long one |
//! | created names | mode `0600` or `0700` | the owner-only access list of [`crate::fs::private`]; a volume without access lists (FAT) drops it without an error, as it drops a mode |
//! | [`Dir::create_new_inherited`] | mode `0666` less the umask, or what the directory's default access list says | the access list a file made in the directory inherits, or the process's default list where there is nothing to inherit |
//! | [`Dir::create_dir_inherited`] | mode `0777` less the umask, or what the directory's default access list says | the same as for a file |
//! | [`Dir::create_new_like`] | the old file's mode, its group where that matters or less for the group, and on Linux its POSIX access list | the old file's access list, or an error where the new file got another one |
//! | a name another program holds open | no matter | refused with the system's sharing error, if that program does not share it |
//! | [`Dir::replace`] over a link | the link is replaced | the same on NTFS, a junction too; a volume with the older rename alone (FAT) may refuse |
//! | [`Dir::replace`] over a directory | only by a directory, and only when it is empty | only by a directory; only when it is empty (measured on NTFS) |
//! | [`Dir::replace`] between two names of one file | does nothing, and both names stay | not documented; do not rely on either |
//! | what [`Dir::replace`] loses of the old file | its owner, mode, access list and attributes, and its tie to its other hard links | the same, and its named streams |
//! | [`Dir::sync`] | needs no write access | needs the right to add files to the directory |
//! | [`Dir::read_link`] | the text as stored | the target as stored, but `\??\` at its front reads `\\?\` |
//!
//! A reparse point that is no link (a cloud file, a deduplicated or compressed
//! one) is an ordinary file or directory here, opened through the driver that
//! owns it. A volume without the newer delete and rename (FAT) gets the older
//! ones; there a removed name can stay until the last handle to it closes.
//!
//! Another program that may write the held directory can turn it into a junction
//! while it is empty. Every call then answers `NotADirectory`: Windows stops each
//! open itself, and a rename and a link are refused if the directory was a link
//! just before; between that look and the change stays a window, in
//! which that program would have to move the source out first, since a directory
//! that is not empty cannot be made a junction.
//!
//! [`Dir`]: struct.Dir
//! [`Dir::create_dir_inherited`]: struct.Dir.html#method.create_dir_inherited
//! [`Dir::create_new_inherited`]: struct.Dir.html#method.create_new_inherited
//! [`Dir::create_new_like`]: struct.Dir.html#method.create_new_like
//! [`Dir::kind`]: struct.Dir.html#method.kind
//! [`Dir::open_entry`]: struct.Dir.html#method.open_entry
//! [`Dir::read_link`]: struct.Dir.html#method.read_link
//! [`Dir::remove_file`]: struct.Dir.html#method.remove_file
//! [`Dir::replace`]: struct.Dir.html#method.replace
//! [`Dir::sync`]: struct.Dir.html#method.sync
//! [`FileKind::Symlink`]: enum.FileKind.html#variant.Symlink
//! [`OpenFlags`]: struct.OpenFlags.html
//! [`SymlinkPolicy`]: enum.SymlinkPolicy.html

use std::io;
use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

#[cfg(not(any(unix, windows)))]
mod unsupported;
#[cfg(not(any(unix, windows)))]
use unsupported as platform;

// The bounded listing, one collector over every system's reader.
mod list;
// The no-replace publish of a finished part file (#1171).
mod publish;
// The private syscall helpers every Unix `*at` call shares.
#[cfg(unix)]
mod raw;
// What Windows takes and answers as UTF-16, judged in safe code.
#[cfg(any(windows, test))]
mod wide;

#[cfg(all(test, any(unix, windows)))]
mod sim_publish;
#[cfg(all(test, any(unix, windows)))]
mod sim_swap;
#[cfg(all(test, any(unix, windows)))]
mod tests;

/// A directory held open, for handle-relative access to what it contains.
///
/// Usable as a walk cursor: [`self::Dir::try_clone`] gives another reference to the
/// *same* directory, and dropping every one closes its own handle. It is
/// deliberately not `Clone` — see that method for why duplicating the
/// handle can fail and is not allowed to be silently swallowed.
///
/// On a target that is neither Unix nor Windows every call reports
/// [`io::ErrorKind::Unsupported`]: a shim built on paths would bring back the
/// name-reuse race this type exists to remove.
#[derive(Debug)]
pub struct Dir {
    /// The open handle. Every name below is resolved from this, never from
    /// a stored path.
    held: platform::Held,
}

/// How an entry's own name is interpreted when it is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SymlinkPolicy {
    /// Open the object the name itself denotes; a symlink is reported as
    /// [`FileKind::Symlink`] and not opened. The default, because a name that
    /// points elsewhere must be a decision, not a side effect.
    #[default]
    NoFollow,
    /// Follow a final symlink, exactly as the kernel would.
    ///
    /// This is **containment of no kind**. The kernel resolves a relative
    /// target against the link's own directory and then walks `..` freely, so
    /// `../outside` and `../../elsewhere/outside` both leave the directory this
    /// `Dir` was opened on; an absolute target leaves it trivially. An earlier
    /// version of this doc claimed relative targets "stay within this
    /// directory's resolution path", which is false and was the stated reason a
    /// reader might choose this variant.
    ///
    /// The admitted directory constrains how a *name* is resolved, not where a
    /// *link* may point. To keep a walk inside its tree, call
    /// [`self::Dir::read_link`] first, reject targets that are absolute or
    /// contain `..`, and open the result relative to a separately admitted
    /// [`self::Dir`] — a capability you chose to grant, not one this
    /// descriptor confers.
    FollowFinal,
}

/// Ceilings on one directory listing: how many names it keeps and how many
/// name bytes, so a directory an attacker can fill cannot make a listing
/// allocate without bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListLimits {
    /// Maximum entries counted, addressable or not.
    pub max_entries: usize,
    /// Maximum cumulative bytes of the names kept.
    pub max_name_bytes: usize,
}

impl ListLimits {
    /// Explicit ceilings for one listing.
    #[must_use]
    pub const fn new(max_entries: usize, max_name_bytes: usize) -> Self {
        Self {
            max_entries,
            max_name_bytes,
        }
    }
}

impl Default for ListLimits {
    /// 65,536 entries and 16 MiB of names: wider than any directory a person
    /// makes, far below what a hostile one can hold.
    fn default() -> Self {
        Self::new(65_536, 16 << 20)
    }
}

/// One bounded directory listing.
///
/// Names are `String`s because that is the only name type the rest of
/// [`Dir`] accepts: every method takes one `&str` component. A name that is
/// not UTF-8 cannot be passed back to any of them, so it is counted as
/// unaddressable rather than returned as a name nothing here can open.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Listing {
    /// Addressable names, sorted, without `.` and `..`.
    names: Vec<String>,
    /// Entries whose names no call takes.
    unaddressable: usize,
    /// Whether a ceiling stopped the listing before the directory ended.
    truncated: bool,
}

impl Listing {
    /// Addressable names, sorted bytewise. When the listing is truncated these
    /// are the names the directory yielded first, which is filesystem order:
    /// a truncated listing is not reproducible across filesystems, a complete
    /// one is.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Entries seen whose names are not UTF-8, or that Windows reads specially, and
    /// so cannot be opened here.
    #[must_use]
    pub fn unaddressable(&self) -> usize {
        self.unaddressable
    }

    /// Whether a ceiling stopped the listing early.
    #[must_use]
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Whether every entry was listed and every one is addressable.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.truncated && self.unaddressable == 0
    }
}

/// What an entry's name denotes, stated without following it. The same type
/// the path walk's predicate receives, so a kind read through a [`Dir`] and one
/// read by `walk_dir_entries` compare directly. A [`FileKind::Directory`] is
/// safe to descend into with [`self::Dir::open_subdir`].
pub use super::FileKind;

/// The access an open asks for.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::capability::{Access, OpenFlags};
/// let flags = OpenFlags::read().with_access(Access::ReadWrite);
/// assert!(flags.validate().is_ok());
/// assert!(OpenFlags::read().with_access(Access::Neither).validate().is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Access {
    /// Neither read nor write: a descriptor that can do nothing, which
    /// [`OpenFlags::validate`] refuses. The default, so an access is a choice.
    #[default]
    Neither,
    /// Read access.
    Read,
    /// Write access.
    Write,
    /// Read and write access.
    ReadWrite,
}

/// Flags for [`Dir::open_entry`], mirroring the subset of `openat(2)` this
/// crate exposes.
///
/// The fields are private, as `std::fs::OpenOptions`' are: a value is built
/// from [`OpenFlags::read`], [`OpenFlags::create_truncate`] or the default and
/// the `with_*` setters. A combination that the kernel would answer
/// inconsistently is refused before the syscall rather than passed through: see
/// [`OpenFlags::validate`], which the open path calls itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct OpenFlags {
    /// Read, write or both.
    access: Access,
    /// Create the file if absent.
    create: bool,
    /// Truncate an existing regular file to zero length.
    truncate: bool,
    /// How a final symlink is treated. See [`SymlinkPolicy`].
    symlinks: SymlinkPolicy,
}

impl OpenFlags {
    /// Read-only access, refusing to follow a final symlink.
    #[must_use]
    pub fn read() -> Self {
        Self {
            access: Access::Read,
            ..Self::default()
        }
    }

    /// Create-or-truncate for writing, refusing to follow a final symlink.
    #[must_use]
    pub fn create_truncate() -> Self {
        Self {
            access: Access::Write,
            create: true,
            truncate: true,
            ..Self::default()
        }
    }

    /// These flags with `access` instead.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::fs::capability::{Access, OpenFlags};
    /// let flags = OpenFlags::create_truncate().with_access(Access::ReadWrite);
    /// assert!(flags.validate().is_ok());
    /// ```
    #[must_use]
    pub const fn with_access(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// These flags with truncation of an existing regular file on or off.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::fs::capability::OpenFlags;
    /// // Truncation needs write access: a read-only open that truncates is refused.
    /// assert!(OpenFlags::read().with_truncate(true).validate().is_err());
    /// assert!(OpenFlags::create_truncate().with_truncate(false).validate().is_ok());
    /// ```
    #[must_use]
    pub const fn with_truncate(mut self, truncate: bool) -> Self {
        self.truncate = truncate;
        self
    }

    /// These flags with `symlinks` as the policy for a final symlink.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::fs::capability::{OpenFlags, SymlinkPolicy};
    /// let flags = OpenFlags::read().with_symlinks(SymlinkPolicy::FollowFinal);
    /// assert!(flags.validate().is_ok());
    /// ```
    #[must_use]
    pub const fn with_symlinks(mut self, symlinks: SymlinkPolicy) -> Self {
        self.symlinks = symlinks;
        self
    }

    /// Check these flags, refusing combinations the kernel answers inconsistently.
    ///
    /// `O_RDONLY | O_TRUNC` is the one that matters. POSIX leaves the
    /// interaction unspecified for a file opened without write access, and the
    /// platforms disagree: Linux refuses it with `EACCES`, while macOS and the
    /// BSDs honour the truncate and empty the file. A caller that got this
    /// wrong on Linux would ship believing the file is intact, and it would not
    /// be. The same applies to `truncate` without `write` in any form, and to a
    /// request for neither read nor write, which asks for a descriptor that can
    /// do nothing.
    ///
    /// This is the one call that must precede the syscall, which is why
    /// [`Dir::open_entry`] makes it itself rather than trusting a caller to
    /// have remembered.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] when the combination cannot be honoured
    /// on every supported platform.
    pub fn validate(&self) -> io::Result<()> {
        if self.truncate && !matches!(self.access, Access::Write | Access::ReadWrite) {
            let refusal = Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "truncate requires write access: a read-only O_TRUNC empties the \
             file on macOS and the BSDs, and Linux merely refuses it",
            ));
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "validate: returning an error to the caller");
            return refusal;
        }
        if self.access == Access::Neither {
            let refusal = Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "open needs read, write, or both; neither asks for a descriptor \
             that can do nothing",
            ));
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "validate: returning an error to the caller");
            return refusal;
        }
        if self.create && self.symlinks == SymlinkPolicy::FollowFinal {
            // `create` is `O_CREAT` without `O_EXCL`, and `FollowFinal` is
            // `O_NOFOLLOW` absent. Together they mean: follow the name, and if
            // it does not exist, make it. On a symlink that means opening the
            // link's target for writing — and on a *dangling* one, creating
            // whatever the link points at, wherever that is. `create_new` is
            // the safe spelling: it always pairs `O_CREAT` with `O_EXCL` and
            // `O_NOFOLLOW`, so an existing or linked name is an error.
            let refusal = Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "create cannot follow a final symlink: O_CREAT without O_EXCL \
             writes through the link, and creates a dangling link's target. \
             Use Dir::create_new, which pairs O_EXCL with O_NOFOLLOW",
            ));
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = ?refusal.as_ref().err(), "validate: returning an error to the caller");
            return refusal;
        }
        Ok(())
    }
}

impl Dir {
    /// Open the directory at `path`.
    ///
    /// This is the only path-based call in the module, and it happens once per
    /// tree rather than once per entry. It follows links, as any open of a path
    /// does. Everything after it is relative to the handle.
    ///
    /// # Errors
    ///
    /// The OS error when `path` is not a directory or cannot be opened for
    /// reading.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        platform::open(path.as_ref()).map(|held| Self { held })
    }

    /// The directory `name` denotes within `self`, opened for reading.
    ///
    /// `name` is resolved by the kernel from this handle. A `name` that is
    /// `.`, `..`, empty, or contains `/` is refused here rather than handed to
    /// the kernel, because those are the spellings that move out of the
    /// directory this call was made on. A link is refused, whatever it leads to.
    ///
    /// # Errors
    ///
    /// The OS error, or [`io::ErrorKind::InvalidInput`] when `name` is not a
    /// single component.
    pub fn open_subdir(&self, name: &str) -> io::Result<Self> {
        platform::open_subdir(&self.held, name).map(|held| Self { held })
    }

    /// Open the regular file `name` within `self` under `flags`.
    ///
    /// The open itself cannot block on a peer: another process can swap `name`
    /// for a FIFO or a device between a listing and this call, and a blocking
    /// `openat` on a FIFO waits forever (#913 item 5). So on Unix the name is
    /// opened `O_NONBLOCK | O_NOCTTY` and checked with `fstat`, and anything but
    /// a regular file is refused before blocking I/O is restored for the caller.
    /// Windows is asked what the opened handle holds, and a truncation happens
    /// only after that answer.
    ///
    /// # Errors
    ///
    /// The OS error; [`io::ErrorKind::InvalidInput`] when `name` is not a
    /// single component; [`io::ErrorKind::Unsupported`] when `name` is not a
    /// regular file.
    pub fn open_entry(&self, name: &str, flags: OpenFlags) -> io::Result<std::fs::File> {
        platform::open_entry(&self.held, name, flags)
    }

    /// What `name` denotes in `self`, without following it.
    ///
    /// # Errors
    ///
    /// The OS error, including `NotFound` when the name was removed between the
    /// listing and this call — which on a concurrently-rewritten tree is the
    /// expected outcome, not a bug.
    pub fn kind(&self, name: &str) -> io::Result<FileKind> {
        platform::kind(&self.held, name)
    }

    /// The target of the link `name` in `self`, unresolved.
    ///
    /// The target is returned as stored: it may be relative, may contain `..`,
    /// and may be empty. Deciding what to do with it is the caller's — this
    /// exists so "follow this link" is a decision made with the target in hand,
    /// not a side effect of opening.
    ///
    /// On Windows a symlink and a junction answer. An absolute target is stored
    /// there in the kernel's own form, `\??\C:\dir`, and is returned as the
    /// `\\?\C:\dir` that `std` opens.
    ///
    /// # Errors
    ///
    /// The OS error, or [`io::ErrorKind::InvalidInput`] when `name` is not a
    /// single component or not a link.
    pub fn read_link(&self, name: &str) -> io::Result<std::ffi::OsString> {
        platform::read_link(&self.held, name)
    }

    /// Create `name` in `self` as an empty file, or refuse if it exists.
    ///
    /// There is no "overwrite" variant because overwrite must not be a default:
    /// a name another process created between the check and the create is an
    /// error, not a truncated file. The file is its owner's alone;
    /// [`Dir::create_new_inherited`] makes one with the directory's access.
    ///
    /// # Errors
    ///
    /// The OS error, including `AlreadyExists` when the name is taken.
    pub fn create_new(&self, name: &str) -> io::Result<std::fs::File> {
        platform::create_new(&self.held, name)
    }

    /// Create `name` in `self` as an empty file with the access any program's new
    /// file has here, or refuse if it exists.
    ///
    /// **Unix.** Mode `0666` less the process's umask, whatever the directory's
    /// own mode; a default access list on the directory decides in its place.
    ///
    /// **Windows.** The access list a file inherits from the directory. Where the
    /// directory has nothing to inherit, the default list of the process.
    ///
    /// To rewrite a file by [`Dir::replace`], use [`Dir::create_new_like`], which
    /// takes the old file's own access. **Do not use this call to rewrite a file
    /// more private than its directory**: others can read the new content from the
    /// moment the file is made, and still can after the replace.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// use lgwks_std::fs::capability::Dir;
    ///
    /// let tmp = tempfile::tempdir()?;
    /// std::fs::write(tmp.path().join("shared.txt"), "old")?;
    /// let dir = Dir::open(tmp.path())?;
    /// let mut next = dir.create_new_inherited("shared.txt.tmp")?;
    /// next.write_all(b"new")?;
    /// next.sync_all()?;
    /// dir.replace("shared.txt.tmp", "shared.txt")?;
    /// assert_eq!(std::fs::read_to_string(tmp.path().join("shared.txt"))?, "new");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The OS error, including `AlreadyExists` when the name is taken.
    pub fn create_new_inherited(&self, name: &str) -> io::Result<std::fs::File> {
        platform::create_new_inherited(&self.held, name)
    }

    /// Create `name` in `self` as an empty file that is as open as `old` is, or
    /// refuse if it exists: the first step of rewriting `old` by [`Dir::replace`].
    ///
    /// `old` is asked through its handle. It may be open for reading only, come
    /// from another directory, and have been renamed since. Its owner is not
    /// copied: the new file is this process's.
    ///
    /// **Windows.** The new file has the old one's access list, entry by entry, with
    /// which of them are inherited and whether the directory adds to it. The list is
    /// told in the creating call and read back from the new file. Windows kept each
    /// list it was told when this was measured, on builds 26100 and 26200, but
    /// Microsoft documents that it may merge in what this directory hands down. Where
    /// the new file has another list, it is removed, still empty, and the call answers
    /// `Unsupported`. So a file with another list is never returned, and never written
    /// to. The integrity label is neither copied nor compared. Do not use this call
    /// for the files of [`crate::fs::private`]: in an elevated process the new file
    /// would belong to the Administrators group.
    ///
    /// **Unix.** The file starts with mode `0600`. Then it gets the old one's group,
    /// where the mode or a list tells the group from everyone else; on Linux its
    /// POSIX access list; and last its mode, without the set-id and sticky bits.
    /// Where this process may not give the file the old group, and there is no list,
    /// the file keeps this process's group with only the rights that everyone has:
    /// `0664` becomes `0644`, and `0640` becomes `0600`. That lets nobody new in, and
    /// the old group loses what it had beyond that. Where the old group has less than
    /// everyone, as in `0604`, that would let it in, so the call fails, as it does
    /// where any other step is refused. The access lists of macOS and the BSDs are not
    /// read.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// use lgwks_std::fs::capability::{Dir, OpenFlags};
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// dir.create_new("notes")?.write_all(b"old")?;
    /// let old = dir.open_entry("notes", OpenFlags::read())?;
    /// let mut next = dir.create_new_like("notes.tmp", &old)?;
    /// next.write_all(b"new")?;
    /// next.sync_all()?;
    /// dir.replace("notes.tmp", "notes")?;
    /// assert_eq!(std::fs::read_to_string(tmp.path().join("notes"))?, "new");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The OS error, including `AlreadyExists` when the name is taken,
    /// `IsADirectory` when `old` is a directory, and the error of reading the
    /// access of `old`; [`io::ErrorKind::Unsupported`] when `old` is no regular file
    /// or its access cannot be given to a file here. After an error there is no new
    /// file, unless the error says that it could not be removed.
    pub fn create_new_like(&self, name: &str, old: &std::fs::File) -> io::Result<std::fs::File> {
        platform::create_new_like(&self.held, name, old)
    }

    /// Create a directory `name` within `self`, its owner's alone.
    ///
    /// # Errors
    ///
    /// The OS error, including `AlreadyExists` when the name is taken.
    pub fn create_dir(&self, name: &str) -> io::Result<()> {
        platform::create_dir(&self.held, name)
    }

    /// Create a directory `name` within `self` with the access any program's new
    /// directory has here, or refuse if the name is taken.
    ///
    /// **Unix.** Mode `0777` less the process's umask; a default access list on this
    /// directory decides in its place.
    ///
    /// **Windows.** The access list a directory inherits from this one. Where there
    /// is nothing to inherit, the default list of the process.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use lgwks_std::fs::capability::Dir;
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// dir.create_dir_inherited("src")?;
    /// dir.open_subdir("src")?.create_new_inherited("main.rs")?;
    /// assert!(tmp.path().join("src/main.rs").is_file());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The OS error, including `AlreadyExists` when the name is taken.
    pub fn create_dir_inherited(&self, name: &str) -> io::Result<()> {
        platform::create_dir_inherited(&self.held, name)
    }

    /// Remove the directory `name` within `self`.
    ///
    /// This is `rmdir(2)`, not a recursive delete: a non-empty directory
    /// refuses with `DirectoryNotEmpty`, so a caller cannot lose a subtree by
    /// asking to remove one name. A link to a directory is not one.
    ///
    /// # Errors
    ///
    /// The OS error, including `DirectoryNotEmpty` when the directory still has
    /// entries and `NotADirectory` when `name` is something else.
    pub fn remove_dir(&self, name: &str) -> io::Result<()> {
        platform::remove_dir(&self.held, name)
    }

    /// Unlink the file or link `name` within `self`.
    ///
    /// Never removes a directory. A link is removed, not its target — which
    /// is the behaviour that makes this safe to call on a tree you did not
    /// write. A Windows junction is a link.
    ///
    /// # Errors
    ///
    /// The OS error when `name` is a directory (`IsADirectory` on Linux and
    /// Windows), is absent, or cannot be removed.
    pub fn remove_file(&self, name: &str) -> io::Result<()> {
        platform::remove_file(&self.held, name)
    }

    /// Rename `from` to `to` within this directory, over whatever file or link
    /// `to` names.
    ///
    /// One system call swaps the name. On Unix, and on a Windows volume with the
    /// newer rename (NTFS), another process sees the old file or the new one
    /// under `to`, never neither. For the older rename (FAT) Microsoft documents
    /// no such thing, and this promises none. Both names are entries of the
    /// directory this handle holds: neither is followed, and a rename of the
    /// directory itself does not redirect them. Write and sync `from` first, and
    /// call [`Dir::sync`] afterwards where the new name must last.
    /// [`Dir::publish_new`] is the call that never replaces.
    ///
    /// **What becomes of the old file.** `to` is then the file `from` was, with
    /// who may open it. So make `from` by [`Dir::create_new_like`] from the old
    /// file. [`Dir::create_new`] locks everyone else out of a shared file, and
    /// [`Dir::create_new_inherited`] must not be used for a file more private than
    /// its directory: others can then read the new content from the moment `from`
    /// is made, and still can under `to`.
    ///
    /// Whatever belonged to the old file is gone from `to`: its owner, its mode
    /// or access list, its read-only and other attributes, and its named streams
    /// on Windows. Its other hard links keep the old bytes.
    ///
    /// Windows also replaces a file another program holds open, where that
    /// program shares it for deletion, and a read-only file, where the system
    /// knows the flag for that. On a volume that knows only the older rename
    /// (FAT), either is refused and `to` keeps its bytes.
    ///
    /// A link under `to`, a junction too, is replaced and never gone through. A
    /// directory is replaced by a directory alone, on both systems. NTFS keeps to
    /// that by itself; for other volumes this call looks at `to` just before the
    /// rename. If another program puts a directory there in between, or this
    /// process may not look at `to`, the volume decides, with its own error.
    ///
    /// This is for files. A directory can be renamed to an absent name on both
    /// systems, and over an empty directory on Unix and on NTFS; a directory that
    /// holds something is never replaced. When `from` and `to` are two hard links
    /// to one file Unix does nothing and keeps both, and Windows documents no answer.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// use lgwks_std::fs::capability::{Dir, OpenFlags};
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// dir.create_new("settings.json")?.write_all(b"old")?;
    /// let mut next = dir.create_new("settings.json.tmp")?;
    /// next.write_all(b"new")?;
    /// next.sync_all()?;
    /// dir.replace("settings.json.tmp", "settings.json")?;
    /// dir.sync()?;
    ///
    /// let body = std::io::read_to_string(dir.open_entry("settings.json", OpenFlags::read())?)?;
    /// assert_eq!(body, "new");
    /// assert!(dir.kind("settings.json.tmp").is_err());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] when either name is not a single
    /// component; the OS error otherwise, including `NotFound` when `from` is
    /// absent, `IsADirectory` when anything else would replace a directory, and
    /// `NotADirectory` when a directory would replace anything else. After an
    /// error both names are what they were.
    pub fn replace(&self, from: &str, to: &str) -> io::Result<()> {
        platform::replace(&self.held, from, to)
    }

    /// Ask the system to write this directory's names to the device.
    ///
    /// **Unix.** `fsync(2)`, or `F_FULLFSYNC` on Apple: a name made, replaced or
    /// removed here before the call survives a power loss, as far as the file
    /// system and the drive keep their word.
    ///
    /// **Windows.** `FlushFileBuffers` on a handle to this directory. Microsoft
    /// documents no promise that a name survives a power loss after it, so this
    /// makes none. Its published FAT driver answers success for any directory
    /// but the volume's root and writes nothing. The call needs the right to add
    /// files here, which reading the directory does not.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use lgwks_std::fs::capability::Dir;
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// dir.create_new("done")?.sync_all()?;
    /// dir.sync()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The OS error, `PermissionDenied` on Windows when this process may not add
    /// files to the directory included.
    pub fn sync(&self) -> io::Result<()> {
        platform::Flusher::try_from(&self.held)?.flush()
    }

    /// The descriptor backing this directory.
    ///
    /// Exposed for callers that must hand the same capability to a syscall this
    /// crate does not wrap. The descriptor stays owned by this `Dir`.
    #[cfg(unix)]
    #[must_use]
    pub fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        std::os::fd::AsFd::as_fd(&self.held)
    }

    /// Another owned reference to the same directory.
    ///
    /// # Errors
    ///
    /// The OS error when the handle cannot be duplicated. The fallible form
    /// is the point: a `Clone` that could not report failure would have to
    /// either panic or hand back a shared handle, and the second closes the
    /// directory out from under the first holder.
    pub fn try_clone(&self) -> io::Result<Self> {
        platform::duplicate(&self.held).map(|held| Self { held })
    }
}

/// `error` as a refusal, traced where it was decided.
fn refused<T>(error: io::Error) -> io::Result<T> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(%error, "capability: returning a refusal to the caller");
    Err(error)
}
