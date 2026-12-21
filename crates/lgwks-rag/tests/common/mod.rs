//! Shared scratch directories and loopback Qdrant for retrieval simulations.

pub(crate) mod qdrant;

use std::path::{Path, PathBuf};

use lgwks_rag::{Engine, RagError};
use qdrant::FakeQdrant;

/// A directory for one case and the Qdrant double its indexes share, both
/// gone when it drops, so a test leaves nothing in its `TMPDIR`
/// (logicalworks-crates INV-CI-RESIDUE-1) and no thread behind it.
pub(crate) struct Scratch {
    /// The directory.
    dir: PathBuf,
    /// The server every index opened over this scratch talks to.
    pub(crate) qdrant: FakeQdrant,
}

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.dir);
        // A second panic while one unwinds aborts the run and hides the first.
        if !std::thread::panicking() {
            assert!(
                matches!(removed, Ok(()))
                    || matches!(removed, Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
                "a test directory was not removed: {removed:?}"
            );
        }
    }
}

/// A fresh directory for one case, named by a random tag so no other run or
/// process can already hold it.
pub(crate) fn scratch(name: &str) -> Result<Scratch, RagError> {
    let tag = lgwks_std::random::bytes::<8>().map_err(|error| RagError::Store {
        cause: error.to_string(),
    })?;
    let tag = u64::from_le_bytes(tag);
    Ok(Scratch {
        dir: std::env::temp_dir().join(format!("lgwks-rag-sim-{tag:016x}-{name}")),
        qdrant: FakeQdrant::start().map_err(io)?,
    })
}

/// The engine for tenant `t` on `scratch`'s Qdrant double.
pub(crate) fn engine(scratch: &Scratch) -> Result<Engine, RagError> {
    Engine::qdrant(scratch.qdrant.url(), None, "t")
}

/// A model error from an I/O failure while building a fixture.
pub(crate) fn io(error: std::io::Error) -> RagError {
    let boxed: Box<dyn std::error::Error + Send + Sync> = error.into();
    RagError::Model {
        cause: boxed.to_string(),
    }
}
