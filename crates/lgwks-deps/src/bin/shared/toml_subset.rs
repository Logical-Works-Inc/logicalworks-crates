//! The TOML subset the gate binaries read: crate manifests, the approval
//! register and the lane table.
//!
//! It reads tables, array-of-tables headers, `key = value` lines, strings (basic,
//! literal, and their multi-line forms), arrays by their strings, and every other
//! value as text. It does not refuse a key or a table written twice.
//! One reader serves every binary that includes this file, so a fix to it is a
//! fix to all of them. A line it cannot read refuses the file: a gate that skipped it
//! would judge entries nobody saw.

use std::fmt;

/// A value as the gate binaries need it.
pub(crate) enum Value {
    /// A string.
    Text(String),
    /// An array's string elements.
    List(Vec<String>),
    /// Anything else (a number, a boolean, an inline table), as written.
    Raw(String),
}

/// One `key = value` line.
pub(crate) struct Entry {
    /// The key as written, with surrounding quotes removed.
    pub(crate) key: String,
    /// The value.
    pub(crate) value: Value,
}

/// One table or array-of-tables element.
pub(crate) struct Table {
    /// The header's path, e.g. `dependencies` or `target.'cfg(unix)'.dependencies`.
    pub(crate) path: String,
    /// Whether the header was `[[path]]`.
    pub(crate) array: bool,
    /// The entries under the header.
    pub(crate) entries: Vec<Entry>,
}

/// The string under `key` of a table.
pub(crate) fn text<'table>(table: &'table Table, key: &str) -> Option<&'table str> {
    table
        .entries
        .iter()
        .find(|entry| entry.key == key)
        .and_then(|entry| match entry.value {
            Value::Text(ref found) => Some(found.as_str()),
            Value::List(_) | Value::Raw(_) => None,
        })
}

/// The value under `key` of a table as it was written: a number, a boolean or an
/// inline table.
pub(crate) fn raw<'table>(table: &'table Table, key: &str) -> Option<&'table str> {
    table
        .entries
        .iter()
        .find(|entry| entry.key == key)
        .and_then(|entry| match entry.value {
            Value::Raw(ref found) => Some(found.as_str()),
            Value::Text(_) | Value::List(_) => None,
        })
}

/// The strings under `key` of a table.
pub(crate) fn list<'table>(table: &'table Table, key: &str) -> Option<&'table [String]> {
    table
        .entries
        .iter()
        .find(|entry| entry.key == key)
        .and_then(|entry| match entry.value {
            Value::List(ref found) => Some(found.as_slice()),
            Value::Text(_) | Value::Raw(_) => None,
        })
}

/// The deepest an array or inline table may nest.
const MAX_NESTING: usize = 64;

/// A line this reader could not read, so nothing in the file is known.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Malformed {
    /// The 1-based line the unreadable part starts on.
    pub(crate) line: usize,
    /// What is wrong with it.
    pub(crate) why: &'static str,
}

impl fmt::Display for Malformed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}: {}", self.line, self.why)
    }
}

impl std::error::Error for Malformed {}

/// What a value turned out to be.
enum Shape {
    /// A string.
    Text,
    /// An array.
    List,
    /// A number, a boolean, a date or an inline table.
    Raw,
}

/// The cursor over one file.
struct Reader {
    /// The file, with `\n` line ends.
    chars: Vec<char>,
    /// The next character to read.
    at: usize,
    /// The comments passed since the last value began, as ranges of `chars`.
    comments: Vec<(usize, usize)>,
}

impl Reader {
    /// The next character.
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Moves over `count` characters.
    fn skip(&mut self, count: usize) {
        self.at = self.at.saturating_add(count);
    }

    /// Whether `expected` is next.
    fn sees(&self, expected: &str) -> bool {
        expected
            .chars()
            .enumerate()
            .all(|(offset, ch)| self.chars.get(self.at.saturating_add(offset)) == Some(&ch))
    }

    /// Moves over `expected` when it is next, and says whether it was.
    fn eat(&mut self, expected: &str) -> bool {
        let found = self.sees(expected);
        if found {
            self.skip(expected.chars().count());
        }
        found
    }

    /// Refuses the file for what stands at `at`.
    fn refuse<T>(&self, at: usize, why: &'static str) -> Result<T, Malformed> {
        let line = self
            .chars
            .iter()
            .take(at)
            .filter(|ch| **ch == '\n')
            .count()
            .saturating_add(1);
        lgwks_std::trace::debug!(line, why, "a TOML line could not be read");
        Err(Malformed { line, why })
    }

