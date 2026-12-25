//! Versioned shared records: compare-and-set writes for concurrent editors.
//!
//! Two operators editing one record produce one winner and one typed conflict,
//! never a lost update. Every write names the version it saw
//! ([`CasInput::expected`](crate::cas::CasInput::expected)); the store applies the write only when that
//! version is still current, and a write that arrives late is refused as
//! [`CasError::Conflict`](crate::cas::CasError::Conflict) — through the
//! [`CasWrite`](crate::domain::cas::CasWrite) adapter as
//! [`KernelError::Conflict`](crate::error::KernelError::Conflict) —
//! carrying both versions so the loser can re-read and retry against the new
//! truth rather than against a guess.
//!
//! The refusal is [`RetryClass::Never`](crate::error::RetryClass::Never): the
//! same expected version against the same record gives the same refusal, so a
//! blind retry spends attempts to learn a fact the error already states. A
//! retry that re-reads the record and names the version it found is a new
//! write, not a retry, and it goes through.
//!
//! # Durability (issue #278, row 5)
//!
//! Every attempt — applied or refused — is on disk before its outcome is
//! reported, and reopening the store reads the records and the conflicts back.
//! So "what changed" is answerable after a restart, and a conflict is never a
//! silent drop. The store is two files (ADR 0133):
//!
//! - The document, at the path the store was opened with: every record, and
//!   the conflicts up to the last applied write. An applied write replaces it
//!   whole by atomic rename, the protocol [`crate::stability`] recognises, so a
//!   reader never observes a half-written store.
//! - The conflict log, `<path>.lgwks-conflicts`: the conflicts since then, one
//!   checked line each. A conflict costs a line and a sync, however many
//!   records the store holds.
//!
//! The log names the exact document it was started against and counts only
//! beside it. So one rename commits an applied write and retires the log, and a
//! crash between the two files can neither lose a conflict nor count it twice.
//! A last line a crash left unfinished is dropped with a warning. That is every
//! last line that fails its check, so damage there costs that conflict, or two
//! when it joins the last two lines. Where that leaves a log just rewritten at
//! its bound short of a full ring, and for any other damage to a log that
//! counts, or to the line that says whether it does, the open is
//! [`CasError::Corrupt`](crate::cas::CasError::Corrupt).
//!
//! The log's name is 16 bytes longer than the document's, and replacing it
//! takes 14 more. Where the filesystem refuses such a name (225 bytes is the
//! longest document name with room for it where names end at 255) there is no
//! log, and a conflict replaces the document like an applied write.
//!
//! **Moving a store moves both files.** The document alone opens with every
//! record, and without the conflicts since its last applied write. The same
//! holds for a version of this crate from before the log, which reads and
//! writes only the document, and for a document edited by hand: what they write
//! is not the document the log was started against, so the log no longer counts.
//! Delete the document to delete the store; a log without one is ignored.
//!
//! A document changed under a live store is found by its identity, length or
//! modification time, and the store's next attempt writes the whole of what it
//! holds over it: the change is lost, and no conflict reported after it is. A
//! change that leaves all three as they were is not seen, and every conflict
//! since the last applied write is then missing at the next open.
//!
//! # Bounds
//!
//! The conflict log is ring-bounded at [`MAX_CONFLICTS`](crate::cas::MAX_CONFLICTS): a hot record under
//! contention must not grow the files without limit, and the eviction count
//! says how much history the bound discarded. The log on disk is rewritten with
//! the newest of them at twice that many. The store serialises its attempts
//! under one in-process mutex; a second holder of one path, in this process or
//! another, is **not** fenced here: each can lose what the other wrote, and the
//! store still opens. That fence is the journal's compare-and-append
//! (`crate::journal::owner`), named as the seam rather than reimplemented.
//! One process, many threads: this module. Many processes, one file: the
//! journal.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use crate::journal::owner::lock;
use crate::skew::WallStamp;

/// How many lost-write conflicts the store retains.
///
/// A bound, not a refusal: beyond it the oldest conflict is evicted and
/// [`StoreState::evicted`] counts it, so a hot record under contention cannot
/// grow the store without limit and the count says how much history the bound
/// discarded. Refusing writes past a history cap would trade availability for
/// archaeology.
pub const MAX_CONFLICTS: usize = 128;

