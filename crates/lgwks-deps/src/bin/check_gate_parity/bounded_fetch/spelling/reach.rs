//! A forward scan for the name across every reading of quotes and expansions.
//!
//! At each char the scan holds the prefixes of the name that some reading of the
//! text before it has spelled. A reading may drop a char bash can turn into
//! nothing (a quote, a backslash, a `$`, `*`, a brace or parenthesis, the `@` or
//! `?` of an extglob); skip a `$name`, or a `${}` parameter with its operators; let
//! `?`, a bracket expression or a letter sequence stand for one letter, and `*` or
//! an extglob for several; or jump from an opener (`(`, `|`, `{`, `,`, a backtick,
//! the `/` of `${x/p/r}`) to just after any later char that can close it. Any later
//! closer counts, not only the one a parser pairs with the opener, so a quote that
//! a parser misreads can't hide a name; the price is hits a parser would not give.
//! A reading names `curl` only when `SURE` of its letters come from literal text or
//! a slot that asks for them: `c*l` is a hit, while `*l` and `c*` ask for files in
//! general and would make every glob near a stray letter a hit.
//! The work is linear in the text: each char is read once per state, a name or
//! operator run once per `$`, and a slot at most `glob::MOST_SLOT` chars.

use std::collections::{BTreeMap, BTreeSet};

use super::super::glob::{MOST_SLOT, slot};
use super::{Mark, blank, name_len};

/// The name in lower case.
const NAME: [char; 4] = ['c', 'u', 'r', 'l'];

/// The letter counts a state can hold, from none to the whole name.
const ROW: usize = NAME.len().saturating_add(1);

/// Whether a reading may drop `ch`: quoting, escaping, the `$` of `$''`, and the
/// `*`, braces, parentheses and backtick that can vanish between letters. A `[`,
/// `]`, `,` or lone `?` never vanishes in bash, so reading one as gone would find
/// names in every regular expression.
fn dropped(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '"' | '\'' | '$' | '(' | ')' | '{' | '}' | '*' | '`'
    )
}

/// Whether `ch` is an extglob mark a reading may drop when a `(` follows.
fn extglob_mark(ch: char) -> bool {
    matches!(ch, '@' | '?')
}

/// Whether `ch` is an operator char of `${x:-w}`, `${x:=w}`, `${x:+w}`, `${x#p}`,
/// `${x%p}`, `${x/p/r}`, `${x^}`, `${x,}` or `${x~}`, skipped after the parameter.
fn operator(ch: char) -> bool {
    matches!(
        ch,
        ':' | '-' | '=' | '+' | '#' | '%' | '/' | '^' | ',' | '~'
    )
}

/// Whether `ch` is a special parameter of `$@` and `${@}`.
fn special(ch: char) -> bool {
    matches!(ch, '@' | '*' | '#' | '?' | '$' | '!' | '-')
}

/// The chars a jump lands after.
const CLOSERS: [char; 7] = [')', '|', '}', ',', '`', ']', '/'];

/// The count of specific letters that makes a reading name `curl`: `*l` or `c*`
/// asks for files in general, as `glob::component` reads `*`, and `c*l` does not.
const SURE: usize = 2;

/// Whether `Scan::read` or the start of a name acts on `ch`: a letter of the name
/// in either case, a char `dropped` or `extglob_mark` takes, or an opener. Any other char
/// ends every reading that stands before it, so the scan passes it with no work.
fn acts(ch: char) -> bool {
    matches!(
        ch,
        'c' | 'C'
            | 'u'
            | 'U'
            | 'r'
            | 'R'
            | 'l'
            | 'L'
            | '\\'
            | '"'
            | '\''
            | '$'
            | '('
            | ')'
            | '{'
            | '}'
            | '*'
            | '`'
            | '@'
            | '?'
            | '|'
            | ','
            | '['
            | '!'
            | '+'
    )
}

/// Whether `ch` changes the scan when no state is held just before it: a closer
/// lands the states waiting on it, and a `c` or a char `acts` on that is no
/// other letter of the name starts a reading. A `u`, `r` or `l` starts none, as
/// the name's first letter is a `c` (`stirs_is_what_the_scan_acts_on`).
fn stirs(ch: char) -> bool {
    matches!(
        ch,
        'c' | 'C'
            | '\\'
            | '"'
            | '\''
            | '$'
            | '('
            | ')'
            | '{'
            | '}'
            | '*'
            | '`'
            | '@'
            | '?'
            | '|'
            | ','
            | '['
            | ']'
            | '!'
            | '+'
            | '/'
    )
}

/// The rows of `Cells`: no specific letter up to `SURE`.
const RANKS: usize = SURE.saturating_add(1);

/// For each state, the latest line of the `c` of a reading that holds it; a state
/// of no letters takes the line of the char it stands before. Row `n` holds the
/// states with `n` specific letters, the last row `SURE` or more.
type Cells = [[Option<usize>; ROW]; RANKS];

