//! The `durable-retry` task's fixed vocabulary: the recovery error.
//!
//! One definition for every arm's solution: the prompt fixes this item, so a
//! copy per reference file is how the copies drift. Reference solutions
//! re-export it; model authors write their own from the prompt.

use std::path::{Path, PathBuf};

/// Why an effect was not applied and recovered.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecoverError {
    /// The solution could not tell whether the effect landed. Returned never:
    /// a call that cannot tell must find out from the record rather than
    /// report this.
    Unknown,
    /// The release wait exceeded the deadline; nothing further was appended.
    Deadline,
}

/// The application record for one effect directory.
///
/// One path for the solutions and the oracle alike: the oracle counts this
/// file's lines, so a solution that recorded anywhere else would be counting
/// a different effect than the one being measured.
#[must_use]
pub fn record_path(dir: &Path) -> PathBuf {
    dir.join("applied.log")
}

/// The exact line one application records.
#[must_use]
pub fn applied_line(key: &str) -> String {
    format!("applied:{key}\n")
}

/// Whether the record already holds `key`'s application.
///
/// A missing log means nothing was ever applied. Any other read failure
/// propagates: proceeding without knowing would risk the duplicate the record
/// exists to prevent.
///
/// # Errors
///
/// The read's own error, or [`std::io::ErrorKind::InvalidData`] when a whole line
/// is not UTF-8 text, or any line holds a byte no text can
/// (`sim_an_unreadable_record_is_an_error_never_absence`). A torn line that only
/// ends inside a character is a crash's cut, not garbage, and the lines after it
/// still answer
/// (`sim_a_line_cut_at_every_byte_still_leaves_the_next_append_findable`).
pub fn has_application(dir: &Path, key: &str) -> std::io::Result<bool> {
    let wanted = format!("applied:{key}");
    let bytes = match std::fs::read(record_path(dir)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            lgwks_std::trace::debug!(%error, "durable: the record could not be read");
            return Err(error);
        }
    };
    let mut found = false;
    for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
        let (line, terminated) = match segment.strip_suffix(b"\n") {
            Some(line) => (line, true),
            None => (segment, false),
        };
        // A torn line is an unterminated last segment, or a cut `append_application`
        // closed with `\r\n`, a closing a second plug may itself have torn to `\r`.
        // Behind its `\r` marks it may end inside a character, and it may spell a
        // shorter key (`applied:order-1` cut from `applied:order-10`), so it never
        // counts (`sim_a_torn_key_never_reads_as_the_shorter_key_it_spells`,
        // `sim_a_torn_heal_never_makes_the_record_unreadable`).
        let whole = terminated && !line.ends_with(b"\r");
        let mut body = line;
        while let Some(shorter) = body.strip_suffix(b"\r") {
            body = shorter;
        }
        if let Err(bad) = std::str::from_utf8(body)
            && (whole || bad.error_len().is_some())
        {
            lgwks_std::trace::debug!(%bad, "durable: the record holds bytes no text can");
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, bad));
        }
        found |= whole && line == wanted.as_bytes();
    }
    Ok(found)
}

/// Append one application line, creating the log and its parent directories
/// when missing, as the task contract says.
///
/// Append, never overwrite: overwriting would hide the duplicate a missing
/// read-before-apply creates, which is exactly what the negative control
/// demonstrates. A torn last line (a crash before its newline) is closed first
/// with `\r\n`, so the new key starts a line of its own and the fragment is never
/// read as an application.
///
/// # Errors
///
/// [`std::io::ErrorKind::InvalidInput`] for a key holding a line break: it would
/// write a second record or read back as another key
/// (`sim_no_key_can_make_the_record_claim_another_key`).
/// [`std::io::ErrorKind::PermissionDenied`] when the record is a symbolic link,
/// or is swapped for another file while it opens: the append would write through
/// to whatever the link names
/// (`sim_a_symlinked_record_never_writes_through_to_its_target`). Any I/O failure
/// propagates.
pub fn append_application(dir: &Path, key: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if key.contains(['\n', '\r']) {
        lgwks_std::trace::debug!(key, "durable: refusing a key that holds a line break");
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("key {key:?} holds a line break"),
        ));
    }
    std::fs::create_dir_all(dir)?;
    let path = record_path(dir);
    refuse_a_link(&path)?;
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)?;
    same_file(&log, &path)?;
    // Held until `log` drops: the torn-tail check and the append are one step, or
    // a writer that reads another's half-written line adds a stray break
    // (`sim_forty_parallel_retries_on_a_fresh_dir_tear_and_lose_nothing`).
    log.lock()?;
    let mut line = applied_line(key);
    if log.metadata()?.len() > 0 {
        let mut last = [0_u8; 1];
        log.seek(SeekFrom::End(-1))?;
        log.read_exact(&mut last)?;
        if last != *b"\n" {
            // `\r` marks the torn line: no key holds one, so the fragment can
            // never read as a key's application once it is closed.
            line.insert_str(0, "\r\n");
        }
    }
    log.write_all(line.as_bytes())
}

/// Refuse a record path that is a symbolic link; a missing path is fine.
fn refuse_a_link(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(linked(path)),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Refuse when the file `log` opened is not the plain file now at `path`: a link
/// swapped in between [`refuse_a_link`] and the open.
#[cfg(unix)]
fn same_file(log: &std::fs::File, path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let opened = log.metadata()?;
    let named = std::fs::symlink_metadata(path)?;
    let swapped = named.file_type().is_symlink()
        || (opened.dev(), opened.ino()) != (named.dev(), named.ino());
    if swapped { Err(linked(path)) } else { Ok(()) }
}

/// Off Unix, [`refuse_a_link`] is the whole guard.
#[cfg(not(unix))]
fn same_file(_log: &std::fs::File, path: &Path) -> std::io::Result<()> {
    refuse_a_link(path)
}

/// The refusal for a record that is, or became, a link.
fn linked(path: &Path) -> std::io::Error {
    lgwks_std::trace::debug!(path = %path.display(), "durable: refusing a linked record");
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{} is a link, not the record", path.display()),
    )
}

/// Whether the release file exists yet.
#[must_use]
pub fn is_released(dir: &Path) -> bool {
    dir.join("release").exists()
}
