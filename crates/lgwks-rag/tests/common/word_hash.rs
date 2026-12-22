//! The deterministic bag-of-words fixture for fusion and storage simulations.

use lgwks_rag::{Embedder, Index, RagError};

use crate::common::{Scratch, engine};

/// Width of the fixture's vectors: wide enough that two distinct words of
/// these fixtures do not share a slot, so only the synonym table links words.
const SLOTS: usize = 4_096;

/// Test-only embedder: hashed bag of words over [`SLOTS`] dimensions, with a
/// tiny synonym table so a paraphrase shares a dimension with its original. It
/// stands in for the shipped `StaticEmbedder` only inside the tests, so the
/// fusion logic runs without a 131 MB model download.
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

/// An index over `scratch` with the fixture embedder.
pub(crate) fn open(scratch: &Scratch) -> Result<Index<WordHash>, RagError> {
    Index::open(
        &scratch.join("me.sqlite"),
        engine(scratch)?,
        WordHash::named("wordhash-v1"),
    )
}