/// What a reading has matched: a count of the name's letters, and how many of
/// them, up to `SURE`, came from a literal letter or from a slot that refuses a char
/// of `glob::FILENAME`. A reading with fewer asks for files in general.
#[derive(Clone, Copy)]
struct State {
    /// The letters of the name matched.
    letters: usize,
    /// The letters a literal letter or a specific slot matched, up to `SURE`.
    specific: usize,
}

impl State {
    /// The state one letter on, with one more specific letter when `specific` is.
    fn on(self, specific: bool) -> Self {
        Self {
            letters: self.letters.saturating_add(1),
            specific: self
                .specific
                .saturating_add(usize::from(specific))
                .min(SURE),
        }
    }
}

/// The cell of `state` in `cells`.
fn cell(cells: &mut Cells, state: State) -> Option<&mut Option<usize>> {
    cells.get_mut(state.specific)?.get_mut(state.letters)
}

/// Calls `visit` with each state `cells` holds and its line, row by row.
fn each(cells: &Cells, mut visit: impl FnMut(State, usize)) {
    for (specific, row) in cells.iter().enumerate() {
        for (letters, line) in row.iter().enumerate() {
            if let Some(line) = *line {
                visit(State { letters, specific }, line);
            }
        }
    }
}

/// Records the line of the `c` of each name some reading of `marks` spells.
pub(super) fn hits(marks: &[Mark], found: &mut BTreeSet<usize>) {
    let mut scan = Scan::new(marks, found);
    for (at, mark) in marks.iter().enumerate() {
        if scan.reach.is_empty() && !stirs(mark.ch) {
            continue;
        }
        scan.step(at, *mark);
    }
}

/// The state of a reading that has matched nothing.
const START: State = State {
    letters: 0,
    specific: 0,
};

/// Keeps the later of the line in `cell` and `line`.
fn keep(cell: &mut Option<usize>, line: usize) {
    *cell = (*cell).max(Some(line));
}

/// Where a reading of the `${}` whose body starts at `at` goes on: past a `!` or
/// `#` prefix, the name, number or special parameter, and the operator chars. Also
/// whether those hold a `/`, whose pattern a reading skips to a later `/`.
fn parameter(chars: &[char], at: usize) -> (usize, bool) {
    let mut end = at;
    if matches!(chars.get(end).copied(), Some('!' | '#')) {
        end = end.saturating_add(1);
    }
    let word = chars
        .iter()
        .skip(end)
        .take_while(|ch| ch.is_ascii_alphanumeric() || **ch == '_')
        .count();
    end = end.saturating_add(word);
    if word == 0 && chars.get(end).copied().is_some_and(special) {
        end = end.saturating_add(1);
    }
    let mut replaces = false;
    while let Some(ch) = chars.get(end).copied().filter(|ch| operator(*ch)) {
        replaces = replaces || ch == '/';
        end = end.saturating_add(1);
    }
    (end, replaces)
}

/// The scan of one text.
struct Scan<'found> {
    /// The text.
    chars: Vec<char>,
    /// For each index a reading reaches, the states it holds just before its char,
    /// kept only while some state is live so the table is as small as the live
    /// readings. The general state of no letters means a reading stands at the
    /// start of a path part there, where a glob can stand for the first letters.
    reach: BTreeMap<usize, Cells>,
    /// For each of `CLOSERS`, the states that land just after any later one of it.
    waiting: [Cells; CLOSERS.len()],
    /// The lines of the names found.
    found: &'found mut BTreeSet<usize>,
}

impl<'found> Scan<'found> {
    /// The scan of `marks` before its first char.
    fn new(marks: &[Mark], found: &'found mut BTreeSet<usize>) -> Self {
        Self {
            chars: marks.iter().map(|mark| mark.ch).collect(),
            reach: BTreeMap::new(),
            waiting: [[[None; ROW]; RANKS]; CLOSERS.len()],
            found,
        }
    }

    /// Reads `mark`, the char at `at`: lands the states waiting on it, takes the
    /// states held before it and takes each step they and a fresh reading make.
    fn step(&mut self, at: usize, mark: Mark) {
        self.land(at, mark.ch);
        let carried = self.take(at);
        if !acts(mark.ch) {
            return;
        }
        let mut held = [[None; ROW]; RANKS];
        let reached = carried.is_some();
        if let Some(cells) = carried {
            held = cells;
        }
        let Some(first) = cell(&mut held, START) else {
            return;
        };
        let fresh = first.is_some() || self.opens(at);
        *first = fresh.then_some(mark.line);
        if !fresh && mark.ch.eq_ignore_ascii_case(&'c') {
            self.hold(at.saturating_add(1), START.on(true), mark.line);
        }
        if reached {
            each(&held, |state, line| {
                let line = if state.letters == 0 { mark.line } else { line };
                self.read(at, mark.ch, state, line);
            });
        } else if fresh {
            self.read(at, mark.ch, START, mark.line);
        }
    }

    /// Holds `state` just before the char at `at`, or records `line` once the
    /// state is the whole name with `SURE` specific letters.
    fn hold(&mut self, at: usize, state: State, line: usize) {
        if state.letters >= NAME.len() {
            if state.specific >= SURE {
                self.found.insert(line);
            }
        } else if at <= self.chars.len()
            && let Some(one) = cell(self.reach.entry(at).or_insert([[None; ROW]; RANKS]), state)
        {
            keep(one, line);
        }
    }

