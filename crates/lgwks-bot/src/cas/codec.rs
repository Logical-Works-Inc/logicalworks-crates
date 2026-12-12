//! The record store's file, `lgwks-bot-cas/1`: read back when the store
//! opens, and written durably before a write is acknowledged.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::time::SystemTime;

use super::{CasError, ConflictEntry, NO_VERSION, Record, StoreState};
use crate::skew::WallStamp;

/// Read the store file back into state.
///
/// A corrupt file is [`CasError::Corrupt`], never an empty store: errors are
/// not absence, and a torn file read as empty would resurrect deleted records
/// at version zero.
pub(super) fn decode(text: &str) -> Result<StoreState, CasError> {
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
pub(super) fn persist(path: &Path, state: &StoreState) -> Result<(), CasError> {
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
pub(super) fn encode(state: &StoreState) -> Result<String, lgwks_std::json::Error> {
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
