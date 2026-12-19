//! Whether a shell word with globs, brace lists or extglobs can name a `curl`.
//!
//! The word is expanded as bash would expand it before a command runs: brace lists
//! and letter sequences into each alternative, `@(..)` and `?(..)` into theirs,
//! `*(..)`, `+(..)` and `!(..)` into `*`. Each path part of each result is read as
//! a glob against the sixteen case spellings of the name (`component`).

use std::collections::BTreeMap;

/// Chars the words of one token may hold in all, counted as each word is made:
/// the bound on the words held at once and on the work.
const MOST_CHARS: usize = 1 << 16;

/// The longest token expanded. No expansion lengthens a word, so this also bounds
/// each word `group` scans.
const MOST_TOKEN: usize = 4096;

/// The length of the name.
const NAME_LEN: usize = 4;

/// The portable file name chars (POSIX.1-2017, 3.282): what a glob part is
/// weighed against to tell a part that aims at a name from one that asks for
/// files in general.
const FILENAME: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-";

/// What the expansions of one token hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reading {
    /// No path part that aims at the name.
    Clear,
    /// A path part that aims at the name.
    Curl,
    /// More than `MOST_TOKEN` chars, or expansions past `MOST_CHARS`: too large
    /// to read, so the line is refused with its own message.
    Vast,
}

/// The offset of the `close` that balances the `open` that `chars` starts with.
pub(super) fn balanced(
    chars: impl Iterator<Item = char>,
    open: char,
    close: char,
) -> Option<usize> {
    let mut depth = 0_usize;
    for (offset, ch) in chars.enumerate() {
        if ch == open {
            depth = depth.saturating_add(1);
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(offset);
            }
        }
    }
    None
}

/// Whether some expansion of `token` has a path part that aims at the name. A
/// token with no letter of the name, no `?`, `*` or `[`, and no `..` of a
/// sequence expands only to its own chars, so it is `Clear` unexpanded.
pub(super) fn names_curl(token: Vec<char>) -> Reading {
    let wild = token.iter().any(|ch| {
        matches!(
            *ch,
            'c' | 'u' | 'r' | 'l' | 'C' | 'U' | 'R' | 'L' | '?' | '*' | '['
        )
    });
    if !wild && !token.windows(2).any(|pair| pair == ['.', '.']) {
        return Reading::Clear;
    }
    if token.len() > MOST_TOKEN {
        return Reading::Vast;
    }
    let variants = variants();
    let mut spent = token.len();
    let mut pending = vec![token];
    while let Some(word) = pending.pop() {
        if let Some(found) = group(&word) {
            for alternative in &found.alternatives {
                let Some(spliced) = splice(&word, &found, alternative) else {
                    return Reading::Curl;
                };
                spent = spent.saturating_add(spliced.len().max(1));
                if spent > MOST_CHARS {
                    return Reading::Vast;
                }
                pending.push(spliced);
            }
        } else if word
            .split(|ch| *ch == '/')
            .any(|part| component(part, &variants))
        {
            return Reading::Curl;
        }
    }
    Reading::Clear
}

/// The most chars `slot` reads of a bracket expression or letter sequence.
pub(super) const MOST_SLOT: usize = 256;

/// A bracket expression or letter sequence read as one char of a word.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    /// For each place of the name, whether the slot takes its letter in either case.
    pub(super) places: [bool; 4],
    /// Whether it refuses a char of `FILENAME`: a slot that takes them all asks
    /// for files in general, as `*` does.
    pub(super) specific: bool,
    /// Its length in chars.
    pub(super) len: usize,
}

/// The bracket expression or letter sequence that opens `chars`; `None` where
/// `chars` opens neither within `MOST_SLOT` chars.
pub(super) fn slot(chars: &[char]) -> Option<Slot> {
    let window = chars.get(..chars.len().min(MOST_SLOT))?;
    match window.first().copied()? {
        '[' => {
            let (element, after) = bracket(window, 0)?;
            let mut found = stands(|ch| element.admits(ch), after);
            found.specific = found.specific || element.unknown();
            Some(found)
        }
        '{' => {
            let close = window.iter().position(|ch| *ch == '}')?;
            let letters = sequence(window.get(1..close)?)?;
            let admits = |ch: char| letters.iter().any(|one| one.first() == Some(&ch));
            Some(stands(admits, close.saturating_add(1)))
        }
        _ => None,
    }
}