/// A version naming no write: the expected version of a write that creates a
/// record, and the found version of a conflict against a record that was never
/// written.
pub const NO_VERSION: u64 = 0;

/// Why a compare-and-set write was refused.
///
/// Typed so a caller matches on the outcome rather than parsing it: the two
/// versions are the whole fact a loser needs to re-read and try again against
/// the new truth.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CasError {
    /// The record moved under the writer: `expected` is the version the write
    /// named, `found` is the version the store holds.
    Conflict {
        /// The record the write named.
        record: String,
        /// The version the write expected.
        expected: u64,
        /// The version the store holds.
        found: u64,
    },
    /// The document or its conflict log could not be read back: torn,
    /// truncated, or written by something that is not this store.
    Corrupt {
        /// What the read found, for the operator.
        cause: String,
    },
    /// The operating system refused the read, write, or rename.
    Io {
        /// Which step failed, and how.
        cause: String,
    },
}

impl fmt::Display for CasError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Conflict {
                ref record,
                expected,
                found,
            } => write!(
                formatter,
                "record {record} moved under the write: expected version {expected}, found {found}"
            ),
            Self::Corrupt { ref cause } => {
                write!(formatter, "the record store is unreadable: {cause}")
            }
            Self::Io { ref cause } => write!(formatter, "the record store I/O failed: {cause}"),
        }
    }
}

impl std::error::Error for CasError {}

/// One lost write, as the store records it.
///
/// A stamp, not a deadline: [`WallStamp`] tells an operator when the conflict
/// lost; the versions tell a writer what to do next. The two are kept apart by
/// type ([`crate::skew`]), because a history ordered by a clock that can jump
/// is not an ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConflictEntry {
    /// The record the write named.
    record: String,
    /// The version the write expected.
    expected: u64,
    /// The version the store held.
    found: u64,
    /// When the conflict was recorded, for the operator.
    stamped: WallStamp,
}

impl ConflictEntry {
    /// The record the write named.
    #[must_use]
    pub fn record(&self) -> &str {
        &self.record
    }

    /// The version the write expected.
    #[must_use]
    pub const fn expected(&self) -> u64 {
        self.expected
    }

    /// The version the store held.
    #[must_use]
    pub const fn found(&self) -> u64 {
        self.found
    }

    /// When the conflict was recorded, for the operator.
    #[must_use]
    pub const fn stamped(&self) -> WallStamp {
        self.stamped
    }
}

/// One versioned value the store holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Record {
    /// The current version, counting applied writes from [`NO_VERSION`].
    version: u64,
    /// The value the winning write left.
    value: String,
}

impl Record {
    /// The installed version, counting applied writes upward from [`NO_VERSION`].
    ///
    /// Every successful write installs exactly one more than the version it named, so this
    /// number also orders the writes that touched the record.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// The value the winning write left.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// The durable state: the records, the conflicts that lost against them, and
/// how many conflicts the bound discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StoreState {
    /// The records by name.
    records: HashMap<String, Record>,
    /// The most recent conflicts, oldest first, capped at [`MAX_CONFLICTS`].
    conflicts: VecDeque<ConflictEntry>,
    /// How many conflicts the cap evicted.
    evicted: u64,
}

impl StoreState {
    /// The state of a store nothing was written to.
    fn empty() -> Self {
        Self {
            records: HashMap::new(),
            conflicts: VecDeque::new(),
            evicted: 0,
        }
    }

    /// Every live record keyed by name; a name absent here was never written, never silently deleted.
    ///
    /// Cloned out rather than handed by reference at the store boundary, so callers hold
    /// evidence of what they observed instead of a handle into state that keeps moving.
    #[must_use]
    pub fn records(&self) -> &HashMap<String, Record> {
        &self.records
    }

    /// The retained conflicts, oldest first.
    #[must_use]
    pub fn conflicts(&self) -> &VecDeque<ConflictEntry> {
        &self.conflicts
    }

    /// How many conflicts the cap evicted.
    #[must_use]
    pub const fn evicted(&self) -> u64 {
        self.evicted
    }
}

