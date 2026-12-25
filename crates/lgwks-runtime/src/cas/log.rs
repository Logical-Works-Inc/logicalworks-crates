//! The conflict log's grammar: what its bytes say, with no file in sight.
//!
//! The log is lines of `<blake3 of the JSON, in hex> <JSON>` and a newline. The
//! first line names the exact document the log was started against; each other
//! line is one lost write and its number, counted from the store's first. JSON
//! escapes a newline inside a string, so a newline only ever ends a line.
//!
//! An append leaves a prefix of its bytes, so bytes after the last newline were
//! never acknowledged and are not read. A line that has its newline and does
//! not check out was whole once: that is damage, and it is refused.

use std::borrow::Cow;
use std::collections::VecDeque;

use lgwks_std::hash::{Digest, blake3};
use lgwks_std::json::{Deserialize, Serialize};

use super::file::stamp_text;
use super::{CasError, ConflictEntry, MAX_CONFLICTS, StoreState, decode_stamp};

/// The most conflicts one log holds before it is rewritten with the newest
/// [`MAX_CONFLICTS`]: every rewrite is paid for by that many plain appends.
pub(super) const MAX_LOG_LINES: usize = MAX_CONFLICTS.saturating_mul(2);

/// The tag a log's first line carries.
const TAG: &str = "lgwks-bot-cas-conflicts/1";

/// How many hex digits the check that opens a line takes.
const CHECK_DIGITS: usize = 64;

/// The log's first line.
#[derive(Serialize, Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Header<'line> {
    /// The blake3 of the document's bytes, in hex.
    base: Cow<'line, str>,
    /// The format tag, [`TAG`].
    log: Cow<'line, str>,
}

/// One lost write as the log holds it.
#[derive(Serialize, Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct Lost<'line> {
    /// The version the write expected.
    expected: u64,
    /// The version the store held.
    found: u64,
    /// The record the write named.
    record: Cow<'line, str>,
    /// Which conflict of the store's whole history this is, from one.
    seq: u64,
    /// When the conflict was recorded, as canonical RFC 3339.
    stamped: Cow<'line, str>,
}

/// `body` as one line of the log: its check, itself and the newline.
fn checked<T: Serialize>(body: &T) -> Result<String, lgwks_std::json::Error> {
    let json = lgwks_std::json::to_string(body)?;
    Ok(format!("{} {json}\n", blake3(json.as_bytes()).to_hex()))
}

/// The first line of a log started against the document `base` is the hash of.
pub(super) fn header(base: &Digest) -> Result<String, lgwks_std::json::Error> {
    checked(&Header {
        base: Cow::Owned(base.to_hex()),
        log: Cow::Borrowed(TAG),
    })
}

/// The line for `entry`, the store's conflict number `seq`.
pub(super) fn line(seq: u64, entry: &ConflictEntry) -> Result<String, lgwks_std::json::Error> {
    checked(&Lost {
        expected: entry.expected,
        found: entry.found,
        record: Cow::Borrowed(&entry.record),
        seq,
        stamped: Cow::Owned(stamp_text(entry.stamped.get())?),
    })
}

/// How many conflicts `state` has ever recorded, or `None` past `u64`.
pub(super) fn recorded(state: &StoreState) -> Option<u64> {
    let retained = u64::try_from(state.conflicts.len()).ok()?;
    state.evicted.checked_add(retained)
}

/// A log read back: the document it was started against, and its conflicts.
#[derive(Debug)]
pub(super) struct Log {
    /// The hash of that document.
    base: Digest,
    /// Each conflict under its number, in order and with no number missing.
    lines: Vec<(u64, ConflictEntry)>,
    /// How many bytes the whole lines take.
    whole: usize,
}

