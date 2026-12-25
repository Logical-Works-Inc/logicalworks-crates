//! Reading a directory for a gate, where "could not look" is never "found nothing".

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// A path the operating system would not read.
#[derive(Debug)]
pub(crate) struct Unread {
    /// The path.
    pub(crate) path: PathBuf,
    /// What the operating system said.
    pub(crate) cause: io::Error,
}

/// Whether `cause` says that nothing is at the path. A path through a plain file
/// (`crates/a-file/README.md`) is as absent as one through a missing directory, and the
/// two platforms name it by different kinds.
fn is_absent(cause: &io::Error) -> bool {
    matches!(cause.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Logs the refusal of `path`, then hands it back as the `Err`.
fn refuse<T>(path: &Path, cause: io::Error) -> Result<T, Unread> {
    lgwks_std::trace::debug!(%cause, ?path, "a path could not be read");
    Err(Unread {
        path: path.to_path_buf(),
        cause,
    })
}

/// The paths directly under `directory`, sorted.
///
/// # Errors
///
/// [`Unread`] when it is missing, cannot be listed or fails part way.
pub(crate) fn required(directory: &Path) -> Result<Vec<PathBuf>, Unread> {
    match fs::read_dir(directory) {
        Ok(reader) => gather(directory, reader.map(|entry| entry.map(|held| held.path()))),
        Err(cause) => refuse(directory, cause),
    }
}

/// [`required`], but a path that is missing or is no directory holds nothing.
///
/// # Errors
///
/// [`Unread`] on every other failure.
pub(crate) fn optional(directory: &Path) -> Result<Vec<PathBuf>, Unread> {
    match required(directory) {
        Err(unread) if is_absent(&unread.cause) => Ok(Vec::new()),
        listed => listed,
    }
}

/// The entries a listing of `directory` yields, sorted, refused whole when one fails.
pub(crate) fn gather(
    directory: &Path,
    entries: impl Iterator<Item = io::Result<PathBuf>>,
) -> Result<Vec<PathBuf>, Unread> {
    match entries.collect::<io::Result<Vec<PathBuf>>>() {
        Ok(mut paths) => {
            paths.sort();
            Ok(paths)
        }
        Err(cause) => refuse(directory, cause),
    }
}

/// Whether what `path` leads to answers `holds`; a missing path or a link to nothing does not.
///
/// # Errors
///
/// [`Unread`] when the operating system will not say.
pub(crate) fn leads_to(path: &Path, holds: fn(&fs::Metadata) -> bool) -> Result<bool, Unread> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(holds(&metadata)),
        Err(cause) if is_absent(&cause) => Ok(false),
        Err(cause) => refuse(path, cause),
    }
}

/// Whether `path` is a directory.
///
/// # Errors
///
/// [`Unread`] when the operating system will not say.
pub(crate) fn is_directory(path: &Path) -> Result<bool, Unread> {
    leads_to(path, fs::Metadata::is_dir)
}
