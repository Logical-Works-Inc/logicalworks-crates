//! The two files a record store is, and the order they are written in.
//!
//! The document holds every record, and the conflicts recorded up to its last
//! write. The conflict log beside it (`<document>.lgwks-conflicts`) holds the
//! conflicts since, so a lost write costs a line and one sync, not the records.
//!
//! # One file commits each step
//!
//! The log's first line carries the hash of the document it was started
//! against, and a log counts only beside that very document. An applied write
//! replaces the document with everything in memory, the log's conflicts
//! included. That one rename also retires the log, because its hash no longer
//! matches, so no second step exists for a crash to fall in front of. The next
//! conflict replaces the retired log with a new one.
//!
//! A log at [`MAX_LOG_LINES`] is replaced by one holding the newest
//! [`MAX_CONFLICTS`]. So is a log that is not as this store left it: cut short
//! by a crash, taken away, or written by something else, which its length and
//! its last line say. A line follows only the line this store wrote last, so no
//! append makes a log that a later open refuses. A replacement holds
//! only conflicts already reported, and the new one is then appended like any
//! other. So a failure at either step leaves a whole log to open, and the only
//! line that ever has to be taken back is the last one appended.
//!
//! A log is written only beside the document it is tied to. So a conflict first
//! compares the document's identity, length and modification time with those this
//! store left or opened, and writes the document when they differ: a line in a
//! log tied to a document that is gone would be lost at the next open.
//!
//! # A name with no room for the log's
//!
//! Where the filesystem refuses the log's name, or its scratch's, as too long,
//! there is no log and a conflict writes the document.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use lgwks_std::fs::FileId;
use lgwks_std::hash::{Digest, blake3};

use super::file::encode;
use super::log::{Log, MAX_LOG_LINES, header, line, recorded};
use super::{CasError, ConflictEntry, MAX_CONFLICTS, StoreState, decode};
use crate::durable::replace_durably;

/// What the log's name adds to the document's.
const LOG_SUFFIX: &str = ".lgwks-conflicts";

/// The two calls that can refuse after they changed a file. A store uses the
/// real ones; a test puts a device that refuses in their place.
#[derive(Debug, Clone, Copy)]
struct Device {
    /// Replaces a whole file, durably.
    replace: fn(&Path, &[u8]) -> io::Result<()>,
    /// Makes an append durable.
    sync: fn(&File) -> io::Result<()>,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            replace: replace_durably,
            sync: File::sync_all,
        }
    }
}

/// What this store knows of its two files.
#[derive(Debug, Default)]
pub(super) struct Disk {
    /// What the files are written through.
    device: Device,
    /// The document on disk, or `None` when there is none, a replace failed and
    /// it may be the old one or the new one, or its file has no [`Stamp`]. The
    /// next attempt of either kind then writes the document.
    document: Option<Document>,
}

/// The document on disk, as a log is tied to it.
#[derive(Debug)]
struct Document {
    /// The file it is.
    stamp: Stamp,
    /// The hash of its bytes.
    hash: Digest,
    /// How many conflicts it accounts for, retained and evicted.
    recorded: u64,
    /// The log started against it, or `None` when the next conflict must
    /// replace whatever is there.
    log: Option<Tail>,
}

/// What tells one state of a file from another without reading it. Identity
/// alone does not: an edit in place keeps it, and a file system may give the
/// number of a file that is gone to a new one.
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    /// Which file it is.
    file: FileId,
    /// Its length in bytes.
    bytes: u64,
    /// When its bytes last changed.
    modified: SystemTime,
}

impl Stamp {
    /// The stamp of the file at `path`, or `None` when there is none, or where
    /// the platform or the file system does not say.
    fn at(path: &Path) -> Option<Self> {
        let stamped = File::open(path).and_then(|file| {
            let meta = file.metadata()?;
            Ok(Self {
                file: FileId::of(&file)?,
                bytes: meta.len(),
                modified: meta.modified()?,
            })
        });
        match stamped {
            Ok(stamp) => Some(stamp),
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cas store: no stamp for {}", path.display());
                None
            }
        }
    }
}