impl Log {
    /// Read `bytes`, dropping an append a crash cut short.
    pub(super) fn read(bytes: &[u8]) -> Result<Self, CasError> {
        let whole = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at.saturating_add(1));
        let mut rows = bytes
            .split_inclusive(|byte| *byte == b'\n')
            .filter_map(|row| row.strip_suffix(b"\n"));
        let Some(first) = rows.next() else {
            return damaged("it holds no whole line".to_owned());
        };
        let header: Header<'_> = body(first, 1)?;
        if header.log != TAG {
            return damaged(format!("its tag is {:?}, not {TAG}", header.log));
        }
        let Ok(base) = Digest::from_hex(&header.base) else {
            return damaged("its first line names no document".to_owned());
        };
        let mut lines: Vec<(u64, ConflictEntry)> = Vec::new();
        for (row, number) in rows.zip(2_usize..) {
            if lines.len() == MAX_LOG_LINES {
                return damaged(format!("it holds more than {MAX_LOG_LINES} conflicts"));
            }
            let lost: Lost<'_> = body(row, number)?;
            if let Some(&(last, _)) = lines.last()
                && last.checked_add(1) != Some(lost.seq)
            {
                return damaged(format!("conflict {} follows conflict {last}", lost.seq));
            }
            lines.push((
                lost.seq,
                ConflictEntry {
                    record: lost.record.into_owned(),
                    expected: lost.expected,
                    found: lost.found,
                    stamped: decode_stamp(Some(&lost.stamped)),
                },
            ));
        }
        Ok(Self { base, lines, whole })
    }

    /// Whether this log was started against the document `base` is the hash of.
    pub(super) fn follows(&self, base: &Digest) -> bool {
        self.base == *base
    }

    /// How many conflicts the log holds.
    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }

    /// How many bytes the whole lines take.
    pub(super) const fn whole(&self) -> usize {
        self.whole
    }

    /// The number of the newest conflict, if the log holds one.
    pub(super) fn newest(&self) -> Option<u64> {
        self.lines.last().map(|line| line.0)
    }

    /// Add the conflicts to `state`, the document this log follows.
    ///
    /// The first line carries on from the document's count. A log rewritten at
    /// its bound may start later: it then holds a full ring, so every conflict
    /// before it is one the ring has evicted.
    pub(super) fn fold_into(self, state: &mut StoreState) -> Result<(), CasError> {
        let (Some(&(first, _)), Some(newest)) = (self.lines.first(), self.newest()) else {
            return Ok(());
        };
        let next = recorded(state).and_then(|count| count.checked_add(1));
        let carries_on = next == Some(first);
        let full_ring = self.lines.len() >= MAX_CONFLICTS && next.is_some_and(|next| next < first);
        if !carries_on && !full_ring {
            return damaged(format!(
                "it starts at conflict {first} and its document expects {next:?}"
            ));
        }
        let mut ring: VecDeque<ConflictEntry> = std::mem::take(&mut state.conflicts);
        ring.extend(self.lines.into_iter().map(|line| line.1));
        ring.drain(..ring.len().saturating_sub(MAX_CONFLICTS));
        state.evicted = newest.saturating_sub(u64::try_from(ring.len()).unwrap_or(u64::MAX));
        state.conflicts = ring;
        Ok(())
    }
}

/// The JSON of the log's line `number`, once its check agrees with it.
fn body<'line, T: Deserialize<'line>>(row: &'line [u8], number: usize) -> Result<T, CasError> {
    let parsed = std::str::from_utf8(row).ok().and_then(|text| {
        let (check, json) = text.split_at_checked(CHECK_DIGITS)?;
        let json = json.strip_prefix(' ')?;
        if blake3(json.as_bytes()).to_hex() != check {
            return None;
        }
        lgwks_std::json::from_str(json).ok()
    });
    match parsed {
        Some(value) => Ok(value),
        None => damaged(format!("line {number} does not match its check")),
    }
}

/// Refuse the log for `cause`, saying so where it was found.
fn damaged<T>(cause: String) -> Result<T, CasError> {
    lgwks_std::trace::warn!("cas conflict log: refusing a damaged log: {cause}");
    Err(CasError::Corrupt { cause })
}