    /// Moves over spaces and tabs.
    fn spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.skip(1);
        }
    }

    /// Moves over a comment, up to its line end.
    fn comment(&mut self) {
        if self.peek() == Some('#') {
            let start = self.at;
            while self.peek().is_some_and(|ch| ch != '\n') {
                self.skip(1);
            }
            self.comments.push((start, self.at));
        }
    }

    /// Moves over spaces, line ends and comments.
    fn blank(&mut self) {
        loop {
            self.spaces();
            self.comment();
            if !self.eat("\n") {
                return;
            }
        }
    }

    /// Holds the rest of the line to spaces and a comment.
    fn line_end(&mut self) -> Result<(), Malformed> {
        self.spaces();
        self.comment();
        if self.eat("\n") || self.at >= self.chars.len() {
            return Ok(());
        }
        self.refuse(self.at, "text after the end of a value or a header")
    }

    /// One escape of a basic string, after its backslash.
    fn escape(&mut self, out: &mut String, multiline: bool) -> Result<(), Malformed> {
        let start = self.at;
        let digits = match self.peek() {
            Some('u') => 4_usize,
            Some('U') => 8,
            Some(ch @ (' ' | '\t' | '\n')) if multiline => {
                self.spaces();
                if ch != '\n' && self.peek() != Some('\n') {
                    return self.refuse(start, "an escape TOML does not define");
                }
                while matches!(self.peek(), Some(' ' | '\t' | '\n')) {
                    self.skip(1);
                }
                return Ok(());
            }
            named => {
                let Some(ch) = named.and_then(|name| match name {
                    'n' => Some('\n'),
                    't' => Some('\t'),
                    'r' => Some('\r'),
                    'b' => Some('\u{8}'),
                    'f' => Some('\u{c}'),
                    '"' | '\\' => Some(name),
                    _ => None,
                }) else {
                    return self.refuse(start, "an escape TOML does not define");
                };
                out.push(ch);
                self.skip(1);
                return Ok(());
            }
        };
        let first = start.saturating_add(1);
        let last = first.saturating_add(digits);
        let code: Option<u32> = self.chars.get(first..last).and_then(|held| {
            held.iter().try_fold(0_u32, |code, ch| {
                code.checked_mul(16)?.checked_add(ch.to_digit(16)?)
            })
        });
        let Some(ch) = code.and_then(char::from_u32) else {
            return self.refuse(start, "an escape that names no character");
        };
        out.push(ch);
        self.at = last;
        Ok(())
    }

    /// The string that opens here, with its escapes undone.
    fn string(&mut self) -> Result<String, Malformed> {
        let start = self.at;
        let (quote, triple) = if self.peek() == Some('"') {
            ('"', "\"\"\"")
        } else {
            ('\'', "'''")
        };
        let multiline = self.eat(triple);
        if multiline {
            self.eat("\n");
        } else {
            self.skip(1);
        }
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch == quote && (!multiline || self.sees(triple)) {
                self.skip(if multiline { 3 } else { 1 });
                // Up to two quotes may stand right before the closing three.
                for _ in 0..2 {
                    if multiline && self.peek() == Some(quote) {
                        out.push(quote);
                        self.skip(1);
                    }
                }
                return Ok(out);
            }
            if ch == '\n' && !multiline {
                break;
            }
            self.skip(1);
            if ch == '\\' && quote == '"' {
                self.escape(&mut out, multiline)?;
            } else {
                out.push(ch);
            }
        }
        self.refuse(start, "a string that is not closed")
    }

    /// A key, dotted or not, with the quotes of its parts removed.
    fn key(&mut self) -> Result<String, Malformed> {
        let mut parts = Vec::new();
        loop {
            self.spaces();
            if matches!(self.peek(), Some('"' | '\'')) {
                if self.sees("\"\"\"") || self.sees("'''") {
                    return self.refuse(self.at, "a key that is a multi-line string");
                }
                parts.push(self.string()?);
            } else {
                let start = self.at;
                while self
                    .peek()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
                {
                    self.skip(1);
                }
                if self.at == start {
                    return self.refuse(start, "no key, table header or comment");
                }
                parts.push(self.written(start));
            }
            self.spaces();
            if !self.eat(".") {
                return Ok(parts.join("."));
            }
        }
    }

    /// The text from `start` to the cursor as the file spells it, comments left out.
    fn written(&self, start: usize) -> String {
        let text: String = (start..self.at)
            .filter(|at| {
                !self
                    .comments
                    .iter()
                    .any(|held| (held.0..held.1).contains(at))
            })
            .filter_map(|at| self.chars.get(at))
            .collect();
        text.trim().to_owned()
    }

    /// A key and the `=` after it.
    fn assigned(&mut self) -> Result<String, Malformed> {
        let key = self.key()?;
        if !self.eat("=") {
            return self.refuse(self.at, "a key without `=`");
        }
        self.spaces();
        Ok(key)
    }

    /// The value that opens here; every string in it goes to `strings`, in order.
    fn value(&mut self, strings: &mut Vec<String>, depth: usize) -> Result<Shape, Malformed> {
        if depth > MAX_NESTING {
            return self.refuse(self.at, "a value nested too deep");
        }
        match self.peek() {
            Some('"' | '\'') => {
                strings.push(self.string()?);
                Ok(Shape::Text)
            }
            Some('[') => {
                self.members("]", strings, depth)?;
                Ok(Shape::List)
            }
            Some('{') => {
                self.members("}", strings, depth)?;
                Ok(Shape::Raw)
            }
            _ => self.scalar(),
        }
    }

    /// The comma-separated members of an array or inline table, up to `closer`.
    fn members(
        &mut self,
        closer: &'static str,
        strings: &mut Vec<String>,
        depth: usize,
    ) -> Result<(), Malformed> {
        let start = self.at;
        self.skip(1);
        loop {
            self.blank();
            if self.eat(closer) {
                return Ok(());
            }
            if self.at < self.chars.len() {
                if closer == "}" {
                    self.assigned()?;
                }
                self.value(strings, depth.saturating_add(1))?;
                self.blank();
            }
            if self.at >= self.chars.len() {
                return self.refuse(start, "an array or inline table that is not closed");
            }
            if !self.eat(",") && !self.sees(closer) {
                return self.refuse(self.at, "a member that no comma or closing bracket follows");
            }
        }
    }

    /// A number, a boolean or a date.
    fn scalar(&mut self) -> Result<Shape, Malformed> {
        let start = self.at;
        let mut word = String::new();
        while let Some(ch) = self.peek() {
            // A date and its time may be parted by one space.
            let parts_a_date = ch == ' '
                && word.len() == 10
                && word.matches('-').count() == 2
                && self
                    .chars
                    .get(self.at.saturating_add(1))
                    .is_some_and(char::is_ascii_digit);
            if !(ch.is_ascii_alphanumeric() || "+-._:".contains(ch) || parts_a_date) {
                break;
            }
            word.push(ch);
            self.skip(1);
        }
        let unsigned = word.trim_start_matches(['+', '-']);
        if matches!(unsigned, "inf" | "nan")
            || matches!(word.as_str(), "true" | "false")
            || unsigned.starts_with(|ch: char| ch.is_ascii_digit())
        {
            return Ok(Shape::Raw);
        }
        self.refuse(start, "no value TOML defines")
    }
}

