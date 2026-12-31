//! The bot's door to the one durable whole-document replace (#910, #1141).
//!
//! The replace and its directory sync live in `lgwks_std::fs` (INV-FS-REPLACE-1),
//! so every estate store writes a document the same way: the body synced before
//! the rename, the directory after it. `cas` and the `tenant_store` snapshot
//! reach it through here, on `io::Result`; the journal's seal calls
//! `lgwks_std::fs::sync_parent` itself, so no feature set leaves a door unused.

use std::io;
use std::path::Path;

/// Replace `path` with `bytes`, so that a crash or a power loss leaves the old
/// document or the new one, never a prefix and never neither.
///
/// The error is `lgwks_std::fs::ReplaceError` carried inside an `io::Error` of
/// the device's own kind, so it names the step and what the directory holds.
pub(crate) fn replace_durably(path: &Path, bytes: &[u8]) -> io::Result<()> {
    lgwks_std::fs::replace(path, bytes).map_err(io::Error::from)
}

/// The one file lock: journals and the tenant store hold it under `wire`, the
/// scratch sweep under `process`.
#[cfg(any(feature = "wire", all(unix, feature = "process")))]
pub(crate) mod locked;
#[cfg(test)]
mod sim_durable;