/// The slot `len` chars long that takes the chars `admits` takes.
fn stands(admits: impl Fn(char) -> bool, len: usize) -> Slot {
    Slot {
        places: ['c', 'u', 'r', 'l'].map(|low| admits(low) || admits(low.to_ascii_uppercase())),
        specific: FILENAME.chars().any(|ch| !admits(ch)),
        len,
    }
}

/// A brace list or extglob group in a word.
#[derive(Debug)]
struct Group {
    /// The index of its first char.
    start: usize,
    /// The index of its last char.
    end: usize,
    /// The texts it expands to.
    alternatives: Vec<Vec<char>>,
}

/// `word` with `found` replaced by `alternative`.
fn splice(word: &[char], found: &Group, alternative: &[char]) -> Option<Vec<char>> {
    let head = word.get(..found.start)?;
    let tail = word.get(found.end.saturating_add(1)..)?;
    Some(
        head.iter()
            .chain(alternative)
            .chain(tail)
            .copied()
            .collect(),
    )
}

/// The first group in `word` that expands: an extglob, a brace list with a
/// top-level comma, or a sequence.
fn group(word: &[char]) -> Option<Group> {
    for (at, ch) in word.iter().copied().enumerate() {
        let open = at.saturating_add(1);
        if "?*+@!".contains(ch)
            && word.get(open).copied() == Some('(')
            && let Some(offset) = balanced(word.iter().copied().skip(open), '(', ')')
        {
            let end = open.saturating_add(offset);
            let mut alternatives = split_top(word.get(open.saturating_add(1)..end)?, '|');
            if ch == '?' {
                alternatives.push(Vec::new());
            } else if ch != '@' {
                alternatives = vec![vec!['*']];
            }
            return Some(Group {
                start: at,
                end,
                alternatives,
            });
        }
        if ch == '{'
            && let Some(offset) = balanced(word.iter().copied().skip(at), '{', '}')
        {
            let end = at.saturating_add(offset);
            let inner = word.get(open..end)?;
            let parts = split_top(inner, ',');
            if parts.len() > 1 {
                return Some(Group {
                    start: at,
                    end,
                    alternatives: parts,
                });
            }
            if let Some(alternatives) = sequence(inner) {
                return Some(Group {
                    start: at,
                    end,
                    alternatives,
                });
            }
        }
    }
    None
}

/// `inner` split at each `sep` outside braces and parentheses.
fn split_top(inner: &[char], sep: char) -> Vec<Vec<char>> {
    let mut parts = vec![Vec::new()];
    let mut depth = 0_usize;
    for ch in inner.iter().copied() {
        if ch == sep && depth == 0 {
            parts.push(Vec::new());
            continue;
        }
        if ch == '{' || ch == '(' {
            depth = depth.saturating_add(1);
        } else if ch == '}' || ch == ')' {
            depth = depth.saturating_sub(1);
        }
        if let Some(part) = parts.last_mut() {
            part.push(ch);
        }
    }
    parts
}

/// The texts a `{x..y}` or `{x..y..step}` sequence gives: every char between two
/// single letters, whatever the step. Integer ends give digits, which no letter of
/// the name matches, so they stay unexpanded.
fn sequence(inner: &[char]) -> Option<Vec<Vec<char>>> {
    let text: String = inner.iter().collect();
    let parts: Vec<&str> = text.split("..").collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    let (Some(low), Some(high)) = (parts.first().copied(), parts.get(1).copied()) else {
        return None;
    };
    let mut low_chars = low.chars();
    let mut high_chars = high.chars();
    if let (Some(from), None, Some(to), None) = (
        low_chars.next(),
        low_chars.next(),
        high_chars.next(),
        high_chars.next(),
    ) && from.is_ascii_alphabetic()
        && to.is_ascii_alphabetic()
    {
        let (least, most) = if from <= to { (from, to) } else { (to, from) };
        let range = u32::from(least)..=u32::from(most);
        return Some(
            range
                .filter_map(char::from_u32)
                .map(|ch| vec![ch])
                .collect(),
        );
    }
    None
}

/// The sixteen spellings of the name in upper and lower case.
fn variants() -> Vec<[char; 4]> {
    let mut out = Vec::with_capacity(16);
    for first in ['c', 'C'] {
        for second in ['u', 'U'] {
            for third in ['r', 'R'] {
                for fourth in ['l', 'L'] {
                    out.push([first, second, third, fourth]);
                }
            }
        }
    }
    out
}

