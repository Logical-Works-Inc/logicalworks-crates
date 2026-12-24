//! Where the lock is mandatory (Windows): every read goes through the locked
//! handle itself, and every write names its offset.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::FileExt as _;
use std::path::Path;

use super::super::frame::SaturatingFrom as _;

/// `ERROR_LOCK_VIOLATION`: another file object holds the bytes that were asked for.
const LOCK_VIOLATION: i32 = 33;

/// Open the journal file for reading, appending and truncating.
///
/// Not `append(true)`: that drops the right to write at a position, which the cut
/// of a torn tail needs. Without it nothing places a write at the end, so
/// [`append_at`] is the one way this crate writes a frame through the handle.
///
/// # Errors
///
/// The device's refusal.
pub(super) fn open(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// A read-only window onto the locked file, for the handle's own fence and readers.
///
/// It holds a duplicate of the locked handle, because the lock refuses every other
/// one, and offers no way to write, so the storage owner stays the only writer.
///
/// The lock belongs to the file object, which lives until its last duplicate
/// closes. A replay that outlives its journal holds one, so [`release`] unlocks the
/// file by name instead of leaving that to the last close.
pub(in crate::journal) struct HeldView {
    /// The duplicate of the locked handle.
    file: File,
}

impl HeldView {
    /// A view through `held`, the handle that locked the file at `_path`.
    ///
    /// # Errors
    ///
    /// The system's refusal to duplicate the handle.
    pub(in crate::journal) fn of(held: &File, _path: &Path) -> std::io::Result<Self> {
        held.try_clone().map(|file| Self { file })
    }

    /// The file's current byte length.
    ///
    /// # Errors
    ///
    /// The device's refusal.
    pub(in crate::journal) fn len(&self) -> std::io::Result<u64> {
        self.file.metadata().map(|meta| meta.len())
    }

    /// A reader of the locked file that starts at byte `at`.
    ///
    /// # Errors
    ///
    /// The system's refusal to duplicate the handle.
    pub(in crate::journal) fn reader(&self, at: u64) -> std::io::Result<HeldReader> {
        self.file.try_clone().map(|file| HeldReader { file, at })
    }
}

/// Unlock the file for the next opener, through any duplicate of the locked handle.
///
/// [`super::HeldFile`] is the one caller, once nothing is left to write.
pub(super) fn release(view: &HeldView) {
    if let Err(error) = view.file.unlock() {
        lgwks_std::trace::debug!(%error, "release: the journal did not unlock; closing its last handle releases it");
    }
}

/// What reads a held journal: a duplicate of the locked handle and a position of
/// its own.
///
/// Duplicates share one cursor, so this never reads at it: each read names its
/// offset, and so does each append. Neither can move the other.
pub(in crate::journal) struct HeldReader {
    /// The duplicate of the locked handle.
    file: File,
    /// Where the next read starts.
    at: u64,
}

impl Read for HeldReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.file.seek_read(buf, self.at)?;
        self.at = self.at.saturating_add(u64::saturating_from(read));
        Ok(read)
    }
}

impl Seek for HeldReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.file.metadata()?.len().checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        let Some(at) = target else {
            let refusal = Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a seek past either end of what an offset can name",
            ));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "HeldReader::seek: refused");
            return refusal;
        };
        self.at = at;
        Ok(at)
    }
}

/// Write `bytes` at `end`, the file's length as the caller has just read it.
///
/// The lock keeps every other handle from writing, and the storage owner runs the
/// length check and this write as one step, so `end` is still the end.
///
/// # Errors
///
/// The device's refusal; a prefix of the bytes may be in the file.
pub(in crate::journal) fn append_at(
    file: &mut File,
    end: u64,
    bytes: &[u8],
) -> std::io::Result<()> {
    let (mut at, mut rest) = (end, bytes);
    while !rest.is_empty() {
        let written = match file.seek_write(rest, at) {
            Ok(0) => {
                let refusal = Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "append_at: the device took no byte");
                return refusal;
            }
            Ok(written) => written,
            Err(ref error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let refusal = Err(error);
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "append_at: the device refused the write");
                return refusal;
            }
        };
        at = at.saturating_add(u64::saturating_from(written));
        rest = rest.get(written..).unwrap_or_default();
    }
    Ok(())
}

/// Whether a failed read of a successor proves a live owner of it.
///
/// Its bytes cannot be compared while another handle has it locked, so a locked file
/// with room for the `whole` seal frame is read as the authoritative journal. The
/// holder need not be its owner: any opener locks the file before it verifies a
/// byte, and [`super::super::FileJournal::open`] does not check a generation's seal.
/// Such an opener is read as the owner too, and the answer changes once it lets go.
/// That errs one way only: the predecessor is refused, and none of its bytes move.
///
/// # Errors
///
/// `refused`, when it is not the lock's or the file is too short to hold the seal.
pub(in crate::journal) fn held_by_its_owner(
    successor: &File,
    whole: u64,
    refused: std::io::Error,
) -> std::io::Result<bool> {
    if refused.raw_os_error() == Some(LOCK_VIOLATION) && successor.metadata()?.len() >= whole {
        return Ok(true);
    }
    Err(refused)
}
