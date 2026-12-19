//! Where a `curl` sits outside the one bounded spelling: rule 12's reading of text.
//!
//! One spelling is accepted: `curl -q --globoff --max-time T --fail --silent
//! --show-error [--retry N [--retry-all-errors] --retry-max-time T] [--location]
//! [--header V]... [--user-agent V] [--output V] -- V`, T in 1..=300, N in 1..=5,
//! each V one quoted word `value_ok` passes (`grammar`). Only the four chars of an
//! accepted name are masked, so every V stays in view. Every other `curl` is a hit
//! however the text spells it: case, line joins (`marks`), `${{ }}` literals
//! (`literal`); quotes, backslashes, expansions that vanish, the words a `${}`
//! operator puts in, and glob slots between letters, on every pairing of quotes
//! and closers (`reach`); globs, braces and extglobs that expand to a path part
//! (`globs`); and numeric escapes (`escapes`). It reads text, not a run: a name a
//! step builds from a value at run time (`a=cu; ${a}rl`, the output of a command,
//! a decoder) is past any reading of text, and stays with review.

use std::collections::BTreeSet;

use super::glob::{Reading, balanced, names_curl};

mod reach;

/// One char of the read text.
#[derive(Clone, Copy, Debug)]
struct Mark {
    /// The char.
    ch: char,
    /// Its 1-based line in the read text.
    line: usize,
}

/// The escape forms `escapes` decodes: the lead after the backslash, the radix,
/// and the most digits. Bash `$'...'`, `printf`, `echo -e`, YAML double quotes and
/// TOML basic strings each read some of them.
const FORMS: [(&str, u32, usize); 5] = [
    ("x", 16, 2),
    ("u", 16, 4),
    ("U", 16, 8),
    ("0", 8, 3),
    ("", 8, 3),
];

/// The 1-based lines rule 12 refuses, by why.
#[derive(Debug, Default)]
pub(super) struct Hits {
    /// Lines holding a `curl` outside the bounded spelling.
    pub(super) curl: BTreeSet<usize>,
    /// Lines holding a word whose expansions are too large to read for one.
    pub(super) vast: BTreeSet<usize>,
}

/// The lines of `text` rule 12 refuses.
pub(super) fn hits(text: &str) -> Hits {
    let raw = marks(text);
    let mut masked = raw.clone();
    for (at, window) in raw.windows(4).enumerate() {
        if matches!(
            *window,
            [
                Mark { ch: 'c', .. },
                Mark { ch: 'u', .. },
                Mark { ch: 'r', .. },
                Mark { ch: 'l', .. }
            ]
        ) && bounded(&raw, at)
        {
            for mark in masked.iter_mut().skip(at).take(4) {
                mark.ch = ' ';
            }
        }
    }
    let mut found = Hits::default();
    escapes(&masked, &mut found.curl);
    reach::hits(&masked, &mut found.curl);
    globs(&masked, &mut found);
    if let Some(joined) = literal(&masked) {
        reach::hits(&joined, &mut found.curl);
        globs(&joined, &mut found);
    }
    found
}

/// Whether `ch` separates words on a line.
fn blank(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

/// The text as marks with each unescaped backslash-newline joined away, with every
/// blank and newline after it: bash, YAML double quotes and TOML basic strings each
/// drop some of that, and dropping all of it can only glue words, so `reach` sees
/// a name split across lines. A char after a join keeps its own line.
fn marks(text: &str) -> Vec<Mark> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<Mark> = Vec::with_capacity(chars.len());
    let mut line = 1_usize;
    let mut at = 0_usize;
    let mut odd = false;
    while let Some(ch) = chars.get(at).copied() {
        if ch == '\\'
            && !odd
            && let Some((after, lines)) = join(&chars, at)
        {
            line = line.saturating_add(lines);
            at = after;
            continue;
        }
        odd = ch == '\\' && !odd;
        out.push(Mark { ch, line });
        if ch == '\n' {
            line = line.saturating_add(1);
        }
        at = at.saturating_add(1);
    }
    out
}

/// Where the line join at the backslash at `at` ends, and the newlines it
/// crossed: the backslash, any CRs, a newline, then every blank, CR and newline.
fn join(chars: &[char], at: usize) -> Option<(usize, usize)> {
    let mut next = at.saturating_add(1);
    while chars.get(next).copied() == Some('\r') {
        next = next.saturating_add(1);
    }
    if chars.get(next).copied() != Some('\n') {
        return None;
    }
    let mut lines = 0_usize;
    while let Some(ch) = chars
        .get(next)
        .copied()
        .filter(|ch| matches!(*ch, ' ' | '\t' | '\r' | '\n'))
    {
        if ch == '\n' {
            lines = lines.saturating_add(1);
        }
        next = next.saturating_add(1);
    }
    Some((next, lines))
}