/// Whether the path part `part`, read as a glob, aims at the name: it holds a
/// `Malformed` member, or it matches one of `variants` and is not `general`.
/// Each element but `*` takes exactly one char, so a part with more than four of
/// them matches no four-char name.
fn component(part: &[char], variants: &[[char; 4]]) -> bool {
    let elements = pattern(part);
    let fixed = elements
        .iter()
        .filter(|element| !matches!(**element, Element::Star))
        .count();
    elements.iter().any(Element::malformed)
        || (fixed <= NAME_LEN
            && variants
                .iter()
                .any(|variant| matches_all(&elements, variant))
            && (elements.iter().any(Element::unknown) || general(&elements) != Some(true)))
}

/// Whether the glob `elements` matches at least half of the four-char names over
/// `FILENAME`, as `*` and `*[!0-9a-f]*` do. Such a part asks the filesystem for
/// files in general: the file it names is set by the directory, not by the glob,
/// which `bounded_fetch.rs` declares. The names are counted four chars at a time
/// over the sets of glob places a prefix can reach, with a run of `*` read as one
/// and one char standing for each class of chars the elements take alike.
fn general(elements: &[Element]) -> Option<bool> {
    let mut kept: Vec<&Element> = Vec::new();
    for element in elements {
        let repeat = matches!(*element, Element::Star)
            && kept
                .last()
                .is_some_and(|last| matches!(**last, Element::Star));
        if !repeat {
            kept.push(element);
        }
    }
    let mut classes: BTreeMap<Vec<bool>, (char, u64)> = BTreeMap::new();
    for ch in FILENAME.chars() {
        let sign = kept.iter().map(|element| element.admits(ch)).collect();
        let entry = classes.entry(sign).or_insert((ch, 0));
        entry.1 = entry.1.saturating_add(1);
    }
    let mut start = vec![false; kept.len().saturating_add(1)];
    *start.first_mut()? = true;
    let mut sets = BTreeMap::from([(close(&kept, start), 1_u64)]);
    for _ in 0..4 {
        let mut next: BTreeMap<Vec<bool>, u64> = BTreeMap::new();
        for (set, count) in &sets {
            for &(ch, size) in classes.values() {
                let after = step(&kept, set, ch);
                if after.contains(&true) {
                    let cell = next.entry(after).or_insert(0);
                    *cell = cell.saturating_add(count.saturating_mul(size));
                }
            }
        }
        sets = next;
    }
    let matched = sets
        .iter()
        .filter(|&(set, _)| set.last() == Some(&true))
        .fold(0_u64, |sum, (_, count)| sum.saturating_add(*count));
    let chars = classes
        .values()
        .fold(0_u64, |sum, class| sum.saturating_add(class.1));
    Some(matched.saturating_mul(2) >= chars.checked_pow(4)?)
}

/// The glob places `kept` reaches from `set` on reading `ch`: a `*` keeps its
/// place, any other element that takes `ch` moves past itself.
fn step(kept: &[&Element], set: &[bool], ch: char) -> Vec<bool> {
    let mut next = vec![false; set.len()];
    for (at, element) in kept.iter().enumerate() {
        if set.get(at) != Some(&true) {
            continue;
        }
        let to = if matches!(**element, Element::Star) {
            at
        } else if element.admits(ch) {
            at.saturating_add(1)
        } else {
            continue;
        };
        if let Some(cell) = next.get_mut(to) {
            *cell = true;
        }
    }
    close(kept, next)
}

/// `set` with the place after each reached `*` added, as a `*` may take no chars.
fn close(kept: &[&Element], mut set: Vec<bool>) -> Vec<bool> {
    for (at, element) in kept.iter().enumerate() {
        if matches!(**element, Element::Star)
            && set.get(at) == Some(&true)
            && let Some(cell) = set.get_mut(at.saturating_add(1))
        {
            *cell = true;
        }
    }
    set
}

/// One element of a glob.
#[derive(Debug)]
enum Element {
    /// `*`: any run of chars.
    Star,
    /// `?`: any one char.
    Any,
    /// One literal char.
    Lit(char),
    /// A bracket expression.
    Class {
        /// It opened with `!` or `^`.
        negated: bool,
        /// Its members.
        items: Vec<Item>,
    },
}

