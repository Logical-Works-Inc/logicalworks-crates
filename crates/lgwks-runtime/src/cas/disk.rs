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
//! by a crash, taken away, or written by something else.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use lgwks_std::fs::ReplaceError;
use lgwks_std::hash::{Digest, blake3};

use super::file::encode;
use super::log::{Log, MAX_LOG_LINES, header, line, recorded};
use super::{CasError, MAX_CONFLICTS, StoreState, decode};
use crate::durable::replace_durably;

/// What the log's name adds to the document's.
const LOG_SUFFIX: &str = ".lgwks-conflicts";

/// What this store knows of its two files.
#[derive(Debug, Default)]
pub(super) struct Disk {
    /// The document on disk, or `None` when there is none or a replace failed
    /// and it may be the old one or the new one. The next attempt of either
    /// kind then writes the document.
    document: Option<Document>,
}

/// The document on disk, as a log is tied to it.
#[derive(Debug)]
struct Document {
    /// The hash of its bytes.
    hash: Digest,
    /// How many conflicts it accounts for, retained and evicted.
    recorded: u64,
    /// The log started against it, or `None` when the next conflict must
    /// replace whatever is there.
    log: Option<Tail>,
}

/// Where the next append to a log goes.
#[derive(Debug, Clone, Copy)]
struct Tail {
    /// The log's length in bytes.
    bytes: u64,
    /// The conflicts in it.
    lines: usize,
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
        let log = read(&beside)?;
        let Some(document) = read(path)? else {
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
        let document = held.map(|recorded| Document {
            hash,
            recorded,
            log: tail,
        });
        Ok((state, Self { document }))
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
            remove(&log_path(path))
        }
        .and_then(|()| replace_durably(path, text.as_bytes()));
        if let Err(error) = replaced {
            return refuse(path, "persisting", &error);
        }
        self.document = recorded(state).map(|recorded| Document {
            hash: blake3(text.as_bytes()),
            recorded,
            log: None,
        });
        Ok(())
    }

    /// Write the newest conflict of `state`, at a cost its records do not set.
    pub(super) fn write_conflict(
        &mut self,
        path: &Path,
        state: &StoreState,
    ) -> Result<(), CasError> {
        let (Some(document), Some(count), Some(newest)) = (
            self.document.as_mut().filter(|_| is_there(path)),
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
        let mut tail = document
            .log
            .take()
            .filter(|tail| tail.lines < MAX_LOG_LINES);
        if let Some(ref mut tail) = tail {
            match append(&beside, *tail, added.as_bytes(), File::sync_all) {
                Ok(true) => {
                    tail.bytes = tail.bytes.saturating_add(length(&added));
                    tail.lines = tail.lines.saturating_add(1);
                    document.log = Some(*tail);
                    return Ok(());
                }
                Ok(false) => {}
                Err(error) => return refuse(&beside, "appending to", &error),
            }
        }
        let fresh = match fresh_log(document, count, state, &added) {
            Ok(fresh) => fresh,
            Err(error) => return refuse(&beside, "encoding", &error),
        };
        let bytes = length(&fresh.0);
        let kept = bytes.saturating_sub(length(&added));
        if let Err(error) = replace_durably(&beside, fresh.0.as_bytes()) {
            take_back_replaced(&beside, &error, kept);
            return refuse(&beside, "replacing", &error);
        }
        document.log = Some(Tail {
            bytes,
            lines: fresh.1,
        });
        Ok(())
    }
}

/// The whole text of a log that holds what `state` recorded since `document`,
/// up to a full ring, and how many conflicts that is. `added` is its last line.
fn fresh_log(
    document: &Document,
    count: u64,
    state: &StoreState,
    added: &str,
) -> Result<(String, usize), lgwks_std::json::Error> {
    let since = usize::try_from(count.saturating_sub(document.recorded)).unwrap_or(usize::MAX);
    let lines = since.min(MAX_CONFLICTS).min(state.conflicts.len());
    let earlier = lines.saturating_sub(1);
    let mut text = header(&document.hash)?;
    let skipped = state.conflicts.len().saturating_sub(lines);
    for (seq, entry) in (state.evicted.saturating_add(1)..)
        .zip(&state.conflicts)
        .skip(skipped)
        .take(earlier)
    {
        text.push_str(&line(seq, entry)?);
    }
    text.push_str(added);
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
    let log = Log::read(bytes).map_err(|error| name(beside, error))?;
    if !log.follows(hash) {
        // A log the document already holds is the usual case. A newer one
        // means something other than this store wrote the document.
        if log.newest() > recorded(state) {
            lgwks_std::trace::warn!(
                "cas store open: {} was started against another document, ignoring its {} conflicts",
                beside.display(),
                log.len()
            );
        }
        return Ok(None);
    }
    let tail = Tail {
        bytes: u64::try_from(log.whole()).unwrap_or(u64::MAX),
        lines: log.len(),
    };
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

/// Append `added` to the log and `sync` it, or answer `false`, with nothing
/// written, when the log is not the one `tail` describes.
fn append(
    beside: &Path,
    tail: Tail,
    added: &[u8],
    sync: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<bool> {
    // Not `append(true)`: Windows then grants no right to cut the file back.
    let mut file = match OpenOptions::new().write(true).open(beside) {
        Ok(file) => file,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "cas conflict log: cannot open it, replacing it");
            return Ok(false);
        }
    };
    if file.metadata()?.len() != tail.bytes {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(tail.bytes))?;
    let written = file.write_all(added).and_then(|()| sync(&file));
    if let Err(error) = written {
        lgwks_std::trace::warn!(%error, "cas conflict log: an append failed, taking it back");
        cut_back(beside, &file, tail.bytes);
        return Err(error);
    }
    Ok(true)
}

/// Take back the last line of a log whose replace reached its name and then
/// failed: the conflict was refused, so a reopen must not count it.
fn take_back_replaced(beside: &Path, error: &io::Error, kept: u64) {
    let renamed = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<ReplaceError>())
        .is_some_and(|inner| matches!(*inner, ReplaceError::SyncDirectory { .. }));
    if !renamed {
        return;
    }
    match OpenOptions::new().write(true).open(beside) {
        Ok(file) => cut_back(beside, &file, kept),
        Err(error) => lgwks_std::trace::warn!(
            %error,
            "cas conflict log: {} holds a conflict that was refused",
            beside.display()
        ),
    }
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
fn length(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

/// Whether `path` is known to lead to something.
fn is_there(path: &Path) -> bool {
    path.try_exists().is_ok_and(|there| there)
}

/// The bytes at `path`, or `None` when nothing is there.
fn read(path: &Path) -> Result<Option<Vec<u8>>, CasError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => refuse(path, "reading", &error),
    }
}

/// Remove the file at `path`, if it is there, and make that durable.
fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => lgwks_std::fs::sync_parent(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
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