/// Where the next append to a log goes.
#[derive(Debug)]
struct Tail {
    /// The log's length in bytes.
    bytes: u64,
    /// The conflicts in it.
    lines: usize,
    /// Its last line, newline included, which the append must follow.
    last: Vec<u8>,
}

impl Tail {
    /// The end of the whole log `text`, which holds `lines` conflicts.
    fn of(text: &[u8], lines: usize) -> Self {
        let last = text.split_inclusive(|byte| *byte == b'\n').next_back();
        Self {
            bytes: length(text),
            lines,
            last: last.unwrap_or_default().to_vec(),
        }
    }
}

impl Disk {
    /// Read the store at `path` back, or start an empty one where no document
    /// is. Nothing on disk is changed.
    ///
    /// The log is read before the document. A writer that replaces the document
    /// in between has put the log's conflicts in it, so what is read is always
    /// a state the store was in.
    pub(super) fn open(path: &Path) -> Result<(StoreState, Self), CasError> {
        let beside = log_path(path);
        let log = read(&beside, no_log)?;
        // Before the read, so that a document replaced in between has another stamp.
        let stamp = Stamp::at(path);
        let Some(document) = read(path, |error| error.kind() == io::ErrorKind::NotFound)? else {
            if log.is_some() {
                lgwks_std::trace::warn!(
                    "cas store open: {} has no document, ignoring its conflicts",
                    beside.display()
                );
            }
            return Ok((StoreState::empty(), Self::default()));
        };
        let text = match std::str::from_utf8(&document) {
            Ok(text) => text,
            Err(error) => {
                return refuse(
                    path,
                    "reading",
                    &io::Error::new(io::ErrorKind::InvalidData, error),
                );
            }
        };
        let mut state = decode(text)?;
        let hash = blake3(&document);
        let held = recorded(&state);
        let tail = match log {
            Some(bytes) => fold(&beside, &bytes, &hash, &mut state)?,
            None => None,
        };
        let document = held.zip(stamp).map(|(recorded, stamp)| Document {
            stamp,
            hash,
            recorded,
            log: tail,
        });
        Ok((
            state,
            Self {
                device: Device::default(),
                document,
            },
        ))
    }

    /// Write the whole of `state`, which retires the log.
    pub(super) fn write_document(
        &mut self,
        path: &Path,
        state: &StoreState,
    ) -> Result<(), CasError> {
        let text = match encode(state) {
            Ok(text) => text,
            Err(error) => return refuse(path, "encoding", &error),
        };
        // Until the replace returns, which document is there is not known.
        self.document = None;
        // With no document, a log left behind is a deleted store's. It must go
        // first: a store written again could repeat the bytes it is tied to.
        let replaced = if is_there(path) {
            Ok(())
        } else {
            remove_log(&log_path(path))
        }
        .and_then(|()| (self.device.replace)(path, text.as_bytes()));
        if let Err(error) = replaced {
            return refuse(path, "persisting", &error);
        }
        let stamp = Stamp::at(path).filter(|stamp| stamp.bytes == length(text.as_bytes()));
        self.document = recorded(state)
            .zip(stamp)
            .map(|(recorded, stamp)| Document {
                stamp,
                hash: blake3(text.as_bytes()),
                recorded,
                log: None,
            });
        Ok(())
    }

