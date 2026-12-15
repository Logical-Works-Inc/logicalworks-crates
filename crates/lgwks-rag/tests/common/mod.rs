//! Fixtures shared by the rag simulations: a word-hash embedder, a scratch
//! directory with its own loopback Qdrant double, and an index over both.

pub(crate) mod qdrant;

use std::path::{Path, PathBuf};

use lgwks_rag::{Embedder, Engine, Index, RagError};
use qdrant::FakeQdrant;

/// Width of the fixture's vectors: wide enough that two distinct words of
/// these fixtures do not share a slot, so only the synonym table links words.
const SLOTS: usize = 4_096;

/// Test-only embedder: hashed bag of words over [`SLOTS`] dimensions, with a
/// tiny synonym table so a paraphrase shares a dimension with its original. It
/// stands in for the shipped `StaticEmbedder` only inside the tests, so the
/// fusion logic runs without a 129 MB model download.
pub(crate) struct WordHash {
    /// The id recorded in the index meta table.
    name: String,
}

impl WordHash {
    /// The fixture under `name`.
    pub(crate) fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
        }
    }
}

/// The canonical word a synonym maps to.
fn canonical(word: &str) -> &str {
    match word {
        "plane" | "airplane" | "flights" => "flight",
        "cook" | "cooking" | "recipe" | "recipes" => "food",
        other => other,
    }
}

impl Embedder for WordHash {
    fn id(&self) -> &str {
        &self.name
    }

    fn dim(&self) -> usize {
        SLOTS
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut vector = vec![0.0_f32; SLOTS];
                for raw in text.split(|ch: char| !ch.is_alphanumeric()) {
                    let word = raw.to_lowercase();
                    if word.is_empty() {
                        continue;
                    }
                    let digest = lgwks_std::hash::blake3(canonical(&word).as_bytes());
                    let [low, high, ..] = *digest.as_bytes();
                    let slot = usize::from(u16::from_le_bytes([low, high])).rem_euclid(SLOTS);
                    if let Some(cell) = vector.get_mut(slot) {
                        *cell += 1.0;
                    }
                }
                let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
                if norm > 0.0 {
                    vector.iter_mut().for_each(|value| *value /= norm);
                }
                vector
            })
            .collect())
    }
}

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

/// An index over `scratch` with the fixture embedder.
pub(crate) fn open(scratch: &Scratch) -> Result<Index<WordHash>, RagError> {
    Index::open(
        &scratch.dir.join("me.sqlite"),
        engine(scratch)?,
        WordHash::named("wordhash-v1"),
    )
}

/// A model error from an I/O failure while building a fixture.
pub(crate) fn io(error: std::io::Error) -> RagError {
    let boxed: Box<dyn std::error::Error + Send + Sync> = error.into();
    RagError::Model {
        cause: boxed.to_string(),
    }
}
