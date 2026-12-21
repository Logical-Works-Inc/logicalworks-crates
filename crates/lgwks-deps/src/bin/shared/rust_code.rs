//! Telling Rust code from the comments and literals that can spell it.
//!
//! The std-first audit and the unwrap lane both have to ask whether a word is
//! code. This is the one lexer they ask: included by each binary through
//! `#[path]`, as the other files of this directory are.

/// Whether `ch` is space to Rust and a mark to `char::is_whitespace`: the two
/// direction marks (the Rust Reference, "Whitespace") and the byte-order mark,
/// which rustc drops from the front of a file.
fn is_silent_mark(ch: char) -> bool {
    matches!(ch, '\u{200e}' | '\u{200f}' | '\u{feff}')
}

/// Whether `ch` continues an identifier or word.
///
/// Past ASCII, Rust code outside a literal holds only identifiers, combining marks
/// included, and white space.
pub(crate) fn is_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ch == '_'
        || !(ch.is_ascii() || ch.is_whitespace() || is_silent_mark(ch))
}

/// The index of the first `needle` in `chars` at or after `from`.
fn find_sequence(chars: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from);
    }
    let last = chars.len().checked_sub(needle.len())?;
    (from..=last).find(|&at| chars.get(at..at.saturating_add(needle.len())) == Some(needle))
}

/// Blanks `start..end` of `out` to spaces, keeping newlines.
fn blank(out: &mut [char], start: usize, end: usize) {
    let stop = end.min(out.len());
    for slot in out.iter_mut().take(stop).skip(start) {
        if *slot != '\n' {
            *slot = ' ';
        }
    }
}

/// The index of the first `target` in `chars` at or after `from`, else `chars.len()`.
fn find_char_or_end(chars: &[char], target: char, from: usize) -> usize {
    match chars
        .iter()
        .skip(from)
        .position(|candidate| *candidate == target)
    {
        Some(offset) => from.saturating_add(offset),
        None => chars.len(),
    }
}

/// The end of a first line that starts with `#!` and is no inner attribute, which
/// rustc drops (the Rust Reference, "Shebang"), or 0.
fn shell_line_end(chars: &[char]) -> usize {
    let mark = usize::from(chars.first() == Some(&'\u{feff}'));
    let text = mark.saturating_add(2);
    if chars.get(mark..text) != Some(&['#', '!']) {
        return 0;
    }
    let mut index = text;
    while let Some(ch) = chars.get(index) {
        if ch.is_whitespace() || is_silent_mark(*ch) {
            index = index.saturating_add(1);
        } else if let Some(end) = comment_end(chars, index)
            && !is_doc_comment(chars, index)
        {
            index = end;
        } else {
            break;
        }
    }
    if chars.get(index) == Some(&'[') {
        0
    } else {
        find_char_or_end(chars, '\n', text)
    }
}

/// The index just past the comment that opens at `start`, if one does. A block
/// comment nests, and an unclosed one runs to the end.
fn comment_end(chars: &[char], start: usize) -> Option<usize> {
    let at = |index: usize| chars.get(index).copied();
    let pair = |index: usize| (at(index), at(index.saturating_add(1)));
    match pair(start) {
        (Some('/'), Some('/')) => Some(find_char_or_end(chars, '\n', start)),
        (Some('/'), Some('*')) => {
            let mut depth = 1_usize;
            let mut cursor = start.saturating_add(2);
            while cursor < chars.len() && depth > 0 {
                let step = match pair(cursor) {
                    (Some('/'), Some('*')) => {
                        depth = depth.saturating_add(1);
                        2
                    }
                    (Some('*'), Some('/')) => {
                        depth = depth.saturating_sub(1);
                        2
                    }
                    _ => 1,
                };
                cursor = cursor.saturating_add(step);
            }
            Some(cursor)
        }
        _ => None,
    }
}

/// Whether the comment at `start` is documentation, which rustc reads as an
/// attribute (the Rust Reference, "Comments").
fn is_doc_comment(chars: &[char], start: usize) -> bool {
    let at = |offset: usize| chars.get(start.saturating_add(offset)).copied();
    match (at(1), at(2), at(3)) {
        (Some(_), Some('!'), _) => true,
        (Some('/'), Some('/'), fourth) => fourth != Some('/'),
        (Some('*'), Some('*'), fourth) => !matches!(fourth, Some('*' | '/')),
        _ => false,
    }
}

/// The index just past the word at `start`, or `start` when there is none.
fn word_end(chars: &[char], start: usize) -> usize {
    let word = chars.iter().skip(start).take_while(|ch| is_word(**ch));
    start.saturating_add(word.count())
}

