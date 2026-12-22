//! The snapshot beside the store: the folded index and the length it accounts for.
//!
//! An open loads this file and drains only what was appended after the length
//! it names, so its cost is bounded by live history rather than by every run
//! the store ever held. The store file stays the truth and the snapshot only
//! the shortcut: a missing or damaged snapshot falls back to the full replay
//! it replaces, because every frame the snapshot folds is still on the disk
//! behind it.

use std::collections::BTreeMap;
use std::path::Path;

use lgwks_std::json::{Deserialize, Serialize};

use super::{
    HEADER_LEN, Index, RunEntry, SNAPSHOT_FILE, SNAPSHOT_FORMAT, StoredPolicy, TenantStoreError,
};
use crate::journal::frame::SaturatingFrom;

/// The snapshot as it is held: the folded maps, the file length they account
/// for, and the chain head the next frame follows.
#[derive(Debug, Clone)]
pub(super) struct Snapshot {
    /// Per tenant: the immutable policy.
    pub(super) policies: BTreeMap<String, StoredPolicy>,
    /// Per run id: the run and its lanes.
    pub(super) runs: BTreeMap<String, RunEntry>,
    /// Per tenant, per consumer: how far that consumer has read.
    pub(super) cursors: BTreeMap<String, BTreeMap<String, u64>>,
    /// How many frames the maps fold.
    pub(super) frames: u64,
    /// The file length every folded frame accounts for.
    pub(super) committed: u64,
    /// The chain head the next frame follows, as raw bytes.
    pub(super) tail: [u8; 32],
}

/// The snapshot file's shape as JSON: the format it was written in beside the
/// values it carries, so a file from a build that means something else by
/// them is refused rather than misread.
#[derive(Serialize, Deserialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct SnapshotFile {
    /// The snapshot format this file was written in.
    format: u8,
    /// The file length the maps account for.
    committed: u64,
    /// How many frames the maps fold.
    frames: u64,
    /// The chain head the next frame follows, as raw bytes.
    tail: Vec<u8>,
    /// Per tenant: the immutable policy.
    policies: BTreeMap<String, StoredPolicy>,
    /// Per run id: the run and its lanes.
    runs: BTreeMap<String, RunEntry>,
    /// Per tenant, per consumer: how far that consumer has read.
    cursors: BTreeMap<String, BTreeMap<String, u64>>,
}

/// [`SnapshotFile`] over borrowed maps, for the write: the same fields in the
/// same order, so it encodes to the same bytes without copying every run the
/// store holds under the exclusive lock.
#[derive(Serialize)]
#[serde(crate = "lgwks_std::json::serde")]
struct SnapshotFileRef<'index> {
    /// The snapshot format this file is written in.
    format: u8,
    /// The file length the maps account for.
    committed: u64,
    /// How many frames the maps fold.
    frames: u64,
    /// The chain head the next frame follows, as raw bytes.
    tail: &'index [u8],
    /// Per tenant: the immutable policy.
    policies: &'index BTreeMap<String, StoredPolicy>,
    /// Per run id: the run and its lanes.
    runs: &'index BTreeMap<String, RunEntry>,
    /// Per tenant, per consumer: how far that consumer has read.
    cursors: &'index BTreeMap<String, BTreeMap<String, u64>>,
}

impl<'index> SnapshotFileRef<'index> {
    /// The file the `index` implies, borrowed from it.
    fn of(index: &'index Index) -> Self {
        Self {
            format: SNAPSHOT_FORMAT,
            committed: index.committed,
            frames: index.frames,
            tail: index.tail.as_bytes(),
            policies: &index.policies,
            runs: &index.runs,
            cursors: &index.cursors,
        }
    }
}

/// Read the snapshot beside the store in `dir`, or `None` where there is no
/// usable one.
///
/// A missing file is no snapshot yet — the first opens of a store, and every
/// open of one written before snapshots existed. A damaged file is the same
/// answer, not a refusal: the frames it would have folded are still on the
/// disk behind it, so falling back to the full replay loses time and nothing
/// else. What is refused is only what the device itself refuses, because a
/// device that cannot be read cannot be replayed either.
pub(super) fn read(dir: &Path) -> Result<Option<Snapshot>, TenantStoreError> {
    let path = dir.join(SNAPSHOT_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => {
            lgwks_std::trace::warn!(
                path = %path.display(),
                %cause,
                "tenant_store: snapshot unreadable; falling back to the full replay"
            );
            return Err(TenantStoreError::storage(cause));
        }
    };
    let stored: SnapshotFile = match crate::json::from_slice(&bytes) {
        Ok(stored) => stored,
        Err(error) => {
            lgwks_std::trace::warn!(
                path = %path.display(),
                %error,
                "tenant_store: snapshot damaged; falling back to the full replay"
            );
            return Ok(None);
        }
    };
    if stored.format != SNAPSHOT_FORMAT {
        lgwks_std::trace::warn!(
            path = %path.display(),
            found = stored.format,
            "tenant_store: foreign snapshot format; falling back to the full replay"
        );
        return Ok(None);
    }
    let tail: [u8; 32] = match stored.tail.as_slice().try_into() {
        Ok(tail) => tail,
        Err(_) => {
            lgwks_std::trace::warn!(
                path = %path.display(),
                "tenant_store: snapshot head is not 32 bytes; falling back to the full replay"
            );
            return Ok(None);
        }
    };
    if stored.committed < u64::saturating_from(HEADER_LEN) {
        lgwks_std::trace::warn!(
            path = %path.display(),
            committed = stored.committed,
            "tenant_store: snapshot shorter than a header; falling back to the full replay"
        );
        return Ok(None);
    }
    Ok(Some(Snapshot {
        policies: stored.policies,
        runs: stored.runs,
        cursors: stored.cursors,
        frames: stored.frames,
        committed: stored.committed,
        tail,
    }))
}

