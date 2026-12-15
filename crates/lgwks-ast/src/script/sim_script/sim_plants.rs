//! The refusal families: a construct the language refuses, planted at a drawn
//! depth, is refused at its own token with the replacement in the message.

use proc_macro2::TokenTree;

use super::super::{Refusal, refuse};
use super::{Draw, INDENT, SCRIPT_BASE, Script, Trace, read, stream};

/// A construct the language refuses, as one line of a flow.
pub(super) struct Plant {
    /// The line, without its indentation.
    pub(super) line: &'static str,
    /// The text the refusal is spanned at: its first occurrence in `line`.
    at: &'static str,
    /// The part of the refusal that names what to write instead.
    says: &'static str,
}

/// How a planted value line starts; what follows it can be nested in brackets.
const LET: &str = "let planted = ";

/// Every defect class `refuse.rs` names, one line each.
pub(super) static PLANTS: [Plant; 16] = [
    // Spaced as `unwrap ()` on purpose: the parser reads tokens, so the space
    // is invisible to it, and the plant proves whitespace cannot step around
    // the refusal the way it steps around a text search.
    Plant {
        line: "let planted = items.first().unwrap ()",
        at: "unwrap",
        says: "unwrap()` ends the program",
    },
    Plant {
        line: "let planted = Option::expect(items.first(), \"x\")",
        at: "expect",
        says: "`.expect()` ends the program",
    },
    Plant {
        line: "let planted = panic!(\"stop\")",
        at: "panic",
        says: "`panic!` ends the program",
    },
    Plant {
        line: "let planted = todo!()",
        at: "todo",
        says: "`todo!` ends the program",
    },
    Plant {
        line: "let planted = items[3]",
        at: "[",
        says: "indexing ends the program",
    },
    Plant {
        line: concat!("let planted = site.load(\"/ho", "me/me/data\")"),
        at: concat!("\"/ho", "me"),
        says: "an absolute path from one machine",
    },
    Plant {
        line: "let planted = loop { break 1 }",
        at: "loop",
        says: "a loop with no bound can run forever",
    },
    Plant {
        line: "let planted = while ready { }",
        at: "while",
        says: "a loop with no bound can run forever",
    },
    Plant {
        line: "let planted = std::thread::spawn(work)",
        at: "spawn",
        says: "a spawned task has no owner",
    },
    Plant {
        line: "let planted = std::thread::sleep(pause)",
        at: "sleep",
        says: "`thread::sleep` stalls every sibling",
    },
    Plant {
        line: "let planted = std::process::exit(1)",
        at: "exit",
        says: "ending the process from a flow",
    },
    Plant {
        line: "let planted = std::mem::forget(items)",
        at: "forget",
        says: "`mem::forget` leaks",
    },
    Plant {
        line: "let planted = unsafe { site.raw() }",
        at: "unsafe",
        says: "a script never needs `unsafe`",
    },
    Plant {
        line: "let planted = executor::block_on(work)",
        at: "block_on",
        says: "`block_on` inside a flow stalls",
    },
    Plant {
        line: "let planted = channel::unbounded_channel()",
        at: "unbounded_channel",
        says: "an unbounded channel grows",
    },
    Plant {
        line: "use std::thread::sleep",
        at: "thread",
        says: "`use` of `thread` inside a flow",
    },
];

/// Brackets a refused construct can be nested in; none of them indexes.
const WRAPPERS: [(&str, &str); 4] = [("outer(", ")"), ("{ ", " }"), ("vec![", "]"), ("(", ")")];

/// How a refusal family broke.
#[derive(Debug)]
pub(super) enum PlantBroke {
    /// A draw, a render or a parse the family needs was refused.
    Drawn(String),
    /// A plant's line does not contain the text its refusal is spanned at.
    Unspanned {
        /// The plant's line.
        line: &'static str,
        /// The text it should contain.
        at: &'static str,
    },
    /// The draw named a plant the table does not hold.
    NoPlant(usize),
    /// The planted line has no start in the rendered script.
    NoStart(u64),
    /// The whole expansion accepted the planted line.
    Accepted {
        /// The seed that drew the script.
        seed: u64,
        /// The planted line.
        line: String,
        /// The script.
        source: String,
    },
    /// `refuse::check` accepted the planted line alone.
    CheckAccepted {
        /// The seed that drew the script.
        seed: u64,
        /// The planted line.
        line: String,
    },
    /// The refusal was spanned elsewhere, or did not name the replacement.
    Misspanned {
        /// The seed that drew the script.
        seed: u64,
        /// The replacement the refusal should name.
        says: String,
        /// The line and column it should be spanned at.
        expected: (usize, usize),
        /// The line and column it was spanned at.
        found: (usize, usize),
        /// The refusal's message.
        message: String,
        /// The text that was read.
        source: String,
    },
}

impl From<String> for PlantBroke {
    fn from(why: String) -> Self {
        Self::Drawn(why)
    }
}