/// A file-backed store of versioned shared records.
///
/// An applied write replaces the document whole; a lost one appends to the
/// conflict log beside it. Both happen under one in-process mutex. Cross-process
/// writers are outside this fence by construction (see the module docs); two processes sharing one path need the journal's
/// compare-and-append, not this store.
#[derive(Debug)]
pub struct RecordStore {
    /// The document; the conflict log is beside it.
    path: PathBuf,
    /// Serialises read-modify-write cycles in this process.
    ///
    /// Locked through the crate's one lock site
    /// (`crate::journal::owner::lock`), never held across `.await`: the
    /// critical section is synchronous file I/O, and an async writer awaits
    /// nothing while holding it.
    held: Mutex<Held>,
}

/// What the lock guards: the state, and what is known of its files.
#[derive(Debug)]
struct Held {
    /// The state every reported outcome is in.
    state: StoreState,
    /// Where the next attempt is written.
    disk: Disk,
}

impl RecordStore {
    /// Open the store at `path`, reading back whatever a previous holder left
    /// — records, conflicts, and the eviction count — or starting empty when
    /// the file does not exist. Opening changes nothing on disk.
    ///
    /// # Errors
    ///
    /// [`CasError::Corrupt`] when the file or its conflict log is present but is
    /// not this store's state; [`CasError::Io`] when the operating system refuses the read.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, CasError> {
        let path = path.into();
        let (state, disk) = Disk::open(&path)?;
        Ok(Self {
            path,
            held: Mutex::new(Held { state, disk }),
        })
    }

    /// The document this store persists to; its conflict log is beside it, under
    /// this name with `.lgwks-conflicts` added.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the current state: every record, every retained conflict, and the
    /// eviction count.
    ///
    /// A clone, because the caller gets evidence rather than a handle to edit
    /// what it believes it observed.
    #[must_use]
    pub fn state(&self) -> StoreState {
        lock(&self.held).state.clone()
    }

    /// Write `value` to `record` only when the store still holds `expected`.
    ///
    /// A first write names [`NO_VERSION`]: a record that was never written is
    /// at version zero, so an expected zero creates at version one and any
    /// other expectation against a missing record is a conflict that found
    /// zero. Every attempt is persisted before the outcome is reported — the
    /// returned version on success, the conflict entry on refusal — so a
    /// reopen answers what changed.
    ///
    /// # Errors
    ///
    /// [`CasError::Conflict`] naming `expected` and the version `found`, and
    /// recording the loss in the bounded conflict log; [`CasError::Io`] when
    /// the persist fails, in which case nothing was applied.
    pub fn write(&self, record: &str, expected: u64, value: &str) -> Result<u64, CasError> {
        let mut held = lock(&self.held);
        let Held {
            ref mut state,
            ref mut disk,
        } = *held;
        // The next state is applied in place and undone if it does not reach
        // the disk: a persist that fails must leave memory as the file has it,
        // or the live store reports a write (or a conflict) a reopen never
        // sees (`sim_cas_disk::a_failed_persist_applies_nothing`). In place
        // rather than on a copy, because a copy is every record per write.
        // A record never written is at version zero, which is what an
        // expected zero creates against.
        let found = match state.records.get(record) {
            Some(existing) => existing.version(),
            None => NO_VERSION,
        };
        if found != expected {
            let entry = ConflictEntry {
                record: record.to_owned(),
                expected,
                found,
                stamped: WallStamp::now(),
            };
            let evicted_before = state.evicted;
            state.conflicts.push_back(entry);
            let evicted = if state.conflicts.len() > MAX_CONFLICTS {
                state.evicted = state.evicted.saturating_add(1);
                state.conflicts.pop_front()
            } else {
                None
            };
            let pending = Pending {
                state: &mut *state,
                undo: Some(Undo::Conflict {
                    evicted,
                    evicted_before,
                }),
            };
            disk.write_conflict(&self.path, pending.state, pending.evicted())?;
            pending.keep();
            lgwks_std::trace::warn!(
                "cas store write: refusing the write to {record} that named version {expected} against version {found}"
            );
            return Err(CasError::Conflict {
                record: record.to_owned(),
                expected,
                found,
            });
        }
        let version = expected.saturating_add(1).max(1);
        let previous = state.records.insert(
            record.to_owned(),
            Record {
                version,
                value: value.to_owned(),
            },
        );
        let pending = Pending {
            state: &mut *state,
            undo: Some(Undo::Record { record, previous }),
        };
        disk.write_document(&self.path, pending.state)?;
        pending.keep();
        Ok(version)
    }
}

