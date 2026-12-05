//! The one durable whole-file replace, and the directory sync it ends with
//! (#1141, INV-FS-REPLACE-1).
//!
//! A store that persists a whole document at a time writes it beside the real
//! name and renames it over. That is atomic against a process crash on its own,
//! and it is not durable against a power loss: the rename can reach the disk
//! before the bytes do, and the next open then reads an empty or torn file under
//! the real name. A directory entry is durable only once the directory is
//! synced (POSIX `rename(2)` and `fsync(2)`). So the bytes are synced before the
//! rename, and the directory after it: the order SQLite and PostgreSQL use.

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// The suffix a replace's scratch file carries. Reserved beside a document, so
/// `x.json` and `x.db` never share a scratch, a document named `x.tmp` is not
/// the scratch of `x`, and a scratch a dead replace left is the next one's.
pub(crate) const SCRATCH_SUFFIX: &str = ".lgwks-scratch";

/// Why a [`replace`] did not complete, naming what the directory holds now.
///
/// ```
/// use lgwks_std::fs::{replace, ReplaceError};
/// // `/` names no file: refused before anything touches the device.
/// let refused = replace("/", b"x");
/// assert!(matches!(refused, Err(ReplaceError::Name { .. })));
/// // A caller on `io::Result` keeps the kind and the whole error.
/// let kind = refused.map_err(std::io::Error::from).err().map(|e| e.kind());
/// assert_eq!(kind, Some(std::io::ErrorKind::InvalidInput));
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum ReplaceError {
    /// The path names no file (`/`, `..`, empty); nothing was touched.
    Name {
        /// The path as given.
        path: PathBuf,
    },
    /// A scratch a dead replace left could not be removed; the target is whole.
    Clear {
        /// The scratch name.
        scratch: PathBuf,
        /// The device's error.
        source: io::Error,
    },
    /// The scratch could not be created, written or synced; the target is
    /// whole, and `scratch` may hold a partial body the next replace clears.
    Write {
        /// The scratch name.
        scratch: PathBuf,
        /// The device's error.
        source: io::Error,
    },
    /// The rename failed; the target is whole and `scratch` holds the new body.
    Rename {
        /// The scratch name, holding the new body.
        scratch: PathBuf,
        /// The target, holding the old body.
        target: PathBuf,
        /// The device's error.
        source: io::Error,
    },
    /// The new body is under `target`, and the directory sync failed: a power
    /// loss may still bring the old body back.
    SyncDirectory {
        /// The target, holding the new body.
        target: PathBuf,
        /// The device's error.
        source: io::Error,
    },
}

impl fmt::Display for ReplaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Name { ref path } => {
                write!(formatter, "{} names no file to replace", path.display())
            }
            Self::Clear { ref scratch, .. } => write!(
                formatter,
                "the leftover scratch {} could not be removed; the document is unchanged",
                scratch.display()
            ),
            Self::Write { ref scratch, .. } => write!(
                formatter,
                "writing the scratch {} failed; the document is unchanged",
                scratch.display()
            ),
            Self::Rename {
                ref scratch,
                ref target,
                ..
            } => write!(
                formatter,
                "renaming {} onto {} failed; the document is unchanged and the scratch holds the new body",
                scratch.display(),
                target.display()
            ),
            Self::SyncDirectory { ref target, .. } => write!(
                formatter,
                "{} holds the new body, and its directory sync failed: a power loss may undo it",
                target.display()
            ),
        }
    }
}

impl std::error::Error for ReplaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Name { .. } => None,
            Self::Clear { ref source, .. }
            | Self::Write { ref source, .. }
            | Self::Rename { ref source, .. }
            | Self::SyncDirectory { ref source, .. } => Some(source),
        }
    }
}

impl From<ReplaceError> for io::Error {
    /// The device's error kind, with the whole [`ReplaceError`] as its payload,
    /// so a caller on `io::Result` keeps `?` and loses nothing.
    fn from(error: ReplaceError) -> Self {
        let kind = match error {
            ReplaceError::Name { .. } => io::ErrorKind::InvalidInput,
            ReplaceError::Clear { ref source, .. }
            | ReplaceError::Write { ref source, .. }
            | ReplaceError::Rename { ref source, .. }
            | ReplaceError::SyncDirectory { ref source, .. } => source.kind(),
        };
        Self::new(kind, error)
    }
}

/// The steps of a replace, in order; a simulation injects a fault before one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Remove a scratch a dead replace left.
    Clear,
    /// Create the scratch, refusing one that exists.
    Create,
    /// Write the body into the scratch.
    Write,
    /// Sync the scratch's bytes.
    SyncFile,
    /// Rename the scratch over the target.
    Rename,
    /// Sync the directory that holds both names.
    SyncDirectory,
}