    /// Write the newest conflict of `state`, at a cost its records do not set.
    /// `evicted` is the conflict it pushed out of the ring, if it did.
    pub(super) fn write_conflict(
        &mut self,
        path: &Path,
        state: &StoreState,
        evicted: Option<&ConflictEntry>,
    ) -> Result<(), CasError> {
        let (Some(document), Some(count), Some(newest)) = (
            self.document
                .as_mut()
                .filter(|document| is_as_left(path, document)),
            recorded(state),
            state.conflicts.back(),
        ) else {
            return self.write_document(path, state);
        };
        let beside = log_path(path);
        let added = match line(count, newest) {
            Ok(added) => added,
            Err(error) => return refuse(&beside, "encoding", &error),
        };
        // Taken, so that a failure or a panic below leaves the next conflict to
        // replace the log rather than to trust it.
        let as_left = document
            .log
            .take()
            .filter(|tail| tail.lines < MAX_LOG_LINES)
            .and_then(|tail| Some((open_at(&beside, &tail)?, tail)));
        let (file, tail) = if let Some(as_left) = as_left {
            as_left
        } else {
            let (text, lines) = match reported(document, count, state, evicted) {
                Ok(reported) => reported,
                Err(error) => return refuse(&beside, "encoding", &error),
            };
            match (self.device.replace)(&beside, text.as_bytes()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::InvalidFilename => {
                    lgwks_std::trace::debug!(%error, "cas conflict log: no room for its name, writing the document");
                    return self.write_document(path, state);
                }
                Err(error) => return refuse(&beside, "replacing", &error),
            }
            let tail = Tail::of(text.as_bytes(), lines);
            let Some(file) = open_at(&beside, &tail) else {
                let error = io::Error::other("it is not as this store just wrote it");
                return refuse(&beside, "appending to", &error);
            };
            (file, tail)
        };
        if let Err(error) = append(
            &beside,
            file,
            tail.bytes,
            added.as_bytes(),
            self.device.sync,
        ) {
            return refuse(&beside, "appending to", &error);
        }
        document.log = Some(Tail {
            bytes: tail.bytes.saturating_add(length(added.as_bytes())),
            lines: tail.lines.saturating_add(1),
            last: added.into_bytes(),
        });
        Ok(())
    }
}

/// The whole text of a log that holds what was reported since `document`, up to
/// a full ring, and how many conflicts that is. The newest conflict of `state`,
/// number `count`, is not reported yet and not in it; `evicted` was, just
/// before the oldest that `state` holds.
fn reported(
    document: &Document,
    count: u64,
    state: &StoreState,
    evicted: Option<&ConflictEntry>,
) -> Result<(String, usize), lgwks_std::json::Error> {
    // What the newest one pushed out stands in for it.
    let held = state
        .conflicts
        .len()
        .saturating_sub(usize::from(evicted.is_none()));
    let since = count.saturating_sub(document.recorded).saturating_sub(1);
    let lines = usize::try_from(since)
        .unwrap_or(usize::MAX)
        .min(MAX_CONFLICTS)
        .min(held);
    let first = count.saturating_sub(u64::try_from(lines).unwrap_or(u64::MAX));
    let entries = evicted
        .into_iter()
        .chain(&state.conflicts)
        .skip(held.saturating_sub(lines))
        .take(lines);
    let mut text = header(&document.hash)?;
    for (seq, entry) in (first..).zip(entries) {
        text.push_str(&line(seq, entry)?);
    }
    Ok((text, lines))
}

/// Add the log's `bytes` to `state` when it follows the document `hash` names,
/// and say where its next append goes.
fn fold(
    beside: &Path,
    bytes: &[u8],
    hash: &Digest,
    state: &mut StoreState,
) -> Result<Option<Tail>, CasError> {
    let Some(log) = Log::read(bytes, hash).map_err(|error| name(beside, error))? else {
        lgwks_std::trace::warn!(
            "cas store open: {} was started against another document, not reading its conflicts; \
             this document holds them, unless something other than this store wrote it",
            beside.display()
        );
        return Ok(None);
    };
    let tail = Tail::of(bytes, log.len());
    let cut = bytes.len().saturating_sub(log.whole());
    log.fold_into(state).map_err(|error| name(beside, error))?;
    if cut > 0 {
        lgwks_std::trace::warn!(
            "cas store open: {} ends in {cut} bytes of an append that never finished, dropping them",
            beside.display()
        );
        return Ok(None);
    }
    Ok(Some(tail))
}

/// Whether the document at `path` is still the one this store knows.
fn is_as_left(path: &Path, document: &Document) -> bool {
    let same = Stamp::at(path).as_ref() == Some(&document.stamp);
    if !same {
        lgwks_std::trace::warn!(
            "cas store: {} changed under this store, writing it whole",
            path.display()
        );
    }
    same
}

