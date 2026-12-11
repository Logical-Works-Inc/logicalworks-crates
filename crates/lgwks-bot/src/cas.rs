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
//! The store is a file, and every attempt — applied or refused — is recorded
//! in it before the outcome is reported: the file holds the records and a
//! bounded log of the conflicts that lost against them. Reopening the store
//! reads both back, so "what changed" is answerable after a restart, and a
//! conflict is never a silent drop. The write path is atomic-rename
//! (temp file plus rename into place), which is the protocol
//! [`crate::stability`] recognises: a reader never observes a half-written
//! store.
//!
//! # Bounds
//!
//! The conflict log is ring-bounded at [`MAX_CONFLICTS`](crate::cas::MAX_CONFLICTS): a hot record under
//! contention must not grow the file without limit, and the eviction count
//! says how much history the bound discarded. The store serialises whole-file
//! state under one in-process mutex; cross-process writers are **not**
//! fenced here — that fence is the journal's compare-and-append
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

/// How many lost-write conflicts the store file retains.
///
/// A bound, not a refusal: beyond it the oldest conflict is evicted and
/// [`StoreState::evicted`] counts it, so a hot record under contention cannot
/// grow the file without limit and the count says how much history the bound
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
    /// The store file could not be read back: torn, truncated, or written by
    /// something that is not this store.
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

/// One lost write, as the store file records it.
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
/// The whole state is rewritten atomically (temp file plus rename) under one
/// in-process mutex, so every thread in this process observes complete states
/// and a crash between states leaves the previous complete file behind — never
/// a torn one. Cross-process writers are outside this fence by construction
/// (see the module docs); two processes sharing one path need the journal's
/// compare-and-append, not this store.
#[derive(Debug)]
pub struct RecordStore {
    /// The file the state lives in.
    path: PathBuf,
    /// Serialises read-modify-write cycles in this process.
    ///
    /// Locked through the crate's one lock site
    /// (`crate::journal::owner::lock`), never held across `.await`: the
    /// critical section is synchronous file I/O, and an async writer awaits
    /// nothing while holding it.
    state: Mutex<StoreState>,
}

impl RecordStore {
    /// Open the store at `path`, reading back whatever a previous holder left
    /// — records, conflicts, and the eviction count — or starting empty when
    /// the file does not exist.
    ///
    /// # Errors
    ///
    /// [`CasError::Corrupt`] when the file is present but is not this store's
    /// state; [`CasError::Io`] when the operating system refuses the read.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, CasError> {
        let path = path.into();
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => decode(&text)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoreState {
                records: HashMap::new(),
                conflicts: VecDeque::new(),
                evicted: 0,
            },
            Err(error) => {
                lgwks_std::trace::warn!(
                    "cas store open: the file at {} cannot be read, refusing to start: {error}",
                    path.display()
                );
                return Err(CasError::Io {
                    cause: format!("reading {}: {error}", path.display()),
                });
            }
        };
        Ok(Self {
            path,
            state: Mutex::new(state),
        })
    }

    /// The file this store persists to.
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
        lock(&self.state).clone()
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
        let mut state = lock(&self.state);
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
                state: &mut state,
                undo: Some(Undo::Conflict {
                    evicted,
                    evicted_before,
                }),
            };
            persist(&self.path, pending.state)?;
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
            state: &mut state,
            undo: Some(Undo::Record { record, previous }),
        };
        persist(&self.path, pending.state)?;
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
                // A stamp is evidence, not a deadline: the reopened history
                // does not need the instant, only that there was one.
                stamped: WallStamp::at(SystemTime::UNIX_EPOCH),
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

/// Persist `state` durably before the write is acknowledged.
///
/// The atomic-rename protocol [`crate::stability`] recognises, with the bytes
/// and the directory synced around the rename (`durable::replace_durably`): a
/// reader either sees the previous complete state or the next one, a power loss
/// cannot keep the rename and lose the bytes, and a failure leaves the previous
/// state in place with the error reported rather than an outcome the store
/// never recorded (#910 defect 8).
fn persist(path: &Path, state: &StoreState) -> Result<(), CasError> {
    let text = encode(state).map_err(|error| CasError::Io {
        cause: format!("encoding {}: {error}", path.display()),
    })?;
    crate::durable::replace_durably(path, text.as_bytes()).map_err(|error| CasError::Io {
        cause: format!("persisting {}: {error}", path.display()),
    })
}

