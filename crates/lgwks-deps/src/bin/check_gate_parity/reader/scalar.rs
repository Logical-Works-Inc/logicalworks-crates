//! The YAML scalars a `run:` or an `if:` is written as, read the way the runner
//! reads them (YAML 1.2, 7.3 flow scalars and 8.1 block scalars). Where a
//! spelling is not one this reads exactly, the reader reports it unreadable, so
//! the gate never judges a body the runner would not run.

/// How a block scalar joins its lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Style {
    /// `|`: the lines stay lines.
    Literal,
    /// `>`: the lines fold into one.
    Folded,
}

/// What the text after `run:` opens.
#[derive(PartialEq, Eq, Debug)]
pub(super) enum Header {
    /// A block scalar: its style and the explicit indentation indicator (0 when
    /// the first line sets it). The chomping indicator and the header comment
    /// are read and dropped: trailing newlines change nothing bash runs.
    Block(Style, usize),
    /// A `|` or `>` that is no valid block header.
    Bad,
    /// Not a block scalar.
    Other,
}

/// Reads the block header `value`, `|` or `>` then at most one `+`/`-` and one
/// digit in either order, then blanks or a ` #` comment.
pub(super) fn header(value: &str) -> Header {
    let (style, rest) = match (value.strip_prefix('|'), value.strip_prefix('>')) {
        (Some(rest), _) => (Style::Literal, rest),
        (None, Some(rest)) => (Style::Folded, rest),
        (None, None) => return Header::Other,
    };
    let marks = rest
        .chars()
        .take_while(|ch| matches!(ch, '+' | '-' | '1'..='9'))
        .count();
    let (marked, tail) = rest.split_at(marks);
    let chomps = marked.chars().filter(|ch| matches!(ch, '+' | '-')).count();
    let digits: Vec<u32> = marked.chars().filter_map(|ch| ch.to_digit(10)).collect();
    let comment = tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#');
    if chomps > 1 || digits.len() > 1 || !(tail.trim().is_empty() || comment) {
        return Header::Bad;
    }
    let indent = match digits.first() {
        Some(&digit) => usize::try_from(digit).ok(),
        None => Some(0),
    };
    match indent {
        Some(indent) => Header::Block(style, indent),
        None => Header::Bad,
    }
}

/// Folds plain or folded-block lines as YAML does: one break between two
/// ordinary lines is a space, `k` blank lines are `k` newlines, and a line that
/// starts with a blank keeps the breaks around it.
pub(super) fn fold(lines: &[String]) -> String {
    let mut out = String::new();
    let mut previous: Option<&str> = None;
    let mut blanks = 0_usize;
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            blanks = blanks.saturating_add(1);
            continue;
        }
        if let Some(before) = previous {
            let spaced = before.starts_with([' ', '\t']) || line.starts_with([' ', '\t']);
            let breaks = match (blanks, spaced) {
                (0, false) => 0,
                (0, true) => 1,
                (count, false) => count,
                (count, true) => count.saturating_add(1),
            };
            if breaks == 0 {
                out.push(' ');
            }
            out.push_str(&"\n".repeat(breaks));
        } else {
            out.push_str(&"\n".repeat(blanks));
        }
        out.push_str(line);
        previous = Some(line);
        blanks = 0;
    }
    out
}

/// Where a quoted scalar stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    /// The closing quote has not come.
    Open,
    /// The scalar closed, and only a comment or blanks follow.
    Closed,
    /// An escape this does not read, or text after the closing quote.
    Bad,
}

/// A single- or double-quoted scalar, fed line by line.
pub(super) struct Quoted {
    /// The quote that opened it.
    mark: char,
    /// The value so far.
    out: String,
    /// The length of `out` up to its last character that is not a blank a line
    /// break may drop.
    kept: usize,
    /// The blank lines since the last text.
    blanks: usize,
    /// Whether the last line ended in an escaped break.
    escaped: bool,
    /// Where the scalar stands.
    state: State,
}

impl Quoted {
    /// Starts a scalar opened by `mark`, `first` being the rest of its line.
    pub(super) fn open(mark: char, first: &str) -> Self {
        let mut quoted = Self {
            mark,
            out: String::new(),
            kept: 0,
            blanks: 0,
            escaped: false,
            state: State::Open,
        };
        quoted.scan(first);
        quoted
    }

    /// Where the scalar stands.
    pub(super) fn state(&self) -> State {
        self.state
    }

    /// The value read.
    pub(super) fn text(&self) -> &str {
        &self.out
    }

