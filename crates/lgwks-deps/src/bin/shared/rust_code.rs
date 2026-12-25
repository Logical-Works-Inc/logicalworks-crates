//! Telling Rust code from the comments and literals that can spell it.
//!
//! The std-first audit and the unwrap lane both have to ask whether a word is
//! code. This is the one lexer they ask: included by each binary through
//! `#[path]`, as the other files of this directory are.

use std::fmt;

/// Whether `ch` continues an identifier or word.
pub(crate) fn is_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || (!ch.is_ascii() && ch.is_alphanumeric())
}

/// Adds `hidden` to `out` as spaces, keeping its newlines.
fn blank(out: &mut String, hidden: &[char]) {
    out.extend(hidden.iter().map(|ch| if *ch == '\n' { '\n' } else { ' ' }));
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

/// A comment or literal nothing closes: rustc refuses the file, and a scan of what is
/// left would judge code it never saw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Unclosed {
    /// The 1-based line it opens on.
    line: usize,
}

impl fmt::Display for Unclosed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "line {}: a comment or literal that is not closed",
            self.line
        )
    }
}

impl std::error::Error for Unclosed {}

/// The index just past the word at `from`, or `from` when there is none.
fn word_end(chars: &[char], from: usize) -> usize {
    let mut end = from;
    while chars.get(end).is_some_and(|ch| is_word(*ch)) {
        end = end.saturating_add(1);
    }
    end
}

/// The index just past the name at `from`; `r#name` is one name.
fn name_end(chars: &[char], from: usize) -> usize {
    let end = word_end(chars, from);
    if chars.get(from..end) != Some(&['r']) || chars.get(end) != Some(&'#') {
        return end;
    }
    let after_hash = end.saturating_add(1);
    let raw = word_end(chars, after_hash);
    if raw > after_hash { raw } else { end }
}

/// The index just past the block comment at `from`, which may nest others.
fn block_comment_end(chars: &[char], from: usize) -> Option<usize> {
    let mut depth = 1_usize;
    let mut cursor = from.saturating_add(2);
    while depth > 0 {
        let pair = (
            *chars.get(cursor)?,
            chars.get(cursor.saturating_add(1)).copied(),
        );
        let step = match pair {
            ('/', Some('*')) => {
                depth = depth.saturating_add(1);
                2
            }
            ('*', Some('/')) => {
                depth = depth.saturating_sub(1);
                2
            }
            _ => 1,
        };
        cursor = cursor.saturating_add(step);
    }
    Some(cursor)
}

/// The index just past the escaped literal whose opening `quote` is at `from`.
fn quoted_end(chars: &[char], from: usize, quote: char) -> Option<usize> {
    let mut cursor = from.saturating_add(1);
    loop {
        match *chars.get(cursor)? {
            '\\' => cursor = cursor.saturating_add(2),
            ch if ch == quote => return Some(cursor.saturating_add(1)),
            _ => cursor = cursor.saturating_add(1),
        }
    }
}

/// The index just past the raw string whose text starts at `from` and closes with a
/// quote and `hashes` hashes.
fn raw_end(chars: &[char], from: usize, hashes: usize) -> Option<usize> {
    let mut cursor = from;
    loop {
        let after = find_char_or_end(chars, '"', cursor).saturating_add(1);
        let end = after.saturating_add(hashes);
        if chars.get(after..end)?.iter().all(|ch| *ch == '#') {
            return Some(end);
        }
        cursor = after;
    }
}

/// What the token at some index is.
enum Token {
    /// Code, up to this index.
    Code(usize),
    /// A comment or a literal, its prefix included, up to this index.
    Hidden(usize),
}

/// The token that starts with the word at `at`: a literal's prefix (`b`, `c`, `r`,
/// `br`, `cr`), a raw name, or the word alone. The word is read whole, so the end of a
/// longer name is never taken for a prefix.
fn word_token(chars: &[char], at: usize) -> Option<Token> {
    let end = word_end(chars, at);
    let hashes = match *chars.get(at..end)? {
        ['b' | 'c'] if chars.get(end) == Some(&'"') => {
            return quoted_end(chars, end, '"').map(Token::Hidden);
        }
        ['b'] if chars.get(end) == Some(&'\'') => {
            return quoted_end(chars, end, '\'').map(Token::Hidden);
        }
        ['r'] | ['b' | 'c', 'r'] => chars.iter().skip(end).take_while(|ch| **ch == '#').count(),
        _ => return Some(Token::Code(end)),
    };
    let quote_at = end.saturating_add(hashes);
    if chars.get(quote_at) != Some(&'"') {
        return Some(Token::Code(name_end(chars, at)));
    }
    raw_end(chars, quote_at.saturating_add(1), hashes).map(Token::Hidden)
}