/// The log opened for an append, or `None` when it is not the one `tail`
/// describes and has to be replaced.
fn open_at(beside: &Path, tail: &Tail) -> Option<File> {
    // Not `append(true)`: Windows then grants no right to cut the file back.
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .open(beside)
        .and_then(|mut file| {
            let as_left = file.metadata()?.len() == tail.bytes && {
                let mut last = vec![0; tail.last.len()];
                file.seek(SeekFrom::Start(
                    tail.bytes.saturating_sub(length(&tail.last)),
                ))?;
                file.read_exact(&mut last)?;
                last == tail.last
            };
            Ok(as_left.then_some(file))
        });
    match opened {
        Ok(file) => file,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "cas conflict log: cannot open it, replacing it");
            None
        }
    }
}

/// Append `added` to the log of `kept` bytes and `sync` it, or leave the log as
/// it was.
fn append(
    beside: &Path,
    mut file: File,
    kept: u64,
    added: &[u8],
    sync: fn(&File) -> io::Result<()>,
) -> io::Result<()> {
    let written = file
        .seek(SeekFrom::Start(kept))
        .and_then(|_| file.write_all(added))
        .and_then(|()| sync(&file));
    if let Err(error) = written {
        lgwks_std::trace::warn!(%error, "cas conflict log: an append failed, taking it back");
        cut_back(beside, &file, kept);
        return Err(error);
    }
    Ok(())
}

/// Cut the log back to `kept` bytes. The attempt already failed, so a cut that
/// fails too is reported and not returned.
fn cut_back(beside: &Path, file: &File, kept: u64) {
    if let Err(error) = file.set_len(kept).and_then(|()| file.sync_all()) {
        lgwks_std::trace::warn!(
            %error,
            "cas conflict log: {} may hold a conflict that was refused",
            beside.display()
        );
    }
}

/// The conflict log of the document at `path`.
fn log_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(LOG_SUFFIX);
    PathBuf::from(name)
}

/// The length of `text`, for a file offset.
fn length(text: &[u8]) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

/// Whether `path` is known to lead to something.
fn is_there(path: &Path) -> bool {
    path.try_exists().is_ok_and(|there| there)
}

/// Whether `error`, met on the log, says that there is none: it was not made,
/// or the filesystem has no room for its name and it cannot be.
fn no_log(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::InvalidFilename
    )
}

/// The bytes at `path`, or `None` when the error is one that `absent` accepts.
fn read(path: &Path, absent: fn(&io::Error) -> bool) -> Result<Option<Vec<u8>>, CasError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if absent(&error) => Ok(None),
        Err(error) => refuse(path, "reading", &error),
    }
}

/// Remove the log at `beside`, if there is one, and make that durable.
fn remove_log(beside: &Path) -> io::Result<()> {
    match std::fs::remove_file(beside) {
        Ok(()) => lgwks_std::fs::sync_parent(beside),
        Err(error) if no_log(&error) => Ok(()),
        Err(error) => {
            lgwks_std::trace::warn!(%error, "cas conflict log: cannot remove a deleted store's {}", beside.display());
            Err(error)
        }
    }
}

/// `error`, naming the log it was found in and what to do about it.
fn name(beside: &Path, error: CasError) -> CasError {
    match error {
        CasError::Corrupt { cause } => CasError::Corrupt {
            cause: format!(
                "the conflict log {}: {cause}; without it the store opens with every record and \
                 loses the conflicts since its last applied write",
                beside.display()
            ),
        },
        CasError::Conflict { .. } | CasError::Io { .. } => error,
    }
}

/// Report the step that failed on `path`, and refuse.
fn refuse<T>(path: &Path, step: &str, error: &dyn std::error::Error) -> Result<T, CasError> {
    let cause = format!("{step} {}: {error}", path.display());
    lgwks_std::trace::warn!("cas store: {cause}");
    Err(CasError::Io { cause })
}

#[cfg(test)]
mod tests;