/// Reads every table of `text`, starting with the headerless top level.
///
/// # Errors
///
/// [`Malformed`] at the first line that is not TOML this reader knows: a table read
/// without it would answer for entries nobody saw.
pub(crate) fn read_tables(text: &str) -> Result<Vec<Table>, Malformed> {
    let mut reader = Reader {
        chars: text
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .chars()
            .collect(),
        at: 0,
        comments: Vec::new(),
    };
    let mut tables = Vec::new();
    let mut table = Table {
        path: String::new(),
        array: false,
        entries: Vec::new(),
    };
    loop {
        reader.blank();
        if reader.at >= reader.chars.len() {
            tables.push(table);
            return Ok(tables);
        }
        if reader.peek() == Some('[') {
            let array = reader.eat("[[");
            if !array {
                reader.skip(1);
            }
            let start = reader.at;
            reader.comments.clear();
            reader.key()?;
            let path = reader.written(start);
            if !reader.eat(if array { "]]" } else { "]" }) {
                return reader.refuse(start, "a table header that is not closed");
            }
            let next = Table {
                path,
                array,
                entries: Vec::new(),
            };
            tables.push(std::mem::replace(&mut table, next));
        } else {
            let mut strings = Vec::new();
            let key = reader.assigned()?;
            let start = reader.at;
            reader.comments.clear();
            let value = match reader.value(&mut strings, 0)? {
                Shape::Text => Value::Text(strings.concat()),
                Shape::List => Value::List(strings),
                Shape::Raw => Value::Raw(reader.written(start)),
            };
            table.entries.push(Entry { key, value });
        }
        reader.line_end()?;
    }
}

#[cfg(test)]
mod tests {
    //! The reader, held to TOML v1.0.0
    //! (toml.io/en/v1.0.0, "String"): a basic string's `\"` does not close it, a
    //! literal string has no escapes, and a multi-line value runs to its closer.

    use super::{Malformed, Table, list, raw, read_tables, text};

    /// The top-level table of `source`, the one every key below lands in.
    fn top(source: &str) -> Result<Table, Malformed> {
        Ok(read_tables(source)?.swap_remove(0))
    }

    #[test]
    fn a_basic_string_keeps_an_escaped_quote_inside() -> Result<(), Malformed> {
        let table = top("name = \"a\\\"b\"\nnext = 1\n")?;
        assert_eq!(text(&table, "name"), Some("a\"b"));
        assert_eq!(raw(&table, "next"), Some("1"));
        Ok(())
    }

