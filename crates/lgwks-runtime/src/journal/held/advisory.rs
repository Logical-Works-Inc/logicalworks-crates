//! Where the lock is advisory: an `O_APPEND` writer, and a descriptor per reader.

use std::fs::{File, OpenOptions};
use std::io::{Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

/// What reads a held journal: a descriptor of its own, with its own cursor.
pub(in crate::journal) type HeldReader = File;

/// Open the journal file for reading and appending.
///
/// # Errors
///
/// The device's refusal.
pub(super) fn open(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
}

/// A read-only descriptor onto the journal's file, for the handle's own fence.
///
/// It lets the fence ask how long the file is without asking the storage owner,
/// which would mean waiting for the device before deciding whether to append.
/// It is opened without write permission, so the owner stays the only writer.
pub(in crate::journal) struct HeldView {
    /// The read-only descriptor.
    file: File,
    /// What a reader opens again, for a cursor of its own.
    path: PathBuf,
}

impl HeldView {
    /// A view of the file at `path`, which `_held` has locked.
    ///
    /// # Errors
    ///
    /// The device's refusal to open the path again.
    pub(in crate::journal) fn of(_held: &File, path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    /// The file's current byte length.
    ///
    /// # Errors
    ///
    /// The device's refusal.
    pub(in crate::journal) fn len(&self) -> std::io::Result<u64> {
        self.file.metadata().map(|meta| meta.len())
    }

    /// A reader of the journal's file that starts at byte `at`.
    ///
    /// # Errors
    ///
    /// The device's refusal of the open or the seek.
    pub(in crate::journal) fn reader(&self, at: u64) -> std::io::Result<HeldReader> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(at))?;
        Ok(file)
    }
}

/// Nothing to do: only the writer's descriptor carries the lock, and its owner thread
/// has closed it by the time [`super::HeldFile`] calls this.
pub(super) fn release(_view: &HeldView) {}

/// Append `bytes` to the file, whose length the caller has just read as `_end`.
///
/// `O_APPEND` places the bytes, so the offset is the other platform's to use.
///
/// # Errors
///
/// The device's refusal; a prefix of the bytes may be in the file.
pub(in crate::journal) fn append_at(
    file: &mut File,
    _end: u64,
    bytes: &[u8],
) -> std::io::Result<()> {
    file.write_all(bytes)
}

/// Whether a failed read of a successor proves a live owner: never here, since an
/// advisory lock refuses no read. The error is the device's and goes back as it is.
///
/// # Errors
///
/// `refused`, always.
pub(in crate::journal) fn held_by_its_owner(
    _successor: &File,
    _whole: u64,
    refused: std::io::Error,
) -> std::io::Result<bool> {
    Err(refused)
}
