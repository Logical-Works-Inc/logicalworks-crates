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

/// How the passthrough family broke.
#[derive(Debug)]
pub(super) enum PassthroughBroke {
    /// A draw, a render or a parse the family needs was refused.
    Drawn(String),
    /// The map lists other lines than the generator wrote as plain Rust.
    Listed {
        /// The seed that drew the script.
        seed: u64,
        /// The plain Rust lines the generator wrote.
        expected: Vec<(usize, String)>,
        /// The passthrough lines the map lists.
        read: Vec<(usize, String)>,
        /// The script.
        source: String,
    },
    /// No script in the band wrote a plain Rust line.
    NoPlainLine,
}

impl From<String> for PassthroughBroke {
    fn from(why: String) -> Self {
        Self::Drawn(why)
    }
}

impl From<PassthroughBroke> for String {
    fn from(broke: PassthroughBroke) -> Self {
        match broke {
            PassthroughBroke::Drawn(why) => why,
            PassthroughBroke::Listed {
                seed,
                expected,
                read,
                source,
            } => format!(
                "seed {seed:#x}: the generator wrote {expected:?} as plain Rust and the map lists {read:?}:\n{source}"
            ),
            PassthroughBroke::NoPlainLine => {
                "no script in the band wrote a plain Rust line".to_owned()
            }
        }
    }
}

/// The map lists as passthrough exactly the lines the generator wrote as
/// plain Rust, each at its source line and as written, and no line that says
/// a word, at any depth (#389).
pub(super) fn passthrough_family(first: u64, count: u64) -> Result<u64, PassthroughBroke> {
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
            tracing::debug!(seed, "passthrough_family: the map lists other lines");
            return Err(PassthroughBroke::Listed {
                seed,
                expected,
                read,
                source,
            });
        }
        seen = seen.saturating_add(read.len());
        for &(line, ref text) in &read {
            trace.count(line);
            trace.text(text);
        }
    }
    if seen == 0 {
        tracing::debug!("passthrough_family: no plain Rust line was drawn");
        return Err(PassthroughBroke::NoPlainLine);
    }
    Ok(trace.0)
}
