//! The TOML subset the gate binaries read: crate manifests, the approval
//! register and the lane table.
//!
//! It reads tables, array-of-tables headers, `key = value` lines, strings (basic,
//! literal, and their multi-line forms), arrays by their strings, and every other
//! value as text. It does not refuse a key or a table written twice, an inline table
//! may span lines and end in a comma as TOML v1.1.0 has it, and a table spelled as a
//! dotted key or an inline value stays an entry of the table it stands in.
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
    /// The key, its parts without their quotes and joined by dots.
    pub(crate) key: String,
    /// The value.
    pub(crate) value: Value,
}

/// One table or array-of-tables element.
pub(crate) struct Table {
    /// The header's path, e.g. `dependencies` or `target.'cfg(unix)'.dependencies`: its
    /// parts joined by dots, quoted only where a part is no bare key, so that every
    /// spelling of a header is one path.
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

/// Whether `text` is digits of `radix`, with single underscores between them.
fn is_digits(text: &str, radix: u32) -> bool {
    text.split('_')
        .all(|run| !run.is_empty() && run.chars().all(|ch| ch.is_digit(radix)))
}

/// `text` without the one sign it may start with.
fn unsigned(text: &str) -> &str {
    match text.strip_prefix(['+', '-']) {
        Some(rest) => rest,
        None => text,
    }
}

/// Whether `word` is a TOML integer or float.
fn is_number(word: &str) -> bool {
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = word.strip_prefix(prefix) {
            return is_digits(digits, radix);
        }
    }
    let size = unsigned(word);
    if matches!(size, "inf" | "nan") {
        return true;
    }
    let (mantissa, exponent) = match size.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (size, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    is_digits(whole, 10)
        && (whole == "0" || !whole.starts_with('0'))
        && fraction.is_none_or(|digits| is_digits(digits, 10))
        && exponent.is_none_or(|digits| is_digits(unsigned(digits), 10))
}

/// The numbers of `text`, which `separator` parts into exactly `N` runs of the `widths`.
fn fields<const N: usize>(text: &str, separator: char, widths: [usize; N]) -> Option<[u32; N]> {
    let mut parts = text.split(separator);
    let mut found = [0_u32; N];
    for (slot, width) in found.iter_mut().zip(widths) {
        let part = parts.next()?;
        if part.len() != width {
            return None;
        }
        for ch in part.chars() {
            *slot = slot.checked_mul(10)?.checked_add(ch.to_digit(10)?)?;
        }
    }
    parts.next().is_none().then_some(found)
}

/// Whether `text` is a day of the calendar, `YYYY-MM-DD`.
fn is_date(text: &str) -> bool {
    let Some([year, month, day]) = fields(text, '-', [4, 2, 2]) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=last).contains(&day)
}

/// Whether `text` is a time of day, `HH:MM:SS` and a fraction or none.
fn is_time(text: &str) -> bool {
    let (clock, fraction) = match text.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (text, None),
    };
    // A leap second is second 60.
    fields(clock, ':', [2, 2, 2])
        .is_some_and(|[hour, minute, second]| hour < 24 && minute < 60 && second <= 60)
        && fraction
            .is_none_or(|digits| !digits.is_empty() && digits.bytes().all(|ch| ch.is_ascii_digit()))
}

/// Whether `word` is a TOML date, time, or date and time with an offset or none.
fn is_moment(word: &str) -> bool {
    let Some((date, time)) = word.split_once(['T', 't', ' ']) else {
        return is_date(word) || is_time(word);
    };
    let time = if let Some(utc) = time.strip_suffix(['Z', 'z']) {
        utc
    } else if let Some((time, offset)) = time.split_once(['+', '-']) {
        let known = fields(offset, ':', [2, 2]);
        if !known.is_some_and(|[hour, minute]| hour < 24 && minute < 60) {
            return false;
        }
        time
    } else {
        time
    };
    is_date(date) && is_time(time)
}