/// The index just past the name at `start`, whole: `r#name` is one name.
fn name_end(chars: &[char], start: usize) -> usize {
    let end = word_end(chars, start);
    let after_hash = end.saturating_add(1);
    if chars.get(start..end) == Some(&['r']) && chars.get(end) == Some(&'#') {
        let raw = word_end(chars, after_hash);
        if raw > after_hash {
            return raw;
        }
    }
    end
}

/// The index just past the raw string whose prefix is the whole word `start..end`,
/// if that is what it is: `r`, `br` or `cr`, any count of `#`, then a quote.
fn raw_string_end(chars: &[char], start: usize, end: usize) -> Option<usize> {
    let prefix = chars.get(start..end)?;
    if !matches!(*prefix, ['r'] | ['b' | 'c', 'r']) {
        return None;
    }
    let hashes = chars.iter().skip(end).take_while(|ch| **ch == '#').count();
    let quote_at = end.saturating_add(hashes);
    if chars.get(quote_at) != Some(&'"') {
        return None;
    }
    let mut closing = vec!['"'];
    closing.extend(std::iter::repeat_n('#', hashes));
    match find_sequence(chars, &closing, quote_at.saturating_add(1)) {
        Some(found) => Some(found.saturating_add(closing.len())),
        None => Some(chars.len()),
    }
}

/// The text with every comment and literal blanked, offsets preserved.
///
/// A `use` statement or a bare `name::` path can only be code, so the scan has to
/// tell code from a string or comment that happens to spell one. This is a lexer
/// for exactly the Rust forms that can hide code-like text: line and nested
/// block comments, string, byte-string and C-string literals with escapes, their raw
/// forms with any number of `#`, and character literals, which are told apart from
/// lifetimes by their closing quote. A name is read whole, so the end of one never
/// opens a literal. Every blanked character becomes a space and
/// every newline is kept, so an offset and a line number mean the same thing in
/// the result as in the file.
pub(crate) fn code_only(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = chars.clone();
    let length = chars.len();
    let mut index = shell_line_end(&chars);
    blank(&mut out, 0, index);
    while let Some(&ch) = chars.get(index) {
        let after = chars.get(index.saturating_add(1)).copied();
        if let Some(end) = comment_end(&chars, index) {
            blank(&mut out, index, end);
            index = end;
        } else if is_word(ch) {
            let end = word_end(&chars, index);
            index = match raw_string_end(&chars, index, end) {
                Some(closed) => {
                    blank(&mut out, end.saturating_sub(1), closed);
                    closed
                }
                None => name_end(&chars, index),
            };
        } else if ch == '"' {
            let mut cursor = index.saturating_add(1);
            while let Some(&inside) = chars.get(cursor)
                && inside != '"'
            {
                cursor = cursor.saturating_add(if inside == '\\' { 2 } else { 1 });
            }
            blank(&mut out, index, cursor.saturating_add(1));
            index = cursor.saturating_add(1);
        } else if ch == '\'' {
            if after == Some('\\') {
                let from = if chars.get(index.saturating_add(2)) == Some(&'\'') {
                    index.saturating_add(3)
                } else {
                    index.saturating_add(2)
                };
                let end = match chars
                    .iter()
                    .skip(from)
                    .position(|candidate| *candidate == '\'')
                {
                    Some(offset) => from.saturating_add(offset).saturating_add(1),
                    None => length,
                };
                blank(&mut out, index, end);
                index = end;
            } else if chars.get(index.saturating_add(2)) == Some(&'\'') && after != Some('\n') {
                blank(&mut out, index, index.saturating_add(3));
                index = index.saturating_add(3);
            } else {
                index = name_end(&chars, index.saturating_add(1));
            }
        } else {
            if is_silent_mark(ch) {
                blank(&mut out, index, index.saturating_add(1));
            }
            index = index.saturating_add(1);
        }
    }
    out.into_iter().collect()
}

/// Whether an attribute's text gates its item on `test`: `cfg(test)`, or a
/// `cfg(all(..))` with `test` among its top-level arguments. `cfg(not(test))`
/// and `cfg(any(test, ..))` compile in a shipped build, so they gate nothing.
pub(crate) fn gates_on_test(body: &str) -> bool {
    let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact == "cfg(test)" {
        return true;
    }
    let Some(inner) = compact
        .strip_prefix("cfg(all(")
        .and_then(|rest| rest.strip_suffix("))"))
    else {
        return false;
    };
    let mut depth = 0_usize;
    let mut argument = String::new();
    for ch in inner.chars().chain(std::iter::once(',')) {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch == ',' && depth == 0 {
            if argument == "test" {
                return true;
            }
            argument.clear();
        } else {
            argument.push(ch);
        }
    }
    false
}

