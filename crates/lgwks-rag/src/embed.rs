//! Text to vectors: the [`Embedder`] seam and the shipped Model2Vec engine.
//!
//! Model2Vec inference, ported from `model2vec-rs` (MIT, Minish Lab): tokenize
//! without special tokens, cut to the first [`MAX_TOKENS`] ids, drop the
//! unknown token, average the embedding rows of the rest and L2-normalize when
//! the model's config asks. A static model has no attention layers, so one text
//! costs one table lookup per token on any CPU.

use std::path::{Path, PathBuf};
use std::time::Duration;

use lgwks_deps::storefront::tokenizers::Tokenizer;
use lgwks_std::json::Value;

use crate::RagError;
use crate::error::refuse;

/// The default model: Minish Lab's retrieval-tuned static model (MIT, MTEB
/// retrieval 35.06 per its model card). [`StaticEmbedder::load`] reads its
/// vector width from the weights, which [`Embedder::dim`] reports.
///
/// `static_embedder_runs_a_real_model2vec_layout` checks model-derived width
/// with a local model.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{DEFAULT_MODEL, StaticEmbedder};
/// # fn run(hub: &str) -> Result<(), lgwks_rag::RagError> {
/// // `hub`: the HTTPS base of a Hugging Face-layout model hub or mirror.
/// let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
/// # drop(embedder); Ok(()) }
/// ```
pub const DEFAULT_MODEL: &str = "minishlab/potion-retrieval-32M";

/// Token ids kept per text, the Model2Vec default `max_length`.
const MAX_TOKENS: usize = 512;

/// Characters read per text before tokenizing: 16 per kept token bounds the
/// tokenizer's work on a hostile megabyte line.
const MAX_TEXT_CHARS: usize = 8_192;

/// The largest model file accepted, 1 GiB.
const MAX_MODEL_BYTES: usize = 1_073_741_824;

/// The largest safetensors JSON header accepted, 16 MiB.
const MAX_HEADER_BYTES: usize = 16_777_216;

/// The three files a Model2Vec model directory holds.
const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

/// Turns text into fixed-length vectors that compare by dot product.
///
/// An index records [`Embedder::id`] and refuses to reopen under another, so
/// two models' vectors never mix in one file.
///
/// # Examples
///
/// ```
/// use lgwks_rag::{Embedder, RagError};
///
/// /// Two dimensions: one for a phrase, one for a single word.
/// struct Shape;
///
/// impl Embedder for Shape {
///     fn id(&self) -> &str {
///         "shape-v1"
///     }
///
///     fn dim(&self) -> usize {
///         2
///     }
///
///     fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
///         let shape = |text: &&str| if text.contains(' ') { vec![1.0, 0.0] } else { vec![0.0, 1.0] };
///         Ok(texts.iter().map(shape).collect())
///     }
/// }
///
/// assert_eq!(Shape.embed(&["one two", "one"])?, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
/// # Ok::<(), RagError>(())
/// ```
pub trait Embedder: Send + Sync {
    /// A stable name for this model's vector space.
    fn id(&self) -> &str;

    /// Length of every vector [`Embedder::embed`] returns.
    fn dim(&self) -> usize;

    /// One vector per text, in order.
    ///
    /// # Errors
    ///
    /// [`RagError::Model`] when the model cannot encode a text.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError>;
}

/// A Model2Vec static embedding model loaded from disk.
///
/// # Examples
///
/// ```no_run
/// use lgwks_rag::{Embedder, StaticEmbedder};
/// # fn run() -> Result<(), lgwks_rag::RagError> {
/// let embedder = StaticEmbedder::load("models/potion-retrieval-32M".as_ref())?;
/// let vectors = embedder.embed(&["flights to Lisbon"])?;
/// assert_eq!(vectors.first().map(Vec::len), Some(embedder.dim()));
/// # Ok(()) }
/// ```
pub struct StaticEmbedder {
    /// `model2vec:` and the first 16 hex digits of the weights' BLAKE3 digest.
    id: String,
    /// The model's subword tokenizer, padding and truncation off.
    tokenizer: Tokenizer,
    /// Row-major embedding table, `rows * dim` values.
    table: Vec<f32>,
    /// Width of one row.
    dim: usize,
    /// The unknown token's id, dropped before pooling.
    unk: Option<u32>,
    /// Whether the config asks for unit-length output.
    normalize: bool,
}

impl std::fmt::Debug for StaticEmbedder {
    /// Names the model and its shape, never the table.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StaticEmbedder")
            .field("id", &self.id)
            .field("dim", &self.dim)
            .field("values", &self.table.len())
            .finish_non_exhaustive()
    }
}

