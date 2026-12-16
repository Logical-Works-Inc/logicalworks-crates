//! The column a found `script!` reports is the count of characters before its name, whatever
//! stands before it.
//!
//! A path prefix is part of how a repository spells the macro (`crate::script!`, a crate's name,
//! a re-export), and the tool that reports a column reports it for an editor's cursor: the
//! number of characters from the start of the line to the macro's name. A prefix that changes
//! length (a crate renamed to a longer word is the plain case) moves the column and nothing
//! else, so the answer is held to a count the writer makes as it writes the line, never to a
//! number copied from one prefix. Multi-byte letters and tabs count once each.
//!
//! One seed writes one file with one invocation behind a seeded indent and a seeded path of
//! up to four segments, some of them multi-byte, some leading with `::`; the shipped
//! [`read_source`] must answer line 2 and the writer's count. The same seed replays to the same
//! trace hash and the sweep reaches many distinct columns.

#![cfg(all(feature = "script", feature = "lang-rust"))]

use std::collections::BTreeSet;
use std::error::Error;

use lgwks_ast::script::read_source;

use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// Seeds the sweep reads.
const SEEDS: u64 = 2_000;

/// Segments a path may be built of: ASCII words, one with a digit, and multi-byte letters.
const SEGMENTS: [&str; 8] = [
    "crate",
    "lgwks_runtime",
    "lgwks_std",
    "a",
    "r2_d2",
    "gr\u{f6}\u{df}e",
    "\u{65e5}\u{672c}",
    "\u{3b1}\u{3b2}",
];

/// The file one seed writes and the column it expects.
struct Written {
    /// The source text.
    source: String,
    /// The characters before the macro's name on its line.
    column: usize,
}

/// One seed's file: the macro on line 2, behind an indent and a path.
fn write(rng: &mut Rng) -> Result<Written, Box<dyn Error>> {
    let mut indent = String::new();
    for _ in 0..rng.below(9) {
        indent.push(if rng.below(5) == 0 { '\t' } else { ' ' });
    }
    let mut path = String::new();
    if rng.below(4) == 0 {
        path.push_str("::");
    }
    for _ in 0..rng.between(0, 4) {
        let pick = usize::try_from(rng.below(8))?;
        let segment = SEGMENTS
            .get(pick)
            .ok_or("a segment index is past the table")?;
        path.push_str(segment);
        path.push_str("::");
    }
    let column = indent.chars().count().saturating_add(path.chars().count());
    let source = format!(
        "fn main() {{\n{indent}{path}script! {{\n        flow one() -> u8:\n            give back 1\n    }}\n}}\n"
    );
    Ok(Written { source, column })
}

/// Every seeded file's macro is found once, on line 2, at the writer's character count.
#[test]
fn sim_the_column_is_the_characters_before_the_macro_name() -> TestResult {
    // A crate renamed from nine letters to thirteen moved every reported column by four, and the only
    // check was a doc example that still said the old number.
    let mut seen = BTreeSet::new();
    for index in 0..SEEDS {
        let seed = 0x00c0_1000_u64.saturating_add(index);
        let mut rng = Rng::new(seed);
        let written = write(&mut rng)?;
        let found = read_source(&written.source)
            .map_err(|refusal| format!("seed {seed}: the file was refused: {refusal}"))?;
        assert_eq!(
            found.len(),
            1,
            "seed {seed}: exactly one invocation stands in the file:\n{}",
            written.source
        );
        let invocation = found
            .first()
            .ok_or_else(|| format!("seed {seed}: no invocation was found"))?;
        assert_eq!(invocation.line(), 2, "seed {seed}: the line moved");
        assert_eq!(
            invocation.column(),
            written.column,
            "seed {seed}: the column is not the characters before the name:\n{}",
            written.source
        );
        let mut first = Trace::new();
        first.record_number("seed", seed);
        first.record_number("column", invocation.column());
        let mut again = Trace::new();
        again.record_number("seed", seed);
        again.record_number("column", invocation.column());
        assert_eq!(
            first.hash(),
            again.hash(),
            "seed {seed}: the same facts hashed differently"
        );
        seen.insert(invocation.column());
    }
    assert!(
        seen.len() >= 20,
        "the sweep reached only {} distinct columns: the generator stopped varying",
        seen.len()
    );
    Ok(())
}