    /// Reads the next line of a scalar that is still open.
    pub(super) fn feed(&mut self, line: &str) {
        if self.state != State::Open {
            return;
        }
        if line.trim().is_empty() {
            self.blanks = self.blanks.saturating_add(1);
            return;
        }
        if !self.escaped {
            self.out.truncate(self.kept);
            if self.blanks == 0 {
                self.out.push(' ');
            } else {
                self.out.push_str(&"\n".repeat(self.blanks));
            }
        }
        self.blanks = 0;
        self.escaped = false;
        self.kept = self.out.len();
        self.scan(line.trim_start());
    }

    /// Reads `text`, a piece of one line.
    fn scan(&mut self, text: &str) {
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            if ch == self.mark {
                if self.mark == '\'' && chars.as_str().starts_with('\'') {
                    chars.next();
                    self.push('\'');
                    continue;
                }
                let tail = chars.as_str();
                let comment =
                    tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#');
                self.state = if tail.trim().is_empty() || comment {
                    State::Closed
                } else {
                    State::Bad
                };
                return;
            }
            if ch == '\\' && self.mark == '"' {
                match chars.next() {
                    None => self.escaped = true,
                    Some('"') => self.push('"'),
                    Some('\\') => self.push('\\'),
                    Some('/') => self.push('/'),
                    Some('n') => self.push('\n'),
                    Some('t') => self.push('\t'),
                    Some('r') => self.push('\r'),
                    Some('0') => self.push('\0'),
                    Some(' ') => self.push(' '),
                    Some(_) => {
                        self.state = State::Bad;
                        return;
                    }
                }
                continue;
            }
            self.out.push(ch);
            if !ch.is_whitespace() {
                self.kept = self.out.len();
            }
        }
    }

    /// Adds a character an escape wrote, which a line break never drops.
    fn push(&mut self, ch: char) {
        self.out.push(ch);
        self.kept = self.out.len();
    }
}

#[cfg(test)]
mod tests {
    use super::{Header, Quoted, State, Style, fold, header};

    #[test]
    fn a_block_header_reads_its_indicators_and_comment() {
        assert_eq!(header("|"), Header::Block(Style::Literal, 0));
        assert_eq!(header("| # why"), Header::Block(Style::Literal, 0));
        assert_eq!(header("|2"), Header::Block(Style::Literal, 2));
        assert_eq!(header(">-"), Header::Block(Style::Folded, 0));
        assert_eq!(header("|+3"), Header::Block(Style::Literal, 3));
        assert_eq!(header("|2-"), Header::Block(Style::Literal, 2));
        assert_eq!(header("|--"), Header::Bad);
        assert_eq!(header("|12"), Header::Bad);
        assert_eq!(header("|x"), Header::Bad);
        assert_eq!(header("|#no"), Header::Bad);
        assert_eq!(header("cargo test"), Header::Other);
    }

    #[test]
    fn folding_joins_lines_by_spaces_and_keeps_blank_lines_as_breaks() {
        let lines =
            |text: &[&str]| -> Vec<String> { text.iter().map(|&line| line.to_owned()).collect() };
        assert_eq!(fold(&lines(&["a", "b"])), "a b");
        assert_eq!(fold(&lines(&["a", "", "b"])), "a\nb");
        assert_eq!(fold(&lines(&["a", "", "", "b"])), "a\n\nb");
        assert_eq!(fold(&lines(&["a", "  b", "c"])), "a\n  b\nc");
        assert_eq!(fold(&lines(&["", "a"])), "\na");
    }

    #[test]
    fn a_double_quoted_scalar_reads_its_escapes_across_lines() {
        let mut quoted = Quoted::open('"', r#"a \"b\" \\ \n  "#);
        assert_eq!(quoted.state(), State::Open);
        quoted.feed("   c\\");
        quoted.feed("  d\"  # note");
        assert_eq!(quoted.state(), State::Closed);
        assert_eq!(quoted.text(), "a \"b\" \\ \n cd");
    }

    #[test]
    fn a_single_quoted_scalar_doubles_its_quote() {
        let quoted = Quoted::open('\'', "it''s ok'");
        assert_eq!(quoted.state(), State::Closed);
        assert_eq!(quoted.text(), "it's ok");
    }

    #[test]
    fn an_escape_or_trailing_text_it_does_not_read_is_bad() {
        assert_eq!(Quoted::open('"', r#"\x41""#).state(), State::Bad);
        assert_eq!(Quoted::open('"', "a\" b").state(), State::Bad);
        assert_eq!(Quoted::open('\'', "a\\'").state(), State::Closed);
    }

    #[test]
    fn blank_lines_inside_quotes_are_newlines() {
        let mut quoted = Quoted::open('"', "a");
        quoted.feed("");
        quoted.feed("b\"");
        assert_eq!(quoted.text(), "a\nb");
    }
}