/// One member of a bracket expression.
#[derive(Clone, Copy, Debug)]
enum Item {
    /// One char.
    Single(char),
    /// A range of chars, ends included.
    Range(char, char),
    /// A `[:class:]` bash names, with its ASCII members.
    Posix(fn(&char) -> bool),
    /// A `[:..:]`, `[=..=]` or `[...]` form this reader does not pin to its
    /// chars. Its bracket admits every char in either polarity and aims at the
    /// name, so no reading bash gives the form hides one (`MUST_HIT`).
    Unknown,
    /// A form bash bounds two ways (`member`): the whole path part aims.
    Malformed,
}

impl Item {
    /// Whether the member holds `ch`.
    fn holds(self, ch: char) -> bool {
        match self {
            Item::Single(want) => want == ch,
            Item::Range(low, high) => (low..=high).contains(&ch),
            Item::Posix(member) => member(&ch),
            Item::Unknown | Item::Malformed => true,
        }
    }
}

impl Element {
    /// Whether the element is a bracket expression holding an `Unknown` or a
    /// `Malformed` member.
    fn unknown(&self) -> bool {
        match *self {
            Element::Star | Element::Any | Element::Lit(_) => false,
            Element::Class { ref items, .. } => items
                .iter()
                .any(|item| matches!(*item, Item::Unknown | Item::Malformed)),
        }
    }

    /// Whether the element is a bracket expression holding a `Malformed` member.
    fn malformed(&self) -> bool {
        match *self {
            Element::Star | Element::Any | Element::Lit(_) => false,
            Element::Class { ref items, .. } => {
                items.iter().any(|item| matches!(*item, Item::Malformed))
            }
        }
    }

    /// Whether a one-char element admits `ch`. A bracket holding an `Unknown` or
    /// a `Malformed` member admits every char, negated or not.
    fn admits(&self, ch: char) -> bool {
        match *self {
            Element::Star | Element::Any => true,
            Element::Lit(want) => want == ch,
            Element::Class { negated, ref items } => {
                self.unknown() || items.iter().any(|item| item.holds(ch)) != negated
            }
        }
    }
}

/// `part` as glob elements; a `[` with no closing `]` is a literal.
fn pattern(part: &[char]) -> Vec<Element> {
    let mut out = Vec::new();
    let mut at = 0_usize;
    while let Some(ch) = part.get(at).copied() {
        let next = at.saturating_add(1);
        let (element, after) = match ch {
            '*' => (Element::Star, next),
            '?' => (Element::Any, next),
            '[' => match bracket(part, at) {
                Some(found) => found,
                None => (Element::Lit('['), next),
            },
            _ => (Element::Lit(ch), next),
        };
        out.push(element);
        at = after;
    }
    out
}

/// The class bash names `name`, by the ASCII members it holds in the C locale.
fn posix(name: &[char]) -> Item {
    let name: String = name.iter().collect();
    let member: fn(&char) -> bool = match name.as_str() {
        "alnum" => char::is_ascii_alphanumeric,
        "alpha" => char::is_ascii_alphabetic,
        "ascii" => char::is_ascii,
        "blank" => |ch| matches!(*ch, ' ' | '\t'),
        "cntrl" => char::is_ascii_control,
        "digit" => char::is_ascii_digit,
        "graph" => char::is_ascii_graphic,
        "lower" => char::is_ascii_lowercase,
        "print" => |ch| ch.is_ascii_graphic() || *ch == ' ',
        "punct" => char::is_ascii_punctuation,
        "space" => |ch| ch.is_ascii_whitespace() || *ch == '\u{b}',
        "upper" => char::is_ascii_uppercase,
        "word" => |ch| ch.is_ascii_alphanumeric() || *ch == '_',
        "xdigit" => char::is_ascii_hexdigit,
        _ => return Item::Unknown,
    };
    Item::Posix(member)
}

/// How a member of a bracket expression joins a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Join {
    /// A plain char: a range end.
    Plain,
    /// A `[.c.]`: a range end bash compares by the locale collation.
    Symbol,
    /// A `[:name:]` or `[=c=]`: never a range end.
    Never,
}