/// The store file's text for `state`, pretty-printed.
///
/// Encoded straight from the state rather than through a `Value` tree, with
/// every object's keys in ascending order — the order the tree wrote them in —
/// so the file is the same bytes for the same state either way.
fn encode(state: &StoreState) -> Result<String, lgwks_std::json::Error> {
    // Sorted, so the persisted file is stable for the same state: iterating
    // the map directly would write records in hash order and two identical
    // states could persist as different bytes.
    let mut records: Vec<(&String, &Record)> = state.records.iter().collect();
    records.sort_unstable_by(|left, right| left.0.cmp(right.0));
    lgwks_std::json::to_string_pretty(&StoreDocument {
        cas: "lgwks-bot-cas/1",
        conflicts: state
            .conflicts
            .iter()
            .map(|entry| ConflictLine {
                expected: entry.expected,
                found: entry.found,
                record: &entry.record,
                stamped: format!("{:?}", entry.stamped.get()),
            })
            .collect(),
        evicted: state.evicted,
        records: SortedRecords(records),
    })
}

/// The store file as JSON, borrowed from the state it encodes. Fields in
/// ascending key order, which is the order the file has always held them in.
#[derive(lgwks_std::json::Serialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct StoreDocument<'state> {
    /// The document tag [`decode`] requires.
    cas: &'static str,
    /// The retained conflicts, oldest first.
    conflicts: Vec<ConflictLine<'state>>,
    /// How many conflicts the cap evicted.
    evicted: u64,
    /// The records, by name in ascending order.
    records: SortedRecords<'state>,
}

/// One retained conflict as the file holds it, keys in ascending order.
#[derive(lgwks_std::json::Serialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct ConflictLine<'state> {
    /// The version the write expected.
    expected: u64,
    /// The version the store held.
    found: u64,
    /// The record the write named.
    record: &'state str,
    /// When the conflict was recorded, as its `Debug` form.
    stamped: String,
}

/// One record as the file holds it, keys in ascending order.
#[derive(lgwks_std::json::Serialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct RecordLine<'state> {
    /// The value the winning write left.
    value: &'state str,
    /// The installed version.
    version: u64,
}

/// The records, already sorted by name, written as one JSON object.
struct SortedRecords<'state>(Vec<(&'state String, &'state Record)>);

