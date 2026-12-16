//! The CAS store file's encoding: the state written as sorted, pretty JSON.

use std::time::SystemTime;

use super::{Record, StoreState};

/// A conflict's stamp as the file holds it: canonical RFC 3339, so a reopen
/// reads back the instant the conflict lost rather than evidence that one
/// existed.
///
/// A stamp outside the RFC 3339 range (a clock before 1970 or past 9999) is
/// an encode error, so the persist refuses and the store keeps its last
/// state rather than writing an instant the clock never said.
pub(super) fn stamp_text(at: SystemTime) -> Result<String, lgwks_std::json::Error> {
    use lgwks_std::json::serde::ser::Error as _;
    lgwks_std::time::format::to_rfc3339(at).map_err(|error| {
        lgwks_std::trace::debug!(%error, "cas encode: a stamp outside the RFC 3339 range");
        lgwks_std::json::Error::custom(format!("conflict stamp: {error}"))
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
    let conflicts = state
        .conflicts
        .iter()
        .map(|entry| {
            Ok(ConflictLine {
                expected: entry.expected,
                found: entry.found,
                record: &entry.record,
                stamped: stamp_text(entry.stamped.get())?,
            })
        })
        .collect::<Result<Vec<_>, lgwks_std::json::Error>>()?;
    lgwks_std::json::to_string_pretty(&StoreDocument {
        cas: "lgwks-runtime-cas/1",
        conflicts,
        evicted: state.evicted,
        records: SortedRecords(records),
    })
}

/// The store file as JSON, borrowed from the state it encodes. Fields in
/// ascending key order, which is the order the file has always held them in.
#[derive(lgwks_std::json::Serialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct StoreDocument<'state> {
    /// The document tag the store's decode requires.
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
    /// When the conflict was recorded, as canonical RFC 3339.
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