impl From<PlantBroke> for String {
    fn from(broke: PlantBroke) -> Self {
        match broke {
            PlantBroke::Drawn(why) => why,
            PlantBroke::Unspanned { line, at } => format!("`{line}` does not contain `{at}`"),
            PlantBroke::NoPlant(which) => format!("no plant {which}"),
            PlantBroke::NoStart(seed) => format!("seed {seed:#x}: the planted line has no start"),
            PlantBroke::Accepted { seed, line, source } => {
                format!("seed {seed:#x}: `{line}` was accepted:\n{source}")
            }
            PlantBroke::CheckAccepted { seed, line } => {
                format!("seed {seed:#x}: refuse::check accepted `{line}` alone")
            }
            PlantBroke::Misspanned {
                seed,
                says,
                expected: (line, column),
                found: (at_line, at_column),
                message,
                source,
            } => format!(
                "seed {seed:#x}: expected `{says}` at {line}:{column}, the refusal was \
                 `{message}` at {at_line}:{at_column}:\n{source}"
            ),
        }
    }
}

/// The line to plant and the column its refusal is spanned at: `plant` as
/// written, or nested one to three brackets deep when `nest` is set.
fn planted_line(draw: &mut Draw, plant: &Plant, nest: bool) -> Result<(String, usize), PlantBroke> {
    let missing = || PlantBroke::Unspanned {
        line: plant.line,
        at: plant.at,
    };
    let Some(rest) = plant.line.strip_prefix(LET).filter(|_| nest) else {
        return Ok((
            plant.line.to_owned(),
            plant.line.find(plant.at).ok_or_else(missing)?,
        ));
    };
    let depth = draw.between(1, 3)?;
    let mut opening = String::new();
    let mut closing = Vec::with_capacity(depth);
    for _ in 0..depth {
        let &(open, close) = draw.pick(&WRAPPERS)?;
        opening.push_str(open);
        closing.push(close);
    }
    closing.reverse();
    let column = LET
        .len()
        .saturating_add(opening.len())
        .saturating_add(rest.find(plant.at).ok_or_else(missing)?);
    Ok((format!("{LET}{opening}{rest}{}", closing.concat()), column))
}

/// A refused construct planted at a drawn depth is refused at its own token,
/// with the replacement in the message, through the whole expansion and
/// through `refuse::check` on the line alone. Returns the trace and which
/// plants were drawn.
pub(super) fn planting(
    first: u64,
    count: u64,
    nest: bool,
) -> Result<(u64, Vec<usize>), PlantBroke> {
    let mut trace = Trace::default();
    let mut drawn = Vec::new();
    for offset in 0..count {
        let seed = SCRIPT_BASE.wrapping_add(first).wrapping_add(offset);
        let mut script = Script::drawn(seed)?;
        let points = script.openers();
        let under = *script.draw.pick(&points)?;
        let which = script.draw.index(PLANTS.len())?;
        let plant = PLANTS.get(which).ok_or(PlantBroke::NoPlant(which))?;
        if !drawn.contains(&which) {
            drawn.push(which);
        }
        let (line, offset_in_line) = planted_line(&mut script.draw, plant, nest)?;
        let depth = script.insert_under(under, line.clone())?;
        let (source, starts) = script.render();
        let line_number = *starts
            .get(under.saturating_add(1))
            .ok_or(PlantBroke::NoStart(seed))?;
        let column = depth.saturating_mul(INDENT).saturating_add(offset_in_line);
        let Err(error) = read(&source)? else {
            tracing::debug!(seed, "planting: the expansion accepted the planted line");
            return Err(PlantBroke::Accepted { seed, line, source });
        };
        spanned_at(seed, &error, (line_number, column), plant.says, &source)?;
        let alone: Vec<TokenTree> = stream(&line)?.into_iter().collect();
        let Err(direct) = refuse::check(&alone) else {
            tracing::debug!(seed, "planting: refuse::check accepted the line alone");
            return Err(PlantBroke::CheckAccepted { seed, line });
        };
        spanned_at(seed, &direct, (1, offset_in_line), plant.says, &line)?;
        trace.count(line_number);
        trace.count(column);
        trace.text(&error.to_string());
    }
    Ok((trace.0, drawn))
}

/// The refusal is spanned at `expected` and names the replacement.
fn spanned_at(
    seed: u64,
    error: &Refusal,
    expected: (usize, usize),
    says: &str,
    source: &str,
) -> Result<(), PlantBroke> {
    let start = error.span().start();
    let message = error.to_string();
    let found = (start.line, start.column);
    if found != expected || !message.contains(says) {
        tracing::debug!(seed, "spanned_at: the refusal is spanned elsewhere");
        return Err(PlantBroke::Misspanned {
            seed,
            says: says.to_owned(),
            expected,
            found,
            message,
            source: source.to_owned(),
        });
    }
    Ok(())
}

/// [`planting`] at the planted line's own depth.
pub(super) fn plant_family(first: u64, count: u64) -> Result<u64, PlantBroke> {
    planting(first, count, false).map(|(trace, _)| trace)
}

/// [`planting`] with the construct nested inside brackets.
pub(super) fn nested_plant_family(first: u64, count: u64) -> Result<u64, PlantBroke> {
    planting(first, count, true).map(|(trace, _)| trace)
}