    /// Takes the states held just before the char at `at`, dropping any held
    /// before an earlier char, which no reading can reach again.
    fn take(&mut self, at: usize) -> Option<Cells> {
        let mut taken = None;
        while let Some(entry) = self.reach.first_entry().filter(|entry| *entry.key() <= at) {
            let here = *entry.key() == at;
            let cells = entry.remove();
            if here {
                taken = Some(cells);
            }
        }
        taken
    }

    /// Lands each state waiting on the char `ch` at `at` just after it. No closer
    /// is a letter, digit or blank, so those chars pass with no lookup.
    fn land(&mut self, at: usize, ch: char) {
        if ch.is_ascii_alphanumeric() || blank(ch) {
            return;
        }
        let Some(cells) = CLOSERS
            .iter()
            .position(|one| *one == ch)
            .and_then(|index| self.waiting.get(index).copied())
        else {
            return;
        };
        each(&cells, |state, line| {
            self.hold(at.saturating_add(1), state, line)
        });
    }

    /// Makes `state` wait for any later one of `closers`.
    fn wait(&mut self, closers: &[char], state: State, line: usize) {
        for closer in closers {
            if let Some(one) = CLOSERS
                .iter()
                .position(|each| each == closer)
                .and_then(|index| self.waiting.get_mut(index))
                .and_then(|cells| cell(cells, state))
            {
                keep(one, line);
            }
        }
    }

    /// Whether a path part can start at `at`: the text starts there, or the char
    /// before it is no letter, digit, `.`, `_` or `-`.
    fn opens(&self, at: usize) -> bool {
        at.checked_sub(1)
            .and_then(|prev| self.chars.get(prev))
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || matches!(*ch, '.' | '_' | '-')))
    }

    /// Every step a reading holding `state` takes at the char `ch` at `at`.
    fn read(&mut self, at: usize, ch: char, state: State, line: usize) {
        let next = at.saturating_add(1);
        if NAME.get(state.letters).copied() == Some(ch.to_ascii_lowercase()) {
            self.hold(next, state.on(true), line);
        }
        let extglob = self.chars.get(next).copied() == Some('(');
        if dropped(ch) || (extglob && extglob_mark(ch)) {
            self.hold(next, state, line);
        }
        match ch {
            '$' => self.dollar(at, state, line),
            '(' => self.wait(&[')', '|'], state, line),
            '|' => self.wait(&[')'], state, line),
            ',' => self.wait(&['}'], state, line),
            '`' => self.wait(&['`'], state, line),
            '{' | '[' => self.group(at, ch, state, line),
            '?' => self.hold(next, state.on(false), line),
            '*' => self.wild(next, state, line),
            '!' | '+' if extglob => self.wild(next, state, line),
            _ => {}
        }
    }

    /// The skips of the expansion at the `$` at `at`: a `$name`, a `$` with one
    /// digit or special parameter, or a `${}` parameter with its operators.
    fn dollar(&mut self, at: usize, state: State, line: usize) {
        let after = at.saturating_add(1);
        let Some(first) = self.chars.get(after).copied() else {
            return;
        };
        if first == '{' {
            let (end, replaces) = parameter(&self.chars, after.saturating_add(1));
            self.hold(end, state, line);
            if replaces {
                self.wait(&['/'], state, line);
            }
        } else if first.is_ascii_digit() || special(first) {
            self.hold(after.saturating_add(1), state, line);
        } else if let Some(rest) = self.chars.get(after..) {
            let name = name_len(rest);
            if name > 0 {
                self.hold(after.saturating_add(name), state, line);
            }
        }
    }

    /// The readings of the `{` or `[` at `at`: a brace group vanishes up to any
    /// later `}` or `,`, and a letter sequence or bracket expression stands for the
    /// next letter. A `[` whose `]` lies past `MOST_SLOT` chars stands for any
    /// letter, read as specific, up to any later `]`.
    fn group(&mut self, at: usize, ch: char, state: State, line: usize) {
        if ch == '{' {
            self.wait(&['}', ','], state, line);
        }
        let Some(rest) = self.chars.get(at..) else {
            return;
        };
        let long = rest.len() > MOST_SLOT;
        match slot(rest) {
            Some(found) => {
                if found.places.get(state.letters).copied() == Some(true) {
                    self.hold(at.saturating_add(found.len), state.on(found.specific), line);
                }
            }
            None if ch == '[' && long => {
                self.wait(&[']'], state.on(true), line);
            }
            None => {}
        }
    }

    /// Lets the `*` or extglob ending just before `next` stand for any run of the
    /// name's letters, at least one where `state` has none.
    fn wild(&mut self, next: usize, state: State, line: usize) {
        for letters in state.letters.max(1)..=NAME.len() {
            self.hold(next, State { letters, ..state }, line);
        }
    }
}

#[cfg(test)]
mod tests;
