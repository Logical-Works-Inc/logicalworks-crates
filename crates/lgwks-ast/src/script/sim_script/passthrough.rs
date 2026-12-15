//! The passthrough family (#389): the map of every drawn script lists as
//! passthrough exactly the lines the generator wrote as plain Rust.

use super::{SCRIPT_BASE, Script, Trace, accepted};

/// Whether a generated line says a word anywhere: `run`, `observe`, `act`,
/// `fetch`, `ask`, `send`, `give back` or `fail`. The block words are headers,
/// which `opens` marks.
fn says_a_word(text: &str) -> bool {
    text.split_whitespace().any(|token| {
        matches!(
            token,
            "run" | "observe" | "act" | "fetch" | "ask" | "send" | "give" | "fail"
        )
    })
}

/// A line with all whitespace removed: a group that runs onto the next lines
/// is written back with its line breaks, and the model wrote it with `\n`.
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Why the passthrough family failed.
#[derive(Debug)]
pub(super) enum PassthroughError {
    /// A draw, a render or a parse underneath the family failed.
    Family(String),
    /// The map listed other lines than the generator wrote as plain Rust.
    Mismatch {
        seed: u64,
        expected: Vec<(usize, String)>,
        read: Vec<(usize, String)>,
        source: String,
    },
    /// No script in the band wrote a plain Rust line.
    NothingPlain,
}

impl std::fmt::Display for PassthroughError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Family(ref message) => write!(out, "{message}"),
            Self::Mismatch {
                ref seed,
                ref expected,
                ref read,
                ref source,
            } => write!(
                out,
                "seed {seed:#x}: the generator wrote {expected:?} as plain Rust and the \
                 map lists {read:?}:\n{source}"
            ),
            Self::NothingPlain => write!(out, "no script in the band wrote a plain Rust line"),
        }
    }
}

impl std::error::Error for PassthroughError {}

impl From<String> for PassthroughError {
    fn from(message: String) -> Self {
        Self::Family(message)
    }
}

/// The map lists as passthrough exactly the lines the generator wrote as
/// plain Rust, each at its source line and as written, and no line that says
/// a word, at any depth (#389).
pub(super) fn passthrough_family(first: u64, count: u64) -> Result<u64, PassthroughError> {
    let mut trace = Trace::default();
    let mut seen = 0_usize;
    for offset in 0..count {
        let seed = SCRIPT_BASE.wrapping_add(first).wrapping_add(offset);
        let script = Script::drawn(seed)?;
        let (source, starts) = script.render();
        let expected: Vec<(usize, String)> = script
            .lines
            .iter()
            .zip(&starts)
            .filter(|&(src, _)| src.opens.is_none() && !says_a_word(&src.text))
            .map(|(src, &line)| (line, squeezed(&src.text)))
            .collect();
        let read: Vec<(usize, String)> = accepted(seed, &source)?
            .flows()
            .iter()
            .flat_map(|flow| flow.shape().passthrough())
            .map(|passed| (passed.line(), squeezed(passed.text())))
            .collect();
        if read != expected {
            let refusal = PassthroughError::Mismatch {
                seed,
                expected,
                read,
                source,
            };
            tracing::debug!(error = %refusal, "passthrough_family: returning an error to the caller");
            return Err(refusal);
        }
        seen = seen.saturating_add(read.len());
        for &(line, ref text) in &read {
            trace.count(line);
            trace.text(text);
        }
    }
    if seen == 0 {
        let refusal = PassthroughError::NothingPlain;
        tracing::debug!(error = %refusal, "passthrough_family: returning an error to the caller");
        return Err(refusal);
    }
    Ok(trace.0)
}
