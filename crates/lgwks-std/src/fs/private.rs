//! Files and directories that only their owner can open, on Unix and Windows
//! (INV-FS-PRIVATE-1).
//!
//! State that holds a person's keys and transcripts must never be readable by
//! another account, not for the instant between a create and a restrict. So
//! [`create_dir`] and [`create_file`] make the name with its protection in the
//! creating call and refuse a name that exists, and [`open_dir`], [`open_file`]
//! and [`check`] ask the object an open handle holds, never a path that can be
//! swapped after the question.
//!
//! | | Unix | Windows |
//! |---|---|---|
//! | made with | mode `0700` or `0600` | a protected access list: the user and the system |
//! | owner | the effective user | the token's user |
//! | refused | any group or other bit | any grant to another account |
//! | what is made below | its own mode | inherits the directory's list |
//!
//! **Windows.** The list names the user and `S-1-5-18`, the system account. No
//! list keeps the system or an administrator out: both may take any file. The
//! system is named because services that open files as it (scanners, backup)
//! would fail and protect nothing. Administrators are not named, and a list
//! that names them is refused. A file made by an elevated process with no
//! descriptor of its own belongs to the Administrators group, not to the user:
//! [`check`] answers [`Owner::Administrators`] to a process that makes such
//! files itself, and refuses the file to any other. A volume that keeps no
//! access lists (FAT, exFAT) is refused before anything is made on it.
//!
//! **Unix.** The mode is what is read. On Linux a POSIX access list shows in the
//! group bits; a macOS extended access list does not show and is not read.
//!
//! Every other target answers [`PrivateError::Unsupported`].

use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;

#[cfg(any(windows, test))]
pub(crate) mod acl;
#[cfg(test)]
mod tests;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;

#[cfg(windows)]
use super::windows as platform;

#[cfg(not(any(unix, windows)))]
mod unsupported;
#[cfg(not(any(unix, windows)))]
use unsupported as platform;

/// Whose an object that passed [`check`] is.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private::{Owner, check, create_file};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let key = create_file(root.path().join("key"))?;
/// assert_eq!(check(&key)?, Owner::User);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Owner {
    /// The user this process runs as.
    User,
    /// The Windows Administrators group, which owns what an elevated process
    /// makes without naming an owner. Any administrator may change its list.
    Administrators,
}

/// Why a file or directory was not made, or is not its owner's alone.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private::{PrivateError, create_dir};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let state = root.path().join("state");
/// create_dir(&state)?;
/// assert!(matches!(create_dir(&state), Err(PrivateError::Exists)));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum PrivateError {
    /// The name to create is taken; nothing was changed.
    Exists,
    /// The name is a link: a Unix symlink or a Windows reparse point (symlink,
    /// junction, mount point). It was not followed.
    Link,
    /// A directory where a file was asked for, the reverse, or neither.
    WrongKind,
    /// Another account owns it.
    OtherOwner {
        /// The owner: `uid 0`, or a Windows SID.
        owner: String,
    },
    /// Another account may open it, or what is made below it.
    OtherAccess {
        /// Who may: `group or others`, or a Windows SID.
        who: String,
        /// The mode bits, or the Windows access mask.
        rights: u32,
    },
    /// Windows: there is no access list, which lets everyone do everything.
    NoAccessList,
    /// Windows: the volume keeps no access lists (FAT, exFAT), so nothing on it
    /// can be private.
    NoAccessControl,
    /// The protection could not be read whole, so it proves nothing.
    Unreadable {
        /// What did not read.
        what: &'static str,
    },
    /// This target has no owner-only files.
    Unsupported,
    /// The operating system refused a step.
    Io {
        /// The step.
        action: &'static str,
        /// Its error.
        source: io::Error,
    },
}

impl fmt::Display for PrivateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Exists => formatter.write_str("the name is already taken"),
            Self::Link => formatter.write_str("the name is a link, which is not followed"),
            Self::WrongKind => formatter.write_str("the name is not the kind of object asked for"),
            Self::OtherOwner { ref owner } => write!(formatter, "it belongs to {owner}"),
            Self::OtherAccess { ref who, rights } => {
                write!(
                    formatter,
                    "it is open to {who} (rights {rights:#o}, {rights:#x})"
                )
            }
            Self::NoAccessList => {
                formatter.write_str("it has no access list, so everyone may open it")
            }
            Self::NoAccessControl => {
                formatter.write_str("its volume keeps no access lists, so nothing on it is private")
            }
            Self::Unreadable { what } => write!(formatter, "its protection did not read: {what}"),
            Self::Unsupported => formatter.write_str("this system has no owner-only files"),
            Self::Io { action, .. } => write!(formatter, "{action} failed"),
        }
    }
}