    #[test]
    fn a_literal_string_keeps_its_backslash() -> Result<(), Malformed> {
        let table = top("pattern = 'a\\d+'\n")?;
        assert_eq!(text(&table, "pattern"), Some("a\\d+"));
        Ok(())
    }

    #[test]
    fn a_multi_line_basic_string_skips_an_escaped_quote_run() -> Result<(), Malformed> {
        let table = top("doc = \"\"\"\nx\\\"\"\"y\"\"\"\n")?;
        assert_eq!(text(&table, "doc"), Some("x\"\"\"y"));
        Ok(())
    }

    #[test]
    fn a_multi_line_literal_string_keeps_escapes_as_written() -> Result<(), Malformed> {
        let table = top("doc = '''\nline\\n'''\nafter = 2\n")?;
        assert_eq!(text(&table, "doc"), Some("line\\n"));
        assert_eq!(raw(&table, "after"), Some("2"));
        Ok(())
    }

    #[test]
    fn an_array_runs_over_lines_and_drops_comments() -> Result<(), Malformed> {
        let table = top("deps = [\n  \"a\",\n  'b', # \"not-c\"\n]\nnext = 3\n")?;
        assert_eq!(
            list(&table, "deps"),
            Some(["a".to_owned(), "b".to_owned()].as_slice())
        );
        assert_eq!(raw(&table, "next"), Some("3"));
        Ok(())
    }

    /// Every kind of line that is not TOML is named by its line, never skipped.
    #[test]
    fn a_line_that_is_not_toml_is_refused_by_its_number() {
        for (bad, line) in [
            ("required false", 3),
            ("required", 3),
            ("= 1", 3),
            ("a b = 1", 3),
            ("a =", 3),
            ("a = yes", 3),
            ("a = 1 2", 3),
            ("a = \"open", 3),
            ("a = 'open", 3),
            ("a = \"\"\"open\n\nmore", 3),
            ("a = '''open\n", 3),
            ("a = [\n  \"x\",\n", 3),
            ("a = [\"x\" \"y\"]", 3),
            ("a = [\n  \"x\",\n  y,\n]", 5),
            ("a = [1}", 3),
            ("a = { b = 1", 3),
            ("a = { b }", 3),
            ("a = \"x\" y", 3),
            ("a = \"\\q\"", 3),
            ("a = \"\\uD800\"", 3),
            ("[lane", 3),
            ("[[lane]", 3),
            ("[lane]]", 3),
            ("[]", 3),
            ("[lane] id = 1", 3),
            ("]", 3),
        ] {
            let read = read_tables(&format!("first = 1\n# note\n{bad}"));
            assert_eq!(read.err().map(|found| found.line), Some(line), "{bad:?}");
        }
        let deep = format!("a = {}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(read_tables(&deep).is_err(), "nesting is bounded");
    }

    /// The spellings TOML v1.0.0 allows and the gates' files may take up.
    #[test]
    fn every_spelling_of_a_value_is_read_as_written() -> Result<(), Malformed> {
        let source = "\u{feff}\"quoted key\" = 'x' # note\r\n\
            dotted . 'key' = true\r\n\
            when = 1979-05-27 07:32:00Z\n\
            size = -1_000.5e+3\n\
            table = { a = [\"p\", 'q'], b = \"#}\" } # end\n\
            nested = [[\"a\"], [], [\"b\", 1]]\n\
            quotes = \"\"\"\"a\"\"\"\"\"\n\
            folded = \"\"\"a \\  \n\n   b\\u00e9\"\"\"\n\
            [ target.'cfg(any(unix, target_os = \"x\"))'.dependencies ] # note\n\
            [[row]]";
        let tables = read_tables(source)?;
        let paths: Vec<(&str, bool)> = tables
            .iter()
            .map(|table| (table.path.as_str(), table.array))
            .collect();
        assert_eq!(
            paths,
            [
                ("", false),
                (
                    "target.'cfg(any(unix, target_os = \"x\"))'.dependencies",
                    false
                ),
                ("row", true),
            ]
        );
        let table = top(source)?;
        assert_eq!(text(&table, "quoted key"), Some("x"));
        assert_eq!(raw(&table, "dotted.key"), Some("true"));
        assert_eq!(raw(&table, "when"), Some("1979-05-27 07:32:00Z"));
        assert_eq!(raw(&table, "size"), Some("-1_000.5e+3"));
        assert_eq!(
            raw(&table, "table"),
            Some("{ a = [\"p\", 'q'], b = \"#}\" }")
        );
        assert_eq!(
            list(&table, "nested"),
            Some(["a".to_owned(), "b".to_owned()].as_slice())
        );
        assert_eq!(text(&table, "quotes"), Some("\"a\"\""));
        assert_eq!(text(&table, "folded"), Some("a b\u{e9}"));
        Ok(())
    }
}