impl StaticEmbedder {
    /// Load the model in `dir`: `config.json`, `tokenizer.json` and
    /// `model.safetensors` holding one F32 `embeddings` tensor.
    ///
    /// # Errors
    ///
    /// [`RagError::Model`] when a file is missing, too large, or not that layout.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{Embedder, StaticEmbedder};
    /// # fn run() -> Result<(), lgwks_rag::RagError> {
    /// let embedder = StaticEmbedder::load("models/potion-retrieval-32M".as_ref())?;
    /// let vectors = embedder.embed(&["flights to Lisbon"])?;
    /// assert_eq!(vectors.first().map(Vec::len), Some(embedder.dim()));
    /// # Ok(()) }
    /// ```
    pub fn load(dir: &Path) -> Result<Self, RagError> {
        let config: Value = read_json(&dir.join("config.json"))?;
        // Model2Vec writes `normalize` in every config; a config without it
        // keeps the library's documented default, unit-length output.
        let normalize = match config.get("normalize") {
            None => true,
            Some(flag) => flag
                .as_bool()
                .ok_or_else(|| RagError::model("config `normalize` is not a boolean"))?,
        };
        let mut tokenizer =
            Tokenizer::from_file(dir.join("tokenizer.json")).map_err(RagError::model)?;
        tokenizer.with_truncation(None).map_err(RagError::model)?;
        tokenizer.with_padding(None);
        let unk = ["[UNK]", "<unk>"]
            .iter()
            .find_map(|token| tokenizer.token_to_id(token));
        let weights = read_bounded(&dir.join("model.safetensors"))?;
        let (table, dim) = parse_safetensors(&weights)?;
        let digest = lgwks_std::hash::blake3(&weights).to_hex();
        let short = digest
            .get(..16)
            .ok_or_else(|| RagError::model("digest is shorter than 16 hex digits"))?;
        Ok(Self {
            id: format!("model2vec:{short}"),
            tokenizer,
            table,
            dim,
            unk,
            normalize,
        })
    }

    /// Download `model` (an `owner/name` id) from the Hugging Face-layout hub
    /// at `hub` into `cache` once, then [`StaticEmbedder::load`] it. A file
    /// already present is not fetched. The hub is the caller's choice (the
    /// public hub, a mirror, or an internal artifact store) and must be HTTPS.
    ///
    /// # Errors
    ///
    /// [`RagError::Input`] for a malformed id or a hub that is not HTTPS,
    /// [`RagError::Fetch`] when a download fails, then whatever
    /// [`StaticEmbedder::load`] refuses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use lgwks_rag::{DEFAULT_MODEL, StaticEmbedder};
    /// # fn run(hub: &str) -> Result<(), lgwks_rag::RagError> {
    /// // `hub`: the HTTPS base of a Hugging Face-layout model hub or mirror.
    /// let embedder = StaticEmbedder::fetch(hub, DEFAULT_MODEL, "models".as_ref())?;
    /// # drop(embedder); Ok(()) }
    /// ```
    pub fn fetch(hub: &str, model: &str, cache: &Path) -> Result<Self, RagError> {
        let base = hub.trim_end_matches('/');
        let scheme_ok = base
            .get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
        // A bare "https://" trims to "https:", which already fails the scheme check.
        if !scheme_ok || base.contains(['@', '?', '#', ' ']) {
            return refuse(RagError::input(format!(
                "hub {hub:?} is not a plain https URL"
            )));
        }
        let dir = cache_dir_of(model, cache)?;
        std::fs::create_dir_all(&dir).map_err(RagError::fetch)?;
        let url = |file: &str| format!("{base}/{model}/resolve/main/{file}");
        for file in FILES {
            let target = dir.join(file);
            if !target.exists() {
                download(&url(file), &target)?;
            }
        }
        match Self::load(&dir) {
            Ok(loaded) => Ok(loaded),
            Err(error) => {
                // A file cut by a crash or an older writer: fetch each one
                // again, once, before giving up.
                lgwks_std::trace::warn!(%error, model, "cached model did not load; fetching it again");
                for file in FILES {
                    download(&url(file), &dir.join(file))?;
                }
                Self::load(&dir)
            }
        }
    }

    /// The pooled vector of one text.
    fn one(&self, text: &str) -> Result<Vec<f32>, RagError> {
        let cut: String = text.chars().take(MAX_TEXT_CHARS).collect();
        let encoding = self.tokenizer.encode(cut, false).map_err(RagError::model)?;
        let mut sum = vec![0.0_f32; self.dim];
        let mut count = 0_u16;
        for &id in encoding.get_ids().iter().take(MAX_TOKENS) {
            if Some(id) == self.unk {
                continue;
            }
            let start = usize::try_from(id)
                .map_err(RagError::model)?
                .checked_mul(self.dim)
                .ok_or_else(|| RagError::model("token row overflows"))?;
            let row = self
                .table
                .get(start..start.saturating_add(self.dim))
                .ok_or_else(|| RagError::model(format!("token {id} has no embedding row")))?;
            sum.iter_mut()
                .zip(row)
                .for_each(|(acc, value)| *acc += value);
            count = count.saturating_add(1);
        }
        if count > 0 {
            let scale = f32::from(count).recip();
            sum.iter_mut().for_each(|value| *value *= scale);
        }
        if self.normalize {
            unit(&mut sum);
        }
        Ok(sum)
    }
}