impl std::error::Error for PrivateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io { ref source, .. } = *self {
            Some(source)
        } else {
            None
        }
    }
}

impl From<PrivateError> for io::Error {
    /// The nearest kind, with the whole [`PrivateError`] as the payload.
    fn from(error: PrivateError) -> Self {
        let kind = match error {
            PrivateError::Exists => io::ErrorKind::AlreadyExists,
            PrivateError::Link
            | PrivateError::OtherOwner { .. }
            | PrivateError::OtherAccess { .. }
            | PrivateError::NoAccessList => io::ErrorKind::PermissionDenied,
            PrivateError::WrongKind => io::ErrorKind::InvalidInput,
            PrivateError::Unreadable { .. } => io::ErrorKind::InvalidData,
            PrivateError::NoAccessControl | PrivateError::Unsupported => io::ErrorKind::Unsupported,
            PrivateError::Io { ref source, .. } => source.kind(),
        };
        Self::new(kind, error)
    }
}

/// The kind of object a call asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Want {
    /// A regular file.
    File,
    /// A directory.
    Directory,
}

/// `error`, traced where it was decided. The public call traces it once more
/// with its own name, since a reader of the trace needs both.
#[cfg(any(unix, windows, test))]
pub(super) fn refused<T, E: fmt::Display>(error: E) -> Result<T, E> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(%error, "private file: refusing");
    Err(error)
}

/// `result`, its refusal traced on the way out.
fn traced<T>(result: Result<T, PrivateError>, call: &'static str) -> Result<T, PrivateError> {
    #[cfg(feature = "trace")]
    if let Err(ref error) = result {
        crate::trace::debug!(error = %error, call, "private file: returning a refusal to the caller");
    }
    #[cfg(not(feature = "trace"))]
    let _unreported = call;
    result
}

/// Make the directory `path`, open to its owner alone from its first instant.
///
/// The parent must exist: a caller that makes a tree makes each level. What the
/// new directory holds is read back through a handle before this returns, so a
/// volume that ignored the protection is a refusal, with the empty directory
/// left behind.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let state = root.path().join("state");
/// private::create_dir(&state)?;
/// private::open_dir(&state)?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// [`PrivateError::Exists`] when the name is taken, whatever holds it, and
/// otherwise what kept the directory from being its owner's alone.
pub fn create_dir(path: impl AsRef<Path>) -> Result<(), PrivateError> {
    let path = path.as_ref();
    let made = platform::create_dir(path).and_then(|()| platform::open(path, Want::Directory));
    traced(made.map(drop), "create_dir")
}

/// Make the file `path`, open to its owner alone from its first instant, and
/// return it open for reading and writing.
///
/// A link at the name is a taken name: it is never written through.
///
/// # Examples
///
/// ```
/// use std::io::Write as _;
/// use lgwks_std::fs::private;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let mut key = private::create_file(root.path().join("key"))?;
/// key.write_all(b"secret")?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// As [`create_dir`].
pub fn create_file(path: impl AsRef<Path>) -> Result<File, PrivateError> {
    traced(platform::create_file(path.as_ref()), "create_file")
}

/// Open the existing directory `path` once it is shown to be its owner's alone.
///
/// The name's last part is not followed when it is a link; the parts before it
/// are. The answer is about the directory the returned handle holds.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private::{create_file, open_dir, PrivateError};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let file = root.path().join("file");
/// create_file(&file)?;
/// assert!(matches!(open_dir(&file), Err(PrivateError::WrongKind)));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// The [`PrivateError`] naming what failed. Nothing is changed or narrowed.
pub fn open_dir(path: impl AsRef<Path>) -> Result<File, PrivateError> {
    traced(platform::open(path.as_ref(), Want::Directory), "open_dir")
}

/// Open the existing file `path` for reading once it is shown to be its owner's
/// alone.
///
/// On Unix, closing any descriptor of a file drops this process's `fcntl` locks
/// on it, so a live SQLite database is not opened here.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let key = root.path().join("key");
/// private::create_file(&key)?;
/// assert_eq!(private::open_file(&key)?.metadata()?.len(), 0);
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// As [`open_dir`].
pub fn open_file(path: impl AsRef<Path>) -> Result<File, PrivateError> {
    traced(platform::open(path.as_ref(), Want::File), "open_file")
}

/// Whose the file or directory held open by `file` is, once it is shown to be
/// that owner's alone.
///
/// The answer is about the object, not a name: a caller that opened a path
/// through a link asks about what the link led to.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::private::{Owner, check, create_file};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let made = create_file(root.path().join("key"))?;
/// assert_eq!(check(&made)?, Owner::User);
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// The [`PrivateError`] naming what failed.
pub fn check(file: &File) -> Result<Owner, PrivateError> {
    traced(platform::check(file), "check")
}
