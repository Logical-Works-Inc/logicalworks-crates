//! The locked file under a journal: how it is claimed, read back and appended to.
//!
//! A journal holds one exclusive lock from before its first read until its handle
//! drops, and reads its own committed frames while it appends. What the lock means
//! to a second handle differs by platform, so each spelling has a file of its own
//! and the journals are written once over both.
//!
//! - **Unix, WASI**: the lock is advisory. The journal appends through an
//!   `O_APPEND` descriptor, and each reader opens the path again.
//! - **Windows**: the lock is mandatory and belongs to one file object. Any other
//!   handle's read is refused (os error 33), this process's included, so readers
//!   duplicate the locked handle. An append-only handle may not truncate (os error
//!   5), so the handle carries full write access and each append names its offset.

use std::fs::File;
use std::path::Path;

use super::JournalError;
use super::file::SealOutcome;
use super::owner::StorageOwner;

#[cfg(not(windows))]
#[path = "held/advisory.rs"]
mod platform;
#[cfg(windows)]
#[path = "held/mandatory.rs"]
mod platform;

pub(super) use platform::{HeldReader, append_at, held_by_its_owner};

use platform::HeldView;

/// Open the journal file at `path`, creating it when absent, and take its
/// exclusive lock before a byte is read.
///
/// Fail closed: a filesystem that cannot supply the lock refuses the open rather
/// than getting an unfenced journal.
///
/// # Errors
///
/// [`JournalError::Locked`] when another handle holds the file, and
/// [`JournalError::Storage`] when the device refuses the open or the lock.
pub(super) fn claim(path: &Path) -> Result<File, JournalError> {
    let file = platform::open(path).map_err(JournalError::Storage)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            let refusal = Err(JournalError::Locked {
                path: path.display().to_string(),
            });
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "claim: another handle holds this journal");
            refusal
        }
        Err(std::fs::TryLockError::Error(cause)) => {
            let refusal = Err(JournalError::Storage(cause));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "claim: the filesystem refused the lock");
            refusal
        }
    }
}

/// The locked file of one open journal: the thread that writes it, and the view
/// that reads it.
///
/// One type owns both because letting go has an order. On Windows any duplicate of
/// the handle can unlock the file, a view's included, and an unlock before the last
/// queued append has run would let a second opener in beside it.
pub(super) struct HeldFile {
    /// The thread that holds the locked handle, and the one door a write takes.
    storage: StorageOwner<(), SealOutcome>,
    /// The way to the file's length and its readers without that thread.
    view: HeldView,
}

impl HeldFile {
    /// Hand `file`, which [`claim`] locked at `path`, to a new owner thread. A
    /// `stalled` one runs nothing until its gate is released or it closes.
    ///
    /// # Errors
    ///
    /// The system's refusal of the view or of the thread.
    pub(super) fn of(file: File, path: &Path, stalled: bool) -> std::io::Result<Self> {
        let view = HeldView::of(&file, path)?;
        let storage = StorageOwner::spawn(file, (), stalled)?;
        Ok(Self { storage, view })
    }

    /// The thread every write goes through.
    pub(super) fn storage(&self) -> &StorageOwner<(), SealOutcome> {
        &self.storage
    }

    /// The file's current byte length.
    ///
    /// # Errors
    ///
    /// The device's refusal.
    pub(super) fn len(&self) -> std::io::Result<u64> {
        self.view.len()
    }

    /// A reader of the file that starts at byte `at`.
    ///
    /// # Errors
    ///
    /// The system's refusal.
    pub(super) fn reader(&self, at: u64) -> std::io::Result<HeldReader> {
        self.view.reader(at)
    }
}

impl Drop for HeldFile {
    /// Every admitted write first, and only then the lock.
    fn drop(&mut self) {
        self.storage.finish();
        platform::release(&self.view);
    }
}

#[cfg(test)]
mod tests;
