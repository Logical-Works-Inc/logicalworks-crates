//! Fixtures shared by the rag simulations: a word-hash embedder, a scratch
//! directory, an index over it, and a tiny Model2Vec layout on disk.

use std::path::{Path, PathBuf};

use lgwks_rag::{Embedder, Index, RagError};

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

/// A directory for one case, removed when it drops, so a test leaves
/// nothing in its `TMPDIR` (logicalworks-crates INV-CI-RESIDUE-1).
pub(crate) struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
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
    Ok(Scratch(
        std::env::temp_dir().join(format!("lgwks-rag-sim-{tag:016x}-{name}")),
    ))
}

/// An index over `dir` with the fixture embedder.
pub(crate) fn open(dir: &Path) -> Result<Index<WordHash>, RagError> {
    Index::open(&dir.join("me.sqlite"), WordHash::named("wordhash-v1"))
}

/// A model error from an I/O failure while building a fixture.
pub(crate) fn io(error: std::io::Error) -> RagError {
    let boxed: Box<dyn std::error::Error + Send + Sync> = error.into();
    RagError::Model {
        cause: boxed.to_string(),
    }
}

/// Write a Model2Vec layout into `dir`: a WordLevel tokenizer (`[UNK]`,
/// `hello`, `world`, then `[CLS]` and `[SEP]`) with the BERT post-processor
/// the real potion tokenizer carries, a 5x2 F32 table whose first three rows
/// are `rows` and whose special rows are loud (5, -5) and (-7, 3), and a
/// config with `normalize` on.
pub(crate) fn tiny_model(dir: &Path, rows: [f32; 6]) -> Result<(), RagError> {
    let data: Vec<u8> = rows
        .iter()
        .chain(&[5.0, -5.0, -7.0, 3.0])
        .flat_map(|value| value.to_le_bytes())
        .collect();
    model_files(dir, "[5,2]", &data)
}

/// The tiny model's tokenizer and config, with an F32 table of `shape`
/// (JSON, e.g. `[5,2]`) holding `data`, in `dir`.
pub(crate) fn model_files(dir: &Path, shape: &str, data: &[u8]) -> Result<(), RagError> {
    std::fs::create_dir_all(dir).map_err(io)?;
    let tokenizer = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
        "normalizer":{"type":"Lowercase"},"pre_tokenizer":{"type":"Whitespace"},
        "post_processor":{"type":"BertProcessing","sep":["[SEP]",4],"cls":["[CLS]",3]},
        "decoder":null,"model":{"type":"WordLevel",
        "vocab":{"[UNK]":0,"hello":1,"world":2,"[CLS]":3,"[SEP]":4},"unk_token":"[UNK]"}}"#;
    let header = format!(
        r#"{{"embeddings":{{"dtype":"F32","shape":{shape},"data_offsets":[0,{}]}}}}"#,
        data.len()
    );
    let length = u64::try_from(header.len()).map_err(|error| RagError::Model {
        cause: error.to_string(),
    })?;
    let mut file = length.to_le_bytes().to_vec();
    file.extend_from_slice(header.as_bytes());
    file.extend_from_slice(data);
    std::fs::write(dir.join("tokenizer.json"), tokenizer).map_err(io)?;
    std::fs::write(dir.join("model.safetensors"), &file).map_err(io)?;
    std::fs::write(
        dir.join("config.json"),
        r#"{"model_type":"model2vec","normalize":true}"#,
    )
    .map_err(io)
}