impl Embedder for StaticEmbedder {
    fn id(&self) -> &str {
        &self.id
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, RagError> {
        texts.iter().map(|text| self.one(text)).collect()
    }
}

/// Scale `vector` to unit length; the zero vector stays zero.
pub(crate) fn unit(vector: &mut [f32]) {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        let scale = norm.recip();
        vector.iter_mut().for_each(|value| *value *= scale);
    }
}

/// The cache directory of `model`, refusing an id that could leave `cache`.
pub(crate) fn cache_dir_of(model: &str, cache: &Path) -> Result<PathBuf, RagError> {
    let allowed = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    };
    match model.split_once('/') {
        Some((owner, name)) if allowed(owner) && allowed(name) => Ok(cache.join(owner).join(name)),
        Some(_) | None => Err(RagError::input(format!(
            "model id {model:?} is not owner/name in [A-Za-z0-9._-]"
        ))),
    }
}

/// Redirect hops a model download may follow.
const MAX_HOPS: u8 = 5;

/// Accept a download reply only when it is a 200 and every redirect hop and
/// the final target are https, so a downgrade can never swap the weights in
/// transit.
fn admit(url: &str, status: u16, chain: &[String], last: &str) -> Result<(), RagError> {
    let secure = |url: &str| {
        url.get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    };
    if !(chain.iter().all(|hop| secure(hop)) && secure(last)) {
        return refuse(RagError::fetch(format!(
            "{url} redirected off https; the download is refused"
        )));
    }
    if status != 200 {
        return refuse(RagError::fetch(format!("{url} answered {status}")));
    }
    Ok(())
}

/// Fetch `url` to `target` through a temporary file of its own, synced, then
/// renamed into place: two processes never share a temp file, and a crash
/// never leaves a half file under the final name.
fn download(url: &str, target: &Path) -> Result<(), RagError> {
    let options = lgwks_std::http::Options::default()
        .user_agent("lgwks_rag")
        .timeout(Duration::from_secs(30))
        .deadline(Duration::from_secs(900))
        .max_body_bytes(MAX_MODEL_BYTES)
        // A hub hands large files to its CDN by redirect, so a few hops are
        // followed; any hop off https is refused after the fact below.
        .redirect_policy(lgwks_std::http::RedirectPolicy::FollowAtMost(MAX_HOPS));
    let response = lgwks_std::http::get_with(url, &options).map_err(RagError::fetch)?;
    admit(
        url,
        response.status(),
        response.redirect_chain(),
        response.final_target(),
    )?;
    let tag = lgwks_std::random::bytes::<8>().map_err(RagError::fetch)?;
    let mut partial = target.as_os_str().to_owned();
    partial.push(format!(".{:016x}.partial", u64::from_le_bytes(tag)));
    let written = std::fs::File::create(&partial).and_then(|mut file| {
        std::io::Write::write_all(&mut file, response.body())?;
        file.sync_all()
    });
    let placed = written.and_then(|()| std::fs::rename(&partial, target));
    if let Err(error) = placed {
        if let Err(cleanup) = std::fs::remove_file(&partial) {
            lgwks_std::trace::warn!(%cleanup, "a partial download was left behind");
        }
        return refuse(RagError::fetch(error));
    }
    if let Some(parent) = target.parent() {
        std::fs::File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(RagError::fetch)?;
    }
    Ok(())
}

/// Read a file of at most [`MAX_MODEL_BYTES`].
fn read_bounded(path: &Path) -> Result<Vec<u8>, RagError> {
    let size = std::fs::metadata(path).map_err(RagError::model)?.len();
    let within = match usize::try_from(size) {
        Ok(bytes) => bytes <= MAX_MODEL_BYTES,
        Err(error) => return refuse(RagError::model(error)),
    };
    if !within {
        return refuse(RagError::model(format!("{} is over 1 GiB", path.display())));
    }
    std::fs::read(path).map_err(RagError::model)
}

/// Read and parse a JSON file of bounded size.
fn read_json(path: &Path) -> Result<Value, RagError> {
    lgwks_std::json::from_slice(&read_bounded(path)?).map_err(RagError::model)
}