/// Write the snapshot the `index` implies, beside the store in `dir`.
///
/// Written to a temporary file, synced, then renamed, so a crash leaves the
/// previous snapshot or none, never a torn one
/// (`sim_tenant_cursor_saboteur_a_damaged_snapshot_costs_no_place`). A torn one
/// would only cost the next open its shortcut, but a shortcut that cannot be
/// trusted is not one, and the rename is what keeps it trustworthy. The write
/// is synced before the rename is, so the renamed file names bytes the device
/// already holds.
///
/// Serializing these maps is infallible in practice — string keys, no floats,
/// no borrowed halves — so the one error arm below names the codec through
/// the device refusal rather than inventing a variant for it, and the store
/// file it snapshots stays the truth either way.
pub(super) fn write(dir: &Path, index: &Index) -> Result<(), TenantStoreError> {
    let bytes = crate::json::to_vec(&SnapshotFileRef::of(index)).map_err(|cause| {
        lgwks_std::trace::warn!(
            %cause,
            "tenant_store: snapshot unarchivable; the store file stays the truth"
        );
        TenantStoreError::storage(std::io::Error::other(cause))
    })?;
    crate::durable::replace_durably(&dir.join(SNAPSHOT_FILE), &bytes)
        .map_err(TenantStoreError::storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenant_store::{LaneEntry, StoredClose};

    /// The crate's test idiom: `Result` and `?`, real values in every assert.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An index with every map populated, so each borrowed field is encoded.
    fn populated() -> Index {
        let mut index = Index {
            policies: BTreeMap::new(),
            runs: BTreeMap::new(),
            cursors: BTreeMap::new(),
            frames: 7,
            committed: 4096,
            tail: super::super::Digest::from_bytes([9; 32]),
        };
        index.policies.insert(
            "acme".to_owned(),
            StoredPolicy {
                gates_json: "[\"fmt\"]".to_owned(),
                hardness: 2,
                created_at: "t-1".to_owned(),
            },
        );
        index.runs.insert(
            "run-1".to_owned(),
            RunEntry {
                tenant: "acme".to_owned(),
                repo: "repo".to_owned(),
                host: "host".to_owned(),
                coordinator_pid: 42,
                coordinator_lock: "lock".to_owned(),
                started_at: "t-2".to_owned(),
                close: Some(StoredClose::finished("t-3", "pass", "rec", "seal")),
                lanes: vec![LaneEntry {
                    id: "only".to_owned(),
                    state: "ended".to_owned(),
                    outcome: Some("ok".to_owned()),
                    detail: None,
                    tail: Some(vec![1, 2, 3]),
                }],
            },
        );
        index
            .cursors
            .entry("acme".to_owned())
            .or_default()
            .insert("reader".to_owned(), 3);
        index
    }

    #[test]
    fn the_borrowed_write_encodes_the_owned_file_byte_for_byte() -> TestResult {
        let index = populated();
        let owned = SnapshotFile {
            format: SNAPSHOT_FORMAT,
            committed: index.committed,
            frames: index.frames,
            tail: index.tail.as_bytes().to_vec(),
            policies: index.policies.clone(),
            runs: index.runs.clone(),
            cursors: index.cursors.clone(),
        };
        let borrowed = crate::json::to_vec(&SnapshotFileRef::of(&index))?;
        assert_eq!(
            String::from_utf8(borrowed.clone())?,
            String::from_utf8(crate::json::to_vec(&owned)?)?,
            "the snapshot bytes must not depend on whether the maps are borrowed"
        );
        let read: SnapshotFile = crate::json::from_slice(&borrowed)?;
        assert_eq!(
            read.tail,
            vec![9; 32],
            "the head must read back as 32 bytes"
        );
        assert_eq!(read.runs.len(), 1, "the run must read back");
        Ok(())
    }
}
