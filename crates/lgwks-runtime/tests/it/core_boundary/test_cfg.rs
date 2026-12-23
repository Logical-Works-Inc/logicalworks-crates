//! The shipped view of a source file, for the layer scan (#1096).
//!
//! Which items are test code is `lgwks_ast::scan::test_only_spans`' answer
//! (#1100), and its own tests hold that rule. This file blanks those bytes and
//! the comments, newlines kept, so the code beside them on a line is still read.
//! A file the parser refuses is read whole: the scan reads more, never less.

use std::ops::Range;

use lgwks_ast::scan::test_only_spans;
use lgwks_ast::{Language, ParseError, try_parse};

use super::edges;
use super::layer_edges::upward_refusals;

/// The byte spans of one parsed file that are not shipped code.
struct Spans {
    /// Each test item, from its first attribute to the item's end.
    test: Vec<Range<usize>>,
    /// Each line or block comment, doc comments included.
    comments: Vec<Range<usize>>,
}

/// The test and comment spans of `text`, from the grammar's tree.
fn spans(text: &str) -> Result<Spans, ParseError> {
    let parsed = try_parse(text, Language::Rust)?;
    let test = test_only_spans(&parsed)
        .iter()
        .map(lgwks_ast::scan::TestSpan::bytes)
        .collect();
    let mut comments = Vec::new();
    let mut pending = vec![parsed.root()];
    while let Some(node) = pending.pop() {
        for child in node.children() {
            match child.kind().as_ref() {
                "line_comment" | "block_comment" => comments.push(child.range()),
                _ => pending.push(child),
            }
        }
    }
    Ok(Spans { test, comments })
}

/// One entry per line of `text`, as `str::lines` splits it: whether the line
/// holds test code. The grammar's refusal when `text` is not Rust.
pub(super) fn test_lines(text: &str) -> Result<Vec<bool>, ParseError> {
    let spans = spans(text)?;
    let newlines: Vec<usize> = text.match_indices('\n').map(|(at, _)| at).collect();
    let line_of = |byte: usize| newlines.partition_point(|newline| *newline < byte);
    let mut tested = vec![false; text.lines().count()];
    for span in &spans.test {
        let first = line_of(span.start);
        let last = line_of(span.end.saturating_sub(1));
        tested
            .iter_mut()
            .skip(first)
            .take(last.saturating_sub(first).saturating_add(1))
            .for_each(|line| *line = true);
    }
    Ok(tested)
}

/// `text` with every byte of `spans` but a newline turned to a space, so each
/// line keeps its number and the code beside a span on its line is still read.
fn blank(text: &str, spans: &Spans) -> String {
    let mut hidden = vec![false; text.len()];
    for span in spans.test.iter().chain(&spans.comments) {
        if let Some(bytes) = hidden.get_mut(span.clone()) {
            bytes.fill(true);
        }
    }
    text.char_indices()
        .map(|(at, ch)| {
            if ch != '\n' && hidden.get(at) == Some(&true) {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

/// How the scan reads one file.
pub(super) struct Reading {
    /// The file with test items and comments blanked, line for line; the whole
    /// file when the parser refused it.
    pub(super) shipped: String,
    /// The parser's refusal of the file, which the scan names as an edge.
    pub(super) refused: Option<ParseError>,
}

/// How the scan reads `text`.
pub(super) fn read(text: &str) -> Reading {
    match spans(text) {
        Ok(spans) => Reading {
            shipped: blank(text, &spans),
            refused: None,
        },
        Err(refusal) => Reading {
            shipped: text.to_owned(),
            refused: Some(refusal),
        },
    }
}

#[test]
/// The scan blanks bytes, not lines: shipped code on the same line as a test
/// item, after a `//` inside a string, or beside a comment is read, and a
/// commented-out import is not code.
fn shipped_code_beside_a_test_item_or_in_a_string_is_read() {
    let cases = [
        (
            "use crate::script::Scope; #[cfg(test)] mod tests {}\n",
            "rt/sync.rs:1: rt module names crate::script",
        ),
        (
            "#[cfg(test)] mod tests { use crate::task::Hidden; } use crate::script::Scope;\n",
            "rt/sync.rs:1: rt module names crate::script",
        ),
        (
            "const U: &str = \"//\"; use crate::script::Scope;\n",
            "rt/sync.rs:1: rt module names crate::script",
        ),
        (
            "/* use crate::script::Old; */ use crate::task::New;\n// use crate::script::Old;\n",
            "rt/sync.rs:1: rt module names crate::task",
        ),
        (
            "fn f() -> &'static str { \"é\" } #[cfg(test)] mod t { const C: char = 'ü'; }\nuse crate::task::Wide;\n",
            "rt/sync.rs:2: rt module names crate::task",
        ),
    ];
    for (text, refusal) in cases {
        assert_eq!(
            upward_refusals("rt/sync.rs", text),
            vec![String::from(refusal)],
            "{text}"
        );
    }
}

#[test]
/// A file the grammar refuses is named, and every line of it is read.
fn a_file_the_grammar_refuses_is_named_and_read_whole() {
    let truncated = "#[cfg(test)]\nmod tests {\n    use crate::script::Scope;\n";
    assert!(test_lines(truncated).is_err());
    assert_eq!(
        upward_refusals("rt/sync.rs", truncated),
        vec![String::from("rt/sync.rs:3: rt module names crate::script")],
    );
    let named = edges("rt/sync.rs", truncated);
    assert!(
        named
            .iter()
            .any(|edge| edge.starts_with("rt/sync.rs: the Rust grammar refused the file")),
        "the refusal is named: {named:?}"
    );
}