/// One list of indices under `key` of a safetensors tensor entry.
fn indices(tensor: &Value, key: &str) -> Result<Vec<usize>, RagError> {
    tensor
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| RagError::model(format!("`{key}` is missing")))?
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(|number| usize::try_from(number).ok())
                .ok_or_else(|| RagError::model(format!("`{key}` holds a non-index")))
        })
        .collect()
}

/// The `embeddings` F32 tensor of a safetensors file: its values and width.
fn parse_safetensors(bytes: &[u8]) -> Result<(Vec<f32>, usize), RagError> {
    let (length, rest) = bytes
        .split_first_chunk::<8>()
        .ok_or_else(|| RagError::model("safetensors file is shorter than its length prefix"))?;
    let header_len = usize::try_from(u64::from_le_bytes(*length))
        .ok()
        .filter(|len| *len <= MAX_HEADER_BYTES && *len <= rest.len())
        .ok_or_else(|| RagError::model("safetensors header length is out of bounds"))?;
    let (header_bytes, data) = rest.split_at(header_len);
    let header: Value = lgwks_std::json::from_slice(header_bytes).map_err(RagError::model)?;
    let tensor = header
        .get("embeddings")
        .ok_or_else(|| RagError::model("no `embeddings` tensor"))?;
    if tensor.get("dtype").and_then(Value::as_str) != Some("F32") {
        return refuse(RagError::model("only F32 Model2Vec weights are supported"));
    }
    let shape = indices(tensor, "shape")?;
    let offsets = indices(tensor, "data_offsets")?;
    let (&[rows, dim], &[start, end]) = (shape.as_slice(), offsets.as_slice()) else {
        return refuse(RagError::model(
            "embeddings must be two-dimensional with two offsets",
        ));
    };
    if rows == 0 || dim == 0 {
        return refuse(RagError::model("the embedding table is empty"));
    }
    let expected = rows
        .checked_mul(dim)
        .and_then(|cells| cells.checked_mul(4))
        .ok_or_else(|| RagError::model("tensor size overflows"))?;
    let raw = data
        .get(start..end)
        .filter(|raw| raw.len() == expected)
        .ok_or_else(|| RagError::model("tensor offsets do not match its shape"))?;
    let table = le_floats(raw).ok_or_else(|| RagError::model("tensor is not whole floats"))?;
    Ok((table, dim))
}

/// Little-endian `f32`s from `raw`; `None` when it is not whole floats.
pub(crate) fn le_floats(raw: &[u8]) -> Option<Vec<f32>> {
    let (cells, rest) = raw.as_chunks::<4>();
    rest.is_empty()
        .then(|| cells.iter().map(|cell| f32::from_le_bytes(*cell)).collect())
}

#[cfg(test)]
mod tests {
    use super::{admit, unit};

    /// A downgrade at any hop is refused (RFC 9110 section 15.4 lets a
    /// redirect name any scheme, so the client must check each one), and so
    /// is any status but 200, before a byte is written.
    #[test]
    fn downloads_need_https_at_every_hop_and_a_200() {
        let hops = |list: &[&str]| list.iter().map(|hop| (*hop).to_owned()).collect::<Vec<_>>();
        let ok = |status: u16, chain: &[String], last: &str| {
            admit("https://hub.example/m", status, chain, last).is_ok()
        };
        assert!(ok(200, &[], "https://hub.example/m"), "no redirect");
        assert!(
            ok(
                200,
                &hops(&["https://hub.example/m"]),
                "HTTPS://cdn.example/m"
            ),
            "a hop to the CDN over https, any case"
        );
        assert!(
            !ok(
                200,
                &hops(&["http://hub.example/m"]),
                "https://cdn.example/m"
            ),
            "a plain-http hop is refused"
        );
        assert!(
            !ok(
                200,
                &hops(&["https://hub.example/m"]),
                "http://cdn.example/m"
            ),
            "a plain-http final target is refused"
        );
        assert!(!ok(200, &[], "https:/"), "a cut scheme is refused");
        for status in [204, 206, 301, 404, 500] {
            assert!(
                !ok(status, &[], "https://hub.example/m"),
                "{status} is refused"
            );
        }
    }

    /// Unit length for any nonzero vector; the zero vector (a text with no
    /// known token) stays zero rather than turning into NaN.
    #[test]
    fn unit_scales_and_leaves_zero_alone() {
        let mut zero = [0.0_f32; 4];
        unit(&mut zero);
        assert_eq!(zero, [0.0; 4], "no NaN from the zero vector");
        let mut right = [3.0_f32, 4.0];
        unit(&mut right);
        let close = |left: f32, want: f32| (left - want).abs() < 1e-6;
        assert!(
            matches!(right, [across, up] if close(across, 0.6) && close(up, 0.8)),
            "{right:?}"
        );
    }
}
