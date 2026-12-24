//! Owner-only files on Unix: the mode in the creating call, and the owner and
//! mode of an open descriptor.

use std::fs::{DirBuilder, File, Metadata};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use super::{Owner, PrivateError, Want, refused};

/// The mode bits of everyone but the owner.
const OTHERS: u32 = 0o077;

/// `source` as the refusal of a create.
fn not_made(action: &'static str, source: io::Error) -> PrivateError {
    if source.kind() == io::ErrorKind::AlreadyExists {
        PrivateError::Exists
    } else {
        PrivateError::Io { action, source }
    }
}

/// Make the directory `path` with mode 0700.
pub(super) fn create_dir(path: &Path) -> Result<(), PrivateError> {
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|source| not_made("making the directory", source))
}

/// Make the file `path` with mode 0600; `O_EXCL` refuses a link.
pub(super) fn create_file(path: &Path) -> Result<File, PrivateError> {
    let made = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|source| not_made("making the file", source))?;
    check(&made)?;
    Ok(made)
}

/// Open `path`, never through a link and never waiting on a FIFO, and check it.
pub(super) fn open(path: &Path, want: Want) -> Result<File, PrivateError> {
    let mut flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    if want == Want::Directory {
        flags |= OFlags::DIRECTORY;
    }
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(descriptor) => File::from(descriptor),
        Err(errno) => return refused(not_opened(path, want, errno.into())),
    };
    let found = metadata(&file)?;
    if want == Want::File && !found.is_file() {
        return refused(PrivateError::WrongKind);
    }
    judge(&found)?;
    Ok(file)
}

/// The refusal of an open that failed: systems answer a link and a file where a
/// directory was asked for with different errors, so the name is looked at.
/// The open has already refused, so a name swapped here changes only the words.
fn not_opened(path: &Path, want: Want, source: io::Error) -> PrivateError {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.is_symlink() => PrivateError::Link,
        Ok(found) if want == Want::Directory && !found.is_dir() => PrivateError::WrongKind,
        _ => PrivateError::Io {
            action: "opening it",
            source,
        },
    }
}

/// What the system says of the object `file` holds.
fn metadata(file: &File) -> Result<Metadata, PrivateError> {
    file.metadata().map_err(|source| PrivateError::Io {
        action: "reading its owner and mode",
        source,
    })
}

/// Whose the object `file` holds is, once it is shown to be theirs alone.
pub(super) fn check(file: &File) -> Result<Owner, PrivateError> {
    judge(&metadata(file)?)
}

/// The decision over an object's kind, owner and mode.
fn judge(found: &Metadata) -> Result<Owner, PrivateError> {
    if !found.is_dir() && !found.is_file() {
        return refused(PrivateError::WrongKind);
    }
    decide(
        found.uid(),
        found.mode(),
        rustix::process::geteuid().as_raw(),
    )
}

/// Whether an object of `owner` with `mode` is `user`'s alone.
pub(super) fn decide(owner: u32, mode: u32, user: u32) -> Result<Owner, PrivateError> {
    if owner != user {
        return refused(PrivateError::OtherOwner {
            owner: format!("uid {owner}"),
        });
    }
    let rights = mode & OTHERS;
    if rights != 0 {
        return refused(PrivateError::OtherAccess {
            who: "group or others".to_owned(),
            rights,
        });
    }
    Ok(Owner::User)
}