/// The token at `at`, or none when it is a comment or literal that nothing closes.
fn token(chars: &[char], at: usize) -> Option<Token> {
    let next = chars.get(at.saturating_add(1)).copied();
    match (*chars.get(at)?, next) {
        ('/', Some('/')) => Some(Token::Hidden(find_char_or_end(chars, '\n', at))),
        ('/', Some('*')) => block_comment_end(chars, at).map(Token::Hidden),
        ('"', _) => quoted_end(chars, at, '"').map(Token::Hidden),
        ('\'', Some('\\')) => quoted_end(chars, at, '\'').map(Token::Hidden),
        ('\'', _) if chars.get(at.saturating_add(2)) == Some(&'\'') => {
            Some(Token::Hidden(at.saturating_add(3)))
        }
        // A lifetime is read with its name, so `'r` before a `"` is no raw string.
        ('\'', _) => Some(Token::Code(name_end(chars, at.saturating_add(1)))),
        (ch, _) if is_word(ch) => word_token(chars, at),
        _ => Some(Token::Code(at.saturating_add(1))),
    }
}

/// Whether rustc's lexer calls `ch` whitespace: Unicode's `Pattern_White_Space`.
const fn is_rust_space(ch: char) -> bool {
    matches!(
        ch,
        '\t'..='\r' | ' ' | '\u{85}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
    )
}

/// The index of the line end of a first line that is a shell's (`#!/usr/bin/env`), or 0.
///
/// It is rustc's `strip_shebang`: past whitespace and comments that document nothing, a
/// `[` makes the `#!` an attribute's, and anything else makes the line a shell's.
fn shell_line_end(chars: &[char]) -> usize {
    let start = usize::from(chars.first() == Some(&'\u{feff}'));
    let after = start.saturating_add(2);
    if chars.get(start..after) != Some(&['#', '!']) {
        return 0;
    }
    let mut cursor = after;
    while let Some(&ch) = chars.get(cursor) {
        let ahead = |offset: usize| chars.get(cursor.saturating_add(offset)).copied();
        cursor = match (ch, ahead(1), ahead(2)) {
            ('[', _, _) => return 0,
            ('/', Some('/' | '*'), Some('!')) => break,
            ('/', Some('/'), Some('/')) if ahead(3) != Some('/') => break,
            ('/', Some('*'), Some('*')) if !matches!(ahead(3), Some('*' | '/')) => break,
            ('/', Some('/'), _) => find_char_or_end(chars, '\n', cursor),
            ('/', Some('*'), _) => match block_comment_end(chars, cursor) {
                Some(end) => end,
                None => break,
            },
            _ if is_rust_space(ch) => cursor.saturating_add(1),
            _ => break,
        };
    }
    find_char_or_end(chars, '\n', after)
}

/// The text with every comment and literal blanked, offsets preserved.
///
/// A `use` statement or a bare `name::` path can only be code, so the scan has to
/// tell code from a string or comment that happens to spell one. This is a lexer
/// for exactly the Rust forms that can hide code-like text (the Rust Reference,
/// "Tokens"): line and nested block comments, string, byte-string and C-string
/// literals, their raw forms with any number of `#`, and character literals, which
/// are told apart from lifetimes by their closing quote. Every blanked character
/// becomes a space and every newline is kept, so an offset and a line number mean the
/// same thing in the result as in the file. It is a lexer and not `lgwks_ast`'s parser
/// because that parser is a C grammar, which this crate's default build must not need;
/// `sim_readers` holds the two to one answer over every source file here.
///
/// # Errors
///
/// [`Unclosed`] when a comment or literal runs to the end of the text.
pub(crate) fn code_only(text: &str) -> Result<String, Unclosed> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = shell_line_end(&chars);
    if let Some(line) = chars.get(..index) {
        blank(&mut out, line);
    }
    // Where the code not yet added to `out` starts.
    let mut code = index;
    while index < chars.len() {
        let read = token(&chars, index).and_then(|token| match token {
            Token::Code(end) => Some(end),
            Token::Hidden(end) => {
                out.extend(chars.get(code..index)?);
                blank(&mut out, chars.get(index..end)?);
                code = end;
                Some(end)
            }
        });
        let Some(end) = read else {
            let before = chars.iter().take(index).filter(|ch| **ch == '\n');
            let line = before.count().saturating_add(1);
            lgwks_std::trace::debug!(line, "a comment or literal is not closed");
            return Err(Unclosed { line });
        };
        index = end;
    }
    out.extend(chars.iter().skip(code));
    Ok(out)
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
        let inner = chars.get(start.saturating_add(1)) == Some(&'!');
        let open = start.saturating_add(if inner { 2 } else { 1 });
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