/// One `#[..]` or `#![..]` attribute of a blanked source.
pub(crate) struct Attribute {
    /// Whether it is an inner attribute, `#![..]`.
    pub(crate) inner: bool,
    /// The index of its `#`.
    pub(crate) start: usize,
    /// The text between the brackets.
    pub(crate) body: String,
    /// The index just past its closing `]`.
    pub(crate) end: usize,
}

/// Every attribute of `chars`, which must already be `code_only` text.
pub(crate) fn attributes(chars: &[char]) -> Vec<Attribute> {
    let mut found = Vec::new();
    for (start, ch) in chars.iter().enumerate() {
        if *ch != '#' {
            continue;
        }
        let past_space = |from: usize| {
            let gap = chars.iter().skip(from).take_while(|ch| ch.is_whitespace());
            from.saturating_add(gap.count())
        };
        let first = past_space(start.saturating_add(1));
        let inner = chars.get(first) == Some(&'!');
        let open = if inner {
            past_space(first.saturating_add(1))
        } else {
            first
        };
        if chars.get(open) != Some(&'[') {
            continue;
        }
        let mut depth = 0_usize;
        let mut close = None;
        for (index, bracket) in chars.iter().enumerate().skip(open) {
            match *bracket {
                '[' => depth = depth.saturating_add(1),
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            break;
        };
        let body = chars
            .iter()
            .take(close)
            .skip(open.saturating_add(1))
            .collect();
        found.push(Attribute {
            inner,
            start,
            body,
            end: close.saturating_add(1),
        });
    }
    found
}

/// The index just past the item that starts at `from`: its braces, or the `;`
/// outside any parentheses and brackets (`fn f(a: [u8; 4]);` ends at the last one).
pub(crate) fn item_end(chars: &[char], from: usize) -> usize {
    let mut nesting = 0_usize;
    let mut braces = 0_usize;
    for (index, ch) in chars.iter().enumerate().skip(from) {
        match *ch {
            '(' | '[' => nesting = nesting.saturating_add(1),
            ')' | ']' => nesting = nesting.saturating_sub(1),
            ';' if nesting == 0 && braces == 0 => return index.saturating_add(1),
            '{' if nesting == 0 => braces = braces.saturating_add(1),
            '}' if nesting == 0 => {
                braces = braces.saturating_sub(1);
                if braces == 0 {
                    return index.saturating_add(1);
                }
            }
            _ => {}
        }
    }
    chars.len()
}

#[cfg(test)]
mod tests {
    use super::code_only;

    /// The Rust Reference, "Raw C string literals": `cr`, any count of `#`, a quoted body.
    #[test]
    fn raw_strings_are_blanked_after_every_prefix() {
        for prefix in ["", "b", "c"] {
            for count in 0..3 {
                let hashes = "#".repeat(count);
                let body = if count == 0 {
                    "unsafe { }\n"
                } else {
                    "unsafe { } \" \n"
                };
                let literal = format!("r{hashes}\"{body}\"{hashes}");
                let blanked: String = literal
                    .chars()
                    .map(|ch| if ch == '\n' { '\n' } else { ' ' })
                    .collect();
                for (before, after) in [("", ""), ("let value = ", ";\nfn real_case() {}\n")] {
                    assert_eq!(
                        code_only(&format!("{before}{prefix}{literal}{after}")),
                        format!("{before}{prefix}{blanked}{after}"),
                        "{prefix}{literal:?} is a literal, and the code around it stays"
                    );
                }
            }
        }
    }

    #[test]
    fn a_word_ending_in_a_raw_prefix_is_an_identifier() {
        for word in ["mycr", "mybr", "myr", "αcr", "αbr", "_cr"] {
            assert_eq!(
                code_only(&format!("{word}#\"unsafe\"#; real_case();\n")),
                format!("{word}#        #; real_case();\n"),
                "{word} is a word, so only the plain string after it is blanked"
            );
        }
    }

    #[test]
    fn an_escaped_quote_does_not_end_a_c_string() {
        assert_eq!(
            code_only("c\"a \\\" unsafe\"; real_case();"),
            format!("c{}; real_case();", " ".repeat(13)),
            "the literal ends at its unescaped quote"
        );
    }
}
