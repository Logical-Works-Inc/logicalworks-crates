//! Which file a handle or a path names, and how many names it has.
//!
//! The pair (volume, file) is Unix's `(st_dev, st_ino)` and Windows' volume
//! serial number with the 128-bit file id, which ReFS needs whole.

use std::fs::File;
use std::io;
use std::path::Path;

/// The identity of one file or directory on this machine.
///
/// Two equal ids name the same object as long as it exists: after a delete a
/// file system may give the number to a new file, so a caller that must tell
/// those apart keeps a handle open or compares the creation time too.
///
/// # Examples
///
/// ```
/// use lgwks_std::fs::FileId;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let path = root.path().join("lock");
/// let held = std::fs::File::create(&path)?;
/// assert_eq!(FileId::of(&held)?, FileId::at(&path)?);
///
/// // Another file renamed over the name is another file.
/// let next = root.path().join("next");
/// std::fs::write(&next, b"")?;
/// assert_ne!(FileId::of(&held)?, FileId::at(&next)?);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub struct FileId {
    /// The device or the volume serial number.
    volume: u64,
    /// The inode or the 128-bit file id.
    file: u128,
}

impl FileId {
    /// The identity of what `file` holds open.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let file = tempfile::tempfile()?;
    /// let id = lgwks_std::fs::FileId::of(&file)?;
    /// assert_eq!(id, lgwks_std::fs::FileId::of(&file.try_clone()?)?);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error, and [`io::ErrorKind::Unsupported`] on a
    /// file system or target that gives its files no identity.
    pub fn of(file: &File) -> io::Result<Self> {
        let (volume, file) = identity_of(file)?;
        Ok(Self { volume, file })
    }

    /// The identity of what `path` leads to, links followed.
    ///
    /// On Unix no descriptor is opened, so no `fcntl` lock this process holds
    /// on the file is dropped by the question.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_std::fs::FileId;
    /// assert!(FileId::at(".").is_ok());
    /// let missing = FileId::at("no-such-name-here").map_err(|error| error.kind());
    /// assert_eq!(missing, Err(std::io::ErrorKind::NotFound));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`FileId::of`], and [`io::ErrorKind::NotFound`] when nothing is there.
    pub fn at(path: impl AsRef<Path>) -> io::Result<Self> {
        let (volume, file) = identity_at(path.as_ref())?;
        Ok(Self { volume, file })
    }

    /// The device, or the Windows volume serial number.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use lgwks_std::fs::FileId;
    /// assert_eq!(FileId::at(".")?.volume(), FileId::at(".")?.volume());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn volume(self) -> u64 {
        self.volume
    }

    /// The inode, or the Windows 128-bit file id.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use lgwks_std::fs::FileId;
    /// assert_eq!(FileId::at(".")?.file(), FileId::at(".")?.file());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn file(self) -> u128 {
        self.file
    }
}

/// How many names (hard links) the file `file` holds open has now.
///
/// Zero is a file whose last name is gone and which this handle keeps.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let root = tempfile::tempdir()?;
/// let path = root.path().join("one");
/// let held = std::fs::File::create(&path)?;
/// assert_eq!(lgwks_std::fs::link_count(&held)?, 1);
/// std::fs::hard_link(&path, root.path().join("two"))?;
/// assert_eq!(lgwks_std::fs::link_count(&held)?, 2);
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// As [`FileId::of`].
pub fn link_count(file: &File) -> io::Result<u64> {
    links_of(file)
}

#[cfg(windows)]
use super::windows::{identity_at, identity_of, links_of};

/// The device and inode `file` holds.
#[cfg(unix)]
fn identity_of(file: &File) -> io::Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt as _;
    let found = file.metadata()?;
    Ok((found.dev(), u128::from(found.ino())))
}

/// The device and inode `path` leads to.
#[cfg(unix)]
fn identity_at(path: &Path) -> io::Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt as _;
    let found = std::fs::metadata(path)?;
    Ok((found.dev(), u128::from(found.ino())))
}

/// The link count of `file`.
#[cfg(unix)]
fn links_of(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(file.metadata()?.nlink())
}

/// Refused: this target names no file identity.
#[cfg(not(any(unix, windows)))]
fn identity_of(_file: &File) -> io::Result<(u64, u128)> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Refused: this target names no file identity.
#[cfg(not(any(unix, windows)))]
fn identity_at(_path: &Path) -> io::Result<(u64, u128)> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Refused: this target counts no links.
#[cfg(not(any(unix, windows)))]
fn links_of(_file: &File) -> io::Result<u64> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}