/// How to take back one in-place write that has not reached the disk.
enum Undo<'write> {
    /// A conflict entry was appended, evicting `evicted` past the bound.
    Conflict {
        /// The oldest entry the append evicted, if it evicted one.
        evicted: Option<ConflictEntry>,
        /// The eviction count before the append.
        evicted_before: u64,
    },
    /// `record` was written over `previous`, or created when there was none.
    Record {
        /// The record written.
        record: &'write str,
        /// What it held before, if it existed.
        previous: Option<Record>,
    },
}

/// A write applied in place and not yet on disk. Dropped before [`keep`], it
/// is taken back, so a persist that refuses (returned through `?`) or panics
/// (dropped while unwinding, before the lock guard poisons) leaves the state
/// as the file has it, without catching the panic.
///
/// [`keep`]: Pending::keep
struct Pending<'write> {
    /// The store state the write was applied to.
    state: &'write mut StoreState,
    /// The undo, until the write is kept.
    undo: Option<Undo<'write>>,
}

impl Pending<'_> {
    /// The conflict that the pending one pushed out of the ring, if it did.
    const fn evicted(&self) -> Option<&ConflictEntry> {
        match self.undo {
            Some(Undo::Conflict { ref evicted, .. }) => evicted.as_ref(),
            Some(Undo::Record { .. }) | None => None,
        }
    }

    /// The write reached the disk: keep it.
    fn keep(mut self) {
        self.undo = None;
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        match self.undo.take() {
            Some(Undo::Conflict {
                evicted,
                evicted_before,
            }) => {
                self.state.conflicts.pop_back();
                if let Some(oldest) = evicted {
                    self.state.conflicts.push_front(oldest);
                }
                self.state.evicted = evicted_before;
            }
            Some(Undo::Record {
                record,
                previous: Some(previous),
            }) => {
                self.state.records.insert(record.to_owned(), previous);
            }
            Some(Undo::Record {
                record,
                previous: None,
            }) => {
                self.state.records.remove(record);
            }
            None => {}
        }
    }
}

/// The input to one versioned write: which record, which version it was read
/// at, and what it should become.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CasInput {
    /// The record to write.
    record: String,
    /// The version the writer saw when it read the record.
    expected: u64,
    /// The value the record should hold if it has not moved.
    value: String,
}

impl CasInput {
    /// Name the record, the version it was read at, and its next value.
    #[must_use]
    pub fn new(record: impl Into<String>, expected: u64, value: impl Into<String>) -> Self {
        Self {
            record: record.into(),
            expected,
            value: value.into(),
        }
    }

    /// Which record the write names; the loser re-reads this name to retry against the new truth.
    #[must_use]
    pub fn record(&self) -> &str {
        &self.record
    }

    /// The version the writer saw when it read the record.
    #[must_use]
    pub const fn expected(&self) -> u64 {
        self.expected
    }

    /// The value the record should hold.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// The outcome of an applied versioned write.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CasOutput {
    /// The record that was written.
    record: String,
    /// The version the write installed.
    version: u64,
}

impl CasOutput {
    /// Which record the write installed the new version on, pairing the name with the installed version.
    #[must_use]
    pub fn record(&self) -> &str {
        &self.record
    }

    /// The version the write installed.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }
}

impl CasOutput {
    /// The outcome of a write that installed `version` on `record`; the adapter
    /// in [`crate::domain::cas`] reports it, so the store layer stays free of
    /// the verb that calls it.
    #[must_use]
    pub(crate) fn installed(record: &str, version: u64) -> Self {
        Self {
            record: record.to_owned(),
            version,
        }
    }
}

