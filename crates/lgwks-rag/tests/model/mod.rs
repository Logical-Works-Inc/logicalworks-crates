//! A tiny Model2Vec layout on disk, for the simulations that load a model.

use std::path::Path;

use lgwks_rag::RagError;

use crate::common::io;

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