/// A word of a `curl` command as `grammar` reads it.
#[derive(Debug)]
enum Word {
    /// A run of ASCII letters, digits and `-`.
    Bare(String),
    /// A quoted value `value_ok` passed.
    Value,
}

impl Word {
    /// The text of a bare word.
    fn bare(&self) -> Option<&str> {
        match *self {
            Word::Bare(ref text) => Some(text.as_str()),
            Word::Value => None,
        }
    }
}

/// Whether the `curl` at `at` is the bounded spelling: it opens a command, sits
/// whole on one line, its words each follow a blank, and `grammar` takes them
/// all. One line, because a YAML plain scalar folds a backslash-newline into an
/// escaped blank that bash, a YAML block and a TOML string each read another way.
fn bounded(marks: &[Mark], at: usize) -> bool {
    let before = at
        .checked_sub(1)
        .and_then(|prev| marks.get(prev))
        .map(|mark| mark.ch);
    if !matches!(
        before,
        None | Some(' ' | '\t' | '\n' | ';' | '|' | '&' | '(')
    ) {
        return false;
    }
    marks
        .get(at..)
        .and_then(words)
        .is_some_and(|found| grammar(&found))
}

/// Whether `next` ends a command. A CR ends it only right before a newline, as a
/// Windows checkout writes every line; anywhere else it is no blank and no word.
fn ends(next: Option<char>) -> bool {
    matches!(next, None | Some('\n' | ';' | '|' | '&' | ')'))
}

/// The words after the name that opens `command`, up to the end of the command.
fn words(command: &[Mark]) -> Option<Vec<Word>> {
    let mut at = 4_usize;
    let mut found = Vec::new();
    loop {
        let start = at;
        while command.get(at).is_some_and(|mark| blank(mark.ch)) {
            at = at.saturating_add(1);
        }
        let next = command.get(at).map(|mark| mark.ch);
        let crlf = next == Some('\r')
            && command.get(at.saturating_add(1)).map(|mark| mark.ch) == Some('\n');
        if crlf || ends(next) {
            let line = command.first()?.line;
            let joined = command.get(..at)?.iter().any(|mark| mark.line != line);
            return (!joined).then_some(found);
        }
        if at == start {
            return None;
        }
        let (next, after) = word(command, at)?;
        found.push(next);
        at = after;
    }
}

/// The word at `at` and the index after it.
fn word(command: &[Mark], at: usize) -> Option<(Word, usize)> {
    let first = command.get(at)?.ch;
    if first == '\'' || first == '"' {
        let mut end = at.saturating_add(1);
        let mut value = String::new();
        while let Some(ch) = command
            .get(end)
            .map(|mark| mark.ch)
            .filter(|ch| *ch != first)
        {
            value.push(ch);
            end = end.saturating_add(1);
        }
        command.get(end)?;
        return value_ok(&value).then_some((Word::Value, end.saturating_add(1)));
    }
    let mut end = at;
    let mut bare = String::new();
    while let Some(ch) = command
        .get(end)
        .map(|mark| mark.ch)
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
    {
        bare.push(ch);
        end = end.saturating_add(1);
    }
    (!bare.is_empty()).then_some((Word::Bare(bare), end))
}

/// Whether a quoted value gives the same option list however an outer shell reads
/// its quotes: not empty; no quote, backslash, backtick, newline, brace, bracket or
/// `*` outside a variable; `$` only as a variable (`expansion`); every
/// blank-separated word opening with a char that starts no option, glob or quote.
fn value_ok(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let mut at = 0_usize;
    let mut opening = true;
    while let Some(ch) = chars.get(at).copied() {
        if blank(ch) {
            opening = true;
            at = at.saturating_add(1);
            continue;
        }
        if opening && !(ch.is_ascii_alphanumeric() || "/._$:%+=@,(".contains(ch)) {
            return false;
        }
        opening = false;
        if "\n\\`'\"{}[]*".contains(ch) {
            return false;
        }
        at = if ch == '$' {
            match expansion(&chars, at) {
                Some(after) => after,
                None => return false,
            }
        } else {
            at.saturating_add(1)
        };
    }
    !chars.is_empty()
}