/// Read the store file back into state.
///
/// A corrupt file is [`CasError::Corrupt`], never an empty store: errors are
/// not absence, and a torn file read as empty would resurrect deleted records
/// at version zero.
fn decode(text: &str) -> Result<StoreState, CasError> {
    let value: lgwks_std::json::Value =
        lgwks_std::json::from_str(text).map_err(|error| CasError::Corrupt {
            cause: format!("not a record-store document: {error}"),
        })?;
    let object = value.as_object().ok_or_else(|| CasError::Corrupt {
        cause: "the top level is not an object".to_owned(),
    })?;
    if object.get("cas").and_then(lgwks_std::json::Value::as_str) != Some("lgwks-bot-cas/1") {
        lgwks_std::trace::warn!(
            "cas store decode: the file lacks the lgwks-bot-cas/1 document tag, refusing to read it as a record store"
        );
        return Err(CasError::Corrupt {
            cause: "missing or unknown document tag".to_owned(),
        });
    }
    let mut records = HashMap::new();
    if let Some(entries) = object
        .get("records")
        .and_then(lgwks_std::json::Value::as_object)
    {
        for (name, entry) in entries {
            let entry = entry.as_object().ok_or_else(|| CasError::Corrupt {
                cause: format!("record {name} is not an object"),
            })?;
            let version = entry
                .get("version")
                .and_then(lgwks_std::json::Value::as_u64)
                .filter(|version| *version > NO_VERSION)
                .ok_or_else(|| CasError::Corrupt {
                    cause: format!("record {name} has no positive version"),
                })?;
            let content = entry
                .get("value")
                .and_then(lgwks_std::json::Value::as_str)
                .ok_or_else(|| CasError::Corrupt {
                    cause: format!("record {name} has no string value"),
                })?;
            records.insert(
                name.to_owned(),
                Record {
                    version,
                    value: content.to_owned(),
                },
            );
        }
    }
    let mut conflicts = VecDeque::new();
    if let Some(entries) = object
        .get("conflicts")
        .and_then(lgwks_std::json::Value::as_array)
    {
        for entry in entries {
            let entry = entry.as_object().ok_or_else(|| CasError::Corrupt {
                cause: "a conflict entry is not an object".to_owned(),
            })?;
            let lect = |key: &str| {
                entry
                    .get(key)
                    .and_then(lgwks_std::json::Value::as_str)
                    .ok_or_else(|| CasError::Corrupt {
                        cause: format!("a conflict entry has no string {key}"),
                    })
                    .map(str::to_owned)
            };
            let digits = |key: &str| {
                entry
                    .get(key)
                    .and_then(lgwks_std::json::Value::as_u64)
                    .ok_or_else(|| CasError::Corrupt {
                        cause: format!("a conflict entry has no numeric {key}"),
                    })
            };
            conflicts.push_back(ConflictEntry {
                record: lect("record")?,
                expected: digits("expected")?,
                found: digits("found")?,
                stamped: decode_stamp(
                    entry
                        .get("stamped")
                        .and_then(lgwks_std::json::Value::as_str),
                ),
            });
        }
    }
    let evicted = object
        .get("evicted")
        .and_then(lgwks_std::json::Value::as_u64)
        .ok_or_else(|| CasError::Corrupt {
            cause: "the document has no eviction count".to_owned(),
        })?;
    Ok(StoreState {
        records,
        conflicts,
        evicted,
    })
}

/// Reads back the stamp a conflict lost at from its stored text.
///
/// Files predating canonical RFC 3339 — the old `Debug` rendering, the
/// `unstamp` fixture's fixed value, or a missing field — reopen at the epoch
/// rather than refusing the store.
fn decode_stamp(raw: Option<&str>) -> WallStamp {
    match raw {
        Some(text) => match lgwks_std::time::parse_rfc3339(text) {
            Ok(at) => WallStamp::at(at),
            Err(error) => {
                lgwks_std::trace::debug!(%error, "cas store decode: a conflict stamp is not RFC 3339, reopening it at the epoch");
                WallStamp::at(SystemTime::UNIX_EPOCH)
            }
        },
        None => WallStamp::at(SystemTime::UNIX_EPOCH),
    }
}

mod disk;
use disk::Disk;
mod file;
#[cfg(test)]
use file::{encode, stamp_text};
mod log;

#[cfg(test)]
mod tests;