/// One part of a header path as [`Table::path`] spells it.
fn header_part(part: String) -> String {
    let bare = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
    if !part.is_empty() && part.chars().all(bare) {
        part
    } else if part.contains('\'') {
        format!("{part:?}")
    } else {
        format!("'{part}'")
    }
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

    /// The parts of a key, dotted or not, without their quotes.
    fn key(&mut self) -> Result<Vec<String>, Malformed> {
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
                return Ok(parts);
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
        let key = self.key()?.join(".");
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
        if matches!(word.as_str(), "true" | "false") || is_number(&word) || is_moment(&word) {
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
    // A comment that a bare carriage return ends would hide the line after it.
    let control = |ch: &char| ch.is_ascii_control() && !matches!(*ch, '\t' | '\n');
    if let Some(at) = reader.chars.iter().position(control) {
        return reader.refuse(at, "a control character TOML does not allow");
    }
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
            let parts = reader.key()?.into_iter().map(header_part);
            let path = parts.collect::<Vec<_>>().join(".");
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
            ("[ [lane]]", 3),
            ("a = \"\u{1}\"", 3),
            ("# one\ra = 1", 3),
        ] {
            let read = read_tables(&format!("first = 1\n# note\n{bad}"));
            assert_eq!(read.err().map(|found| found.line), Some(line), "{bad:?}");
        }
        let deep = format!("a = {}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(read_tables(&deep).is_err(), "nesting is bounded");
    }

    /// A bare value is one of TOML v1.0.0's integers, floats, booleans or date-times
    /// ("Integer" to "Local Time"), whole, and nothing that only starts like one.
    #[test]
    fn a_bare_value_is_held_to_the_toml_grammar() -> Result<(), Malformed> {
        for sound in [
            "0",
            "+0",
            "-17",
            "1_000",
            "0xDEAD_beef",
            "0x00",
            "0o755",
            "0b1101_0110",
            "0.0",
            "-0.1",
            "3.14_15",
            "5e+22",
            "1e06",
            "-2E-2",
            "6.6_2e-3_4",
            "inf",
            "+inf",
            "-nan",
            "true",
            "false",
            "1979-05-27T07:32:00Z",
            "1979-05-27t00:32:00.999999-07:00",
            "1979-05-27 07:32:00z",
            "1979-05-27T07:32:00",
            "2024-02-29",
            "2000-02-29",
            "1979-12-31",
            "07:32:00",
            "23:59:60.5",
        ] {
            let table = top(&format!("a = {sound} # note\n"))?;
            assert_eq!(raw(&table, "a"), Some(sound));
        }
        for bad in [
            "1abc",
            "0x",
            "1.2.3",
            "++1",
            "+-1",
            "1__0",
            "0false",
            "1true",
            "_1",
            "1_",
            "01",
            "-01",
            "00",
            "+0x1",
            "0X1",
            "0xg",
            "0x_1",
            "0b2",
            "0o8",
            "1.",
            ".1",
            "1._0",
            "1_.0",
            "1.0_",
            "01.0",
            "1e",
            "1e+",
            "1e1.0",
            "1e1e1",
            "++inf",
            "infinity",
            "Inf",
            "NaN",
            "True",
            "1:2",
            "1979-05-27T",
            "1979-5-27",
            "1979-13-01",
            "1979-00-01",
            "1979-05-00",
            "1979-04-31",
            "1979-02-29",
            "1900-02-29",
            "79-05-27",
            "1979-05-27-01",
            "1979-05-27T07:32",
            "1979-05-27T24:00:00",
            "1979-05-27T07:60:00",
            "1979-05-27T07:32:61",
            "1979-05-27T07:32:00.",
            "1979-05-27T07:32:00+7:00",
            "1979-05-27T07:32:00+24:00",
            "1979-05-27T07:32:00ZZ",
            "1979-05-27Z",
            "07:32",
            "07:32:00Z",
            "07:32:00+01:00",
            "1979-05-27 7:32:00",
            "+07:32:00",
        ] {
            assert!(read_tables(&format!("a = {bad}\n")).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// One header path has one spelling, whatever quotes the file puts on its parts.
    #[test]
    fn a_header_part_keeps_quotes_only_where_it_needs_them() -> Result<(), Malformed> {
        for (header, path) in [
            ("[\"lane\"]", "lane"),
            ("['lane']", "lane"),
            ("[ \"a\" . 'b-c' . \"d\\u005f1\" ]", "a.b-c.d_1"),
            (
                "[target.\"cfg(unix)\".'dependencies']",
                "target.'cfg(unix)'.dependencies",
            ),
            (
                "[target.'cfg(unix)'.dependencies]",
                "target.'cfg(unix)'.dependencies",
            ),
            ("[\"a.b\"]", "'a.b'"),
            ("[\"\"]", "''"),
            ("[\"it's\"]", "\"it's\""),
        ] {
            let read = read_tables(header)?;
            assert_eq!(
                read.last().map(|table| table.path.as_str()),
                Some(path),
                "{header}"
            );
        }
        Ok(())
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