/// The index after the variable at the `$` at `at`: `$NAME`, `$digit`, `${NAME}`,
/// or `${NAME#pat}`, `##`, `%`, `%%`, whose pattern only trims.
fn expansion(chars: &[char], at: usize) -> Option<usize> {
    let next = at.saturating_add(1);
    let first = chars.get(next).copied()?;
    if first.is_ascii_digit() {
        return Some(next.saturating_add(1));
    }
    if first == '{' {
        let close = chars
            .iter()
            .skip(next)
            .position(|ch| *ch == '}')?
            .saturating_add(next);
        let inner = chars.get(next.saturating_add(1)..close)?;
        return braced_ok(inner).then_some(close.saturating_add(1));
    }
    let name = name_len(chars.get(next..)?);
    (name > 0).then_some(next.saturating_add(name))
}

/// The length of the shell name that opens `chars`.
fn name_len(chars: &[char]) -> usize {
    if chars
        .first()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == '_')
    {
        chars
            .iter()
            .take_while(|ch| ch.is_ascii_alphanumeric() || **ch == '_')
            .count()
    } else {
        0
    }
}

/// Whether the inside of `${...}` is a name with at most one trimming operator.
fn braced_ok(inner: &[char]) -> bool {
    let name = name_len(inner);
    let Some(rest) = inner.get(name..) else {
        return false;
    };
    let Some(op) = rest.first().copied() else {
        return name > 0;
    };
    if name == 0 || !matches!(op, '#' | '%') {
        return false;
    }
    let skip = if rest.get(1).copied() == Some(op) {
        2
    } else {
        1
    };
    rest.iter()
        .skip(skip)
        .all(|ch| ch.is_ascii_alphanumeric() || "_./*?-".contains(*ch))
}

/// A walk over a command's words.
#[derive(Debug)]
struct Cursor<'words> {
    /// The words.
    words: &'words [Word],
    /// The next word to read.
    at: usize,
}

impl Cursor<'_> {
    /// Takes the next word when it is the bare `want`.
    fn eat(&mut self, want: &str) -> bool {
        let hit = self.words.get(self.at).and_then(Word::bare) == Some(want);
        if hit {
            self.at = self.at.saturating_add(1);
        }
        hit
    }

    /// Takes the next word when it is a count in 1..=`most`, written as curl reads it.
    fn number(&mut self, most: u16) -> bool {
        let fits = self
            .words
            .get(self.at)
            .and_then(Word::bare)
            .is_some_and(|text| {
                text.len() <= 3
                    && text
                        .chars()
                        .next()
                        .is_some_and(|lead| ('1'..='9').contains(&lead))
                    && text.chars().all(|ch| ch.is_ascii_digit())
                    && matches!(text.parse::<u16>(), Ok(count) if count <= most)
            });
        if fits {
            self.at = self.at.saturating_add(1);
        }
        fits
    }

    /// Takes the next word when it is a quoted value.
    fn value(&mut self) -> bool {
        let hit = self
            .words
            .get(self.at)
            .is_some_and(|word| matches!(*word, Word::Value));
        if hit {
            self.at = self.at.saturating_add(1);
        }
        hit
    }
}

/// Whether the words are the bounded spelling, whole and in order. Every option
/// that bounds the fetch comes before the first value, so a value an outer shell
/// splits can end the command early but never drop a bound.
fn grammar(words: &[Word]) -> bool {
    let mut cursor = Cursor { words, at: 0 };
    let prefix = cursor.eat("-q")
        && cursor.eat("--globoff")
        && cursor.eat("--max-time")
        && cursor.number(300)
        && cursor.eat("--fail")
        && cursor.eat("--silent")
        && cursor.eat("--show-error");
    if !prefix {
        return false;
    }
    if cursor.eat("--retry") {
        if !cursor.number(5) {
            return false;
        }
        cursor.eat("--retry-all-errors");
        if !(cursor.eat("--retry-max-time") && cursor.number(300)) {
            return false;
        }
    }
    cursor.eat("--location");
    while cursor.eat("--header") {
        if !cursor.value() {
            return false;
        }
    }
    for option in ["--user-agent", "--output"] {
        if cursor.eat(option) && !cursor.value() {
            return false;
        }
    }
    cursor.eat("--") && cursor.value() && cursor.at == words.len()
}

/// `marks` with each closed `${{ }}` expression replaced by its single-quoted
/// literals, joined, as GitHub would join them in `${{ 'c' }}url`; `None` when
/// `marks` holds no closed expression, so the joined view would be `marks` again.
fn literal(marks: &[Mark]) -> Option<Vec<Mark>> {
    let mut out = Vec::with_capacity(marks.len());
    let mut joined = false;
    let mut at = 0_usize;
    while let Some(mark) = marks.get(at).copied() {
        if let Some((strings, after)) = expression(marks, at) {
            out.extend(strings);
            joined = true;
            at = after;
        } else {
            out.push(mark);
            at = at.saturating_add(1);
        }
    }
    joined.then_some(out)
}