impl lgwks_std::json::Serialize for SortedRecords<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: lgwks_std::json::serde::Serializer,
    {
        serializer.collect_map(self.0.iter().map(|&(name, record)| {
            (
                name,
                RecordLine {
                    value: &record.value,
                    version: record.version,
                },
            )
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The crate's test idiom: `Result` and `?`, real values in every assert.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A store on a temp file this test owns, removed on the way out.
    ///
    /// The file is the point: the unit tests below run against the persisted
    /// form, not a memory image, so a reopen reads what a crash would leave.
    /// Named by nanos plus a counter, never by a process id: the OS reuses
    /// ids, and a reused one must not make two tests share a store.
    fn scratch(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, Ordering::Relaxed);
        let nanos = match SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
            Ok(since) => since.as_nanos(),
            Err(before) => before.duration().as_nanos(),
        };
        let mut path = std::env::temp_dir();
        path.push(format!("lgwks-bot-cas-test-{name}-{nanos}-{unique}.json"));
        remove(&path);
        path
    }

    /// Remove a scratch file, saying so when it was already gone.
    fn remove(path: &Path) {
        if let Err(error) = std::fs::remove_file(path) {
            lgwks_std::trace::debug!(%error, "cas test: the scratch file was not there");
        }
    }

    #[test]
    fn a_first_write_names_zero_and_installs_one() -> TestResult {
        let path = scratch("first");
        let store = RecordStore::open(&path)?;
        let version = store.write("record", NO_VERSION, "one")?;
        assert_eq!(version, 1, "a first write installs version one");
        assert_eq!(
            store.state().records()["record"].value(),
            "one",
            "the winning value is what the write left"
        );
        remove(&path);
        Ok(())
    }

    #[test]
    fn a_late_write_is_a_typed_conflict_and_leaves_the_winner() -> TestResult {
        let path = scratch("late");
        let store = RecordStore::open(&path)?;
        store.write("record", NO_VERSION, "winner")?;
        let Err(CasError::Conflict {
            expected, found, ..
        }) = store.write("record", NO_VERSION, "loser")
        else {
            return Err("a write against a moved record must conflict".into());
        };
        assert_eq!(expected, 0, "the conflict names the version the write saw");
        assert_eq!(found, 1, "the conflict names the version the store holds");
        assert_eq!(
            store.state().records()["record"].value(),
            "winner",
            "a conflicted write changes nothing"
        );
        remove(&path);
        Ok(())
    }

    /// The file as the `Value` tree wrote it before the state was encoded
    /// directly: the bytes the direct encoding must keep.
    fn tree_encoding(state: &StoreState) -> Result<String, lgwks_std::json::Error> {
        let mut records = lgwks_std::json::Map::new();
        let mut entries: Vec<_> = state.records.iter().collect();
        entries.sort_by(|left, right| left.0.cmp(right.0));
        for (name, record) in entries {
            records.insert(
                name.clone(),
                lgwks_std::json::json!({"version": record.version, "value": record.value}),
            );
        }
        let conflicts: Vec<lgwks_std::json::Value> = state
            .conflicts
            .iter()
            .map(|entry| {
                lgwks_std::json::json!({
                    "record": entry.record,
                    "expected": entry.expected,
                    "found": entry.found,
                    "stamped": format!("{:?}", entry.stamped.get()),
                })
            })
            .collect();
        let document = lgwks_std::json::json!({
            "cas": "lgwks-bot-cas/1",
            "records": lgwks_std::json::Value::Object(records),
            "conflicts": conflicts,
            "evicted": state.evicted,
        });
        lgwks_std::json::to_string_pretty(&document)
    }

    #[test]
    fn the_direct_encoding_writes_the_tree_bytes() -> TestResult {
        let empty = StoreState {
            records: HashMap::new(),
            conflicts: VecDeque::new(),
            evicted: 0,
        };
        assert_eq!(encode(&empty)?, tree_encoding(&empty)?, "an empty store");
        let mut state = empty;
        for (name, version) in [
            ("b", 2),
            ("a\"q\u{1}", 1),
            ("ab", 7),
            ("B", u64::MAX),
            ("é", 3),
        ] {
            state.records.insert(
                name.to_owned(),
                Record {
                    version,
                    value: format!("{name} \\ \n value"),
                },
            );
        }
        for found in 0..3_u64 {
            state.conflicts.push_back(ConflictEntry {
                record: format!("r{found}"),
                expected: found.saturating_add(1),
                found,
                stamped: WallStamp::now(),
            });
        }
        state.evicted = 9;
        assert_eq!(encode(&state)?, tree_encoding(&state)?, "a populated store");
        Ok(())
    }

    /// A conflict that evicts the oldest entry and then cannot persist leaves
    /// the log and the eviction count as they were, and a write that cannot
    /// persist leaves the record it would have replaced.
    #[test]
    fn a_failed_persist_restores_an_eviction_and_a_replaced_record() -> TestResult {
        let path = scratch("restore");
        let store = RecordStore::open(&path)?;
        store.write("record", NO_VERSION, "winner")?;
        for _ in 0..=MAX_CONFLICTS {
            if store.write("record", NO_VERSION, "loser").is_ok() {
                return Err("a stale write must conflict".into());
            }
        }
        let before = store.state();
        assert_eq!(before.evicted(), 1, "the log must be past its cap");
        remove(&path);
        let unwritable = std::env::temp_dir().join("lgwks-bot-cas-test-missing-dir-restore");
        let blocked = RecordStore {
            path: unwritable.join("store.json"),
            state: Mutex::new(before.clone()),
        };
        assert!(
            matches!(
                blocked.write("record", NO_VERSION, "loser"),
                Err(CasError::Io { .. })
            ),
            "a conflict with no directory to persist into is an I/O refusal"
        );
        assert_eq!(
            blocked.state(),
            before,
            "a failed conflict persist evicts nothing"
        );
        assert!(
            matches!(blocked.write("record", 1, "next"), Err(CasError::Io { .. })),
            "a write with no directory to persist into is an I/O refusal"
        );
        assert_eq!(blocked.state(), before, "a failed write replaces nothing");
        assert!(
            matches!(
                blocked.write("fresh", NO_VERSION, "new"),
                Err(CasError::Io { .. })
            ),
            "a create with no directory to persist into is an I/O refusal"
        );
        assert_eq!(blocked.state(), before, "a failed create installs nothing");
        Ok(())
    }
}