/// Replace the file at `path` with `bytes`, so that a crash or a power loss
/// leaves the old body or the new one, never a prefix and never neither.
///
/// The body goes to `path` plus `.lgwks-scratch`, is synced, is renamed over
/// `path`, and the directory is synced. A scratch a dead replace left behind is
/// removed first, and a link planted at the scratch name is removed, never
/// written through. One writer per path: the caller serialises replaces of
/// one document (the estate's stores do, on their owner thread), because a
/// second replace clearing the first's scratch mid-write can rename a body
/// that is still being written.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let dir = std::env::temp_dir().join("lgwks-replace-doc");
/// std::fs::create_dir_all(&dir)?;
/// let path = dir.join("state.json");
/// lgwks_std::fs::replace(&path, b"{\"v\":1}")?;
/// lgwks_std::fs::replace(&path, b"{\"v\":2}")?;
/// assert_eq!(std::fs::read(&path)?, b"{\"v\":2}");
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// [`ReplaceError`], naming the step that failed and what the directory holds.
pub fn replace(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), ReplaceError> {
    replace_with(path.as_ref(), bytes, |_step| Ok(()))
}

/// [`replace`], asking `before` ahead of each step: the seam a simulation
/// injects a fault through. Production passes a closure that always agrees.
fn replace_with(
    path: &Path,
    bytes: &[u8],
    mut before: impl FnMut(Step) -> io::Result<()>,
) -> Result<(), ReplaceError> {
    let Some(name) = path.file_name() else {
        return refuse(ReplaceError::Name {
            path: path.to_path_buf(),
        });
    };
    let mut scratch_name = name.to_os_string();
    scratch_name.push(SCRATCH_SUFFIX);
    let scratch = path.with_file_name(scratch_name);
    // A leftover scratch, or a link planted at its name, is removed, never
    // opened: `create_new` below then refuses anything that reappears.
    let cleared = before(Step::Clear).and_then(|()| match fs::remove_file(&scratch) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    });
    if let Err(source) = cleared {
        return refuse(ReplaceError::Clear { scratch, source });
    }
    let written = before(Step::Create)
        .and_then(|()| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&scratch)
        })
        .and_then(|mut file| {
            before(Step::Write)?;
            file.write_all(bytes)?;
            before(Step::SyncFile)?;
            file.sync_all()
        });
    if let Err(source) = written {
        return refuse(ReplaceError::Write { scratch, source });
    }
    if let Err(source) = before(Step::Rename).and_then(|()| fs::rename(&scratch, path)) {
        let target = path.to_path_buf();
        return refuse(ReplaceError::Rename {
            scratch,
            target,
            source,
        });
    }
    match before(Step::SyncDirectory).and_then(|()| sync_parent(path)) {
        Ok(()) => Ok(()),
        Err(source) => refuse(ReplaceError::SyncDirectory {
            target: path.to_path_buf(),
            source,
        }),
    }
}

/// Reports `error` where the replace failed, then hands it back as the `Err`:
/// the step and what the directory holds reach the trace, not only the caller.
fn refuse(error: ReplaceError) -> Result<(), ReplaceError> {
    #[cfg(feature = "trace")]
    crate::trace::debug!(%error, "fs::replace: returning an error to the caller");
    Err(error)
}

/// Make the name `path` durable: sync the directory that holds it, `.` for a
/// bare relative name. Call it after creating, linking or renaming `path`.
///
/// ```
/// # fn main() -> std::io::Result<()> {
/// // The directory that holds the name is synced; the name itself need not exist yet.
/// lgwks_std::fs::sync_parent(std::env::temp_dir().join("state.json"))?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// The device's error, `NotFound` when the directory is gone.
pub fn sync_parent(path: impl AsRef<Path>) -> io::Result<()> {
    match path.as_ref().parent() {
        Some(dir) if !dir.as_os_str().is_empty() => sync_directory_at(dir),
        _ => sync_directory_at(Path::new(".")),
    }
}

/// Make the names in `dir` durable, where the platform has such a call.
///
/// On Unix this opens `dir` and `fsync`s it. Elsewhere a directory cannot be
/// opened as a file, so it stats `dir` instead: a directory removed under the
/// caller is still reported, and what the absence costs is power-loss
/// durability only.
///
/// ```
/// # fn main() -> std::io::Result<()> {
/// lgwks_std::fs::sync_directory(std::env::temp_dir())?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// The device's error, `NotFound` when `dir` is gone.
pub fn sync_directory(dir: impl AsRef<Path>) -> io::Result<()> {
    sync_directory_at(dir.as_ref())
}

/// [`sync_directory`] on Unix: `fsync(2)` on the directory itself.
#[cfg(unix)]
fn sync_directory_at(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// [`sync_directory`] where no directory sync exists: a stat, never a claim.
#[cfg(not(unix))]
fn sync_directory_at(dir: &Path) -> io::Result<()> {
    fs::metadata(dir).map(|_metadata| ())
}

#[cfg(test)]
mod sim_replace;