/// The joined single-quoted literals of the `${{ }}` expression at `at`, and the
/// index after its `}}`; `None` where no closed expression starts there.
fn expression(marks: &[Mark], at: usize) -> Option<(Vec<Mark>, usize)> {
    if !matches!(
        *marks.get(at..at.saturating_add(3))?,
        [
            Mark { ch: '$', .. },
            Mark { ch: '{', .. },
            Mark { ch: '{', .. }
        ]
    ) {
        return None;
    }
    let mut strings = Vec::new();
    let mut quoted = false;
    let mut next = at.saturating_add(3);
    loop {
        let mark = marks.get(next).copied()?;
        let after = marks.get(next.saturating_add(1)).map(|peek| peek.ch);
        if quoted {
            if mark.ch != '\'' {
                strings.push(mark);
            } else if after == Some('\'') {
                strings.push(mark);
                next = next.saturating_add(1);
            } else {
                quoted = false;
            }
        } else if mark.ch == '\'' {
            quoted = true;
        } else if mark.ch == '}' && after == Some('}') {
            return Some((strings, next.saturating_add(2)));
        }
        next = next.saturating_add(1);
    }
}

/// Records the line of each word that a glob, brace list or extglob could turn
/// into a path with a `curl` part, in any case. Quotes and backslashes are dropped
/// first. A word too large to expand goes to `found.vast`.
fn globs(marks: &[Mark], found: &mut Hits) {
    let plain: Vec<Mark> = marks
        .iter()
        .filter(|mark| !matches!(mark.ch, '\'' | '"' | '\\'))
        .copied()
        .collect();
    let mut at = 0_usize;
    while let Some(first) = plain.get(at).copied() {
        let mut token: Vec<char> = Vec::new();
        let mut grouped = false;
        while let Some(mark) = plain.get(at).copied() {
            let open = at.saturating_add(1);
            if matches!(mark.ch, '?' | '*' | '+' | '@' | '!')
                && plain.get(open).is_some_and(|peek| peek.ch == '(')
            {
                let close = balanced(plain.iter().skip(open).map(|peek| peek.ch), '(', ')');
                if let Some(group) =
                    close.and_then(|offset| plain.get(at..=open.saturating_add(offset)))
                {
                    token.extend(group.iter().map(|peek| peek.ch));
                    at = at.saturating_add(group.len());
                    grouped = true;
                    continue;
                }
            }
            if mark.ch.is_whitespace() || matches!(mark.ch, ';' | '&' | '|' | '<' | '>' | '(' | ')')
            {
                break;
            }
            token.push(mark.ch);
            at = at.saturating_add(1);
        }
        if token.is_empty() {
            at = at.saturating_add(1);
            continue;
        }
        if !grouped && !token.iter().any(|ch| matches!(*ch, '{' | '*' | '?' | '[')) {
            continue;
        }
        match names_curl(token) {
            Reading::Clear => {}
            Reading::Curl => {
                found.curl.insert(first.line);
            }
            Reading::Vast => {
                found.vast.insert(first.line);
            }
        }
    }
}

/// Records the line of each backslash escape that decodes to a letter of the name.
fn escapes(marks: &[Mark], found: &mut BTreeSet<usize>) {
    let chars: Vec<char> = marks.iter().map(|mark| mark.ch).collect();
    for (at, mark) in marks.iter().enumerate() {
        if mark.ch == '\\'
            && let Some(rest) = chars.get(at.saturating_add(1)..)
            && FORMS.iter().any(|form| letter(rest, *form))
        {
            found.insert(mark.line);
        }
    }
}

/// Whether `rest` opens with the escape `form` at some digit count, decoding to
/// one of `curlCURL`.
fn letter(rest: &[char], (lead, radix, most): (&str, u32, usize)) -> bool {
    let skip = lead.chars().count();
    if !rest
        .get(..skip)
        .is_some_and(|head| head.iter().copied().eq(lead.chars()))
    {
        return false;
    }
    (1..=most).any(|count| {
        let Some(digits) = rest.get(skip..skip.saturating_add(count)) else { return false };
        let text: String = digits.iter().collect();
        digits.iter().all(|ch| ch.is_digit(radix))
            && matches!(u32::from_str_radix(&text, radix).ok().and_then(char::from_u32), Some(decoded) if "curlCURL".contains(decoded))
    })
}