/// The name inside the `[:..:]`, `[=..=]` or `[....]` whose `[` is at `at`,
/// and the index after its close; `None` where it never closes.
fn form(part: &[char], at: usize, kind: char) -> Option<(&[char], usize)> {
    let body = at.saturating_add(2);
    let close = (body..part.len()).find(|pos| {
        part.get(*pos).copied() == Some(kind)
            && part.get(pos.saturating_add(1)).copied() == Some(']')
    })?;
    Some((part.get(body..close)?, close.saturating_add(2)))
}

/// The member at `at` of a bracket expression, how it joins a range, and the
/// index after it. bash reads `[:name:]` as a class, and one char in `[=c=]` or
/// `[.c.]` as that char. A class it does not name and a symbol of more chars are
/// `Unknown`; a form that never closes, or an `[=..=]` not of one char, is one
/// bash bounds differently as it matches and as it skips, so it is `Malformed`.
fn member(part: &[char], at: usize) -> Option<(Item, Join, usize)> {
    let ch = part.get(at).copied()?;
    let after = at.saturating_add(1);
    let opens = part.get(after).copied().filter(|_| ch == '[');
    let Some(kind @ (':' | '=' | '.')) = opens else {
        return Some((Item::Single(ch), Join::Plain, after));
    };
    let Some((name, end)) = form(part, at, kind) else {
        return Some((Item::Malformed, Join::Never, after));
    };
    let item = match (kind, name) {
        (':', _) => posix(name),
        (_, &[one]) => Item::Single(one),
        ('=', _) => Item::Malformed,
        _ => Item::Unknown,
    };
    let join = if kind == '.' {
        Join::Symbol
    } else {
        Join::Never
    };
    Some((item, join, end))
}

/// The range `low`-`high`. bash compares plain ASCII ends by code point under
/// `globasciiranges`, its default; ends of two kinds (case, digit, other) or
/// past ASCII, or a `[.c.]` end it compares by collation, are `Unknown`. An
/// `[:name:]` or `[=c=]` end is a `[` bash reads as it matches and nests as it
/// skips, so it is `Malformed`.
fn range(low: Item, low_join: Join, high: Item, high_join: Join) -> Item {
    let kind = |ch: char| {
        if ch.is_ascii_lowercase() {
            1_u8
        } else if ch.is_ascii_uppercase() {
            2
        } else if ch.is_ascii_digit() {
            3
        } else {
            0
        }
    };
    match (low, high) {
        _ if high_join == Join::Never || matches!(high, Item::Malformed) => Item::Malformed,
        (Item::Single(start), Item::Single(stop))
            if low_join == Join::Plain
                && high_join == Join::Plain
                && kind(start) != 0
                && kind(start) == kind(stop) =>
        {
            Item::Range(start, stop)
        }
        _ => Item::Unknown,
    }
}

/// The bracket expression at the `[` at `at`, and the index after its `]`. A
/// `Malformed` member ends the read there, as the part it stands in aims.
fn bracket(part: &[char], at: usize) -> Option<(Element, usize)> {
    let mut next = at.saturating_add(1);
    let negated = matches!(part.get(next).copied(), Some('!' | '^'));
    if negated {
        next = next.saturating_add(1);
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        if part.get(next).copied()? == ']' && !first {
            return Some((Element::Class { negated, items }, next.saturating_add(1)));
        }
        first = false;
        let (low, low_join, after) = member(part, next)?;
        next = after;
        let top = next.saturating_add(1);
        let item = if low_join != Join::Never
            && part.get(next).copied() == Some('-')
            && part.get(top).is_some_and(|ch| *ch != ']')
        {
            let (high, high_join, end) = member(part, top)?;
            next = end;
            range(low, low_join, high, high_join)
        } else {
            low
        };
        if matches!(item, Item::Malformed) {
            let items = vec![Item::Malformed];
            return Some((Element::Class { negated, items }, next));
        }
        items.push(item);
    }
}

/// Whether the glob `elements` matches the four chars of `text` whole.
fn matches_all(elements: &[Element], text: &[char; 4]) -> bool {
    let mut reach = [true, false, false, false, false];
    for element in elements {
        let mut next = [false; 5];
        if matches!(*element, Element::Star) {
            let mut seen = false;
            for (slot, was) in next.iter_mut().zip(reach) {
                seen = seen || was;
                *slot = seen;
            }
        } else {
            for (slot, (was, ch)) in next.iter_mut().skip(1).zip(reach.iter().zip(text)) {
                *slot = *was && element.admits(*ch);
            }
        }
        reach = next;
    }
    reach.last() == Some(&true)
}
