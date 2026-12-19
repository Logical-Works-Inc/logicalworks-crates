//! Whether a shell word with globs, brace lists or extglobs can name a `curl`.
//!
//! The word is expanded as bash would expand it before a command runs: brace lists
//! and letter sequences into each alternative, `@(..)` and `?(..)` into theirs,
//! `*(..)`, `+(..)` and `!(..)` into `*`. Each path part of each result is read as
//! a glob against the sixteen case spellings of the name (`component`).

/// Words one token may expand to, counted as they are made, before it counts as
/// naming the name: the bound on both the work and the words held at once.
const MOST_STEPS: usize = 4096;

/// Four-char words that share no letter with the name at any place, in both cases.
const UNRELATED: [[char; 4]; 6] = [
    ['z', 'z', 'z', 'z'],
    ['k', 'k', 'k', 'k'],
    ['w', 'x', 'y', 'z'],
    ['g', 'j', 'm', 'p'],
    ['Z', 'Z', 'Z', 'Z'],
    ['K', 'Q', 'X', 'J'],
];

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

/// Whether some expansion of `token` has a path part a `curl` matches. A word
/// whose expansion passes `MOST_STEPS` counts as a match.
pub(super) fn names_curl(token: Vec<char>) -> bool {
    let variants = variants();
    let mut pending = vec![token];
    let mut steps = 0_usize;
    while let Some(word) = pending.pop() {
        steps = steps.saturating_add(1);
        if steps > MOST_STEPS {
            return true;
        }
        if let Some(found) = group(&word) {
            steps = steps.saturating_add(found.alternatives.len());
            if steps > MOST_STEPS {
                return true;
            }
            for alternative in &found.alternatives {
                match splice(&word, &found, alternative) {
                    Some(spliced) => pending.push(spliced),
                    None => return true,
                }
            }
        } else if word
            .split(|ch| *ch == '/')
            .any(|part| component(part, &variants))
        {
            return true;
        }
    }
    false
}

/// The most chars `slot` reads of a bracket expression or letter sequence.
pub(super) const MOST_SLOT: usize = 256;

/// A bracket expression or letter sequence read as one char of a word.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    /// For each place of the name, whether the slot takes its letter in either case.
    pub(super) places: [bool; 4],
    /// Whether it refuses a char of `UNRELATED`: a slot that takes them all asks
    /// for files in general, as `component` reads it.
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
            Some(stands(|ch| element.admits(ch), after))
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
        specific: UNRELATED.iter().flatten().any(|ch| !admits(*ch)),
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

/// Whether the path part `part`, read as a glob, aims at the name: it matches one
/// of `variants` and misses one of `UNRELATED`. A part that matches every
/// `UNRELATED` word, such as `*` or `*[!0-9a-f]*`, asks the filesystem for files in
/// general, which `bounded_fetch.rs` declares.
fn component(part: &[char], variants: &[[char; 4]]) -> bool {
    let elements = pattern(part);
    variants
        .iter()
        .any(|variant| matches_all(&elements, variant))
        && !UNRELATED.iter().all(|word| matches_all(&elements, word))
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
    /// A `[:class:]`, read as every char.
    Every,
}

impl Item {
    /// Whether the member holds `ch`.
    fn holds(self, ch: char) -> bool {
        match self {
            Item::Single(want) => want == ch,
            Item::Range(low, high) => (low..=high).contains(&ch),
            Item::Every => true,
        }
    }
}

impl Element {
    /// Whether a one-char element admits `ch`.
    fn admits(&self, ch: char) -> bool {
        match *self {
            Element::Star | Element::Any => true,
            Element::Lit(want) => want == ch,
            Element::Class { negated, ref items } => {
                items.iter().any(|item| item.holds(ch)) != negated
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

/// Where the `[:class:]` that opens at `at` closes.
fn class_end(part: &[char], at: usize) -> Option<usize> {
    if part.get(at.saturating_add(1)).copied() != Some(':') {
        return None;
    }
    (at.saturating_add(2)..part.len()).find(|pos| {
        part.get(*pos).copied() == Some(':')
            && part.get(pos.saturating_add(1)).copied() == Some(']')
    })
}

/// The bracket expression at the `[` at `at`, and the index after its `]`.
fn bracket(part: &[char], at: usize) -> Option<(Element, usize)> {
    let mut next = at.saturating_add(1);
    let negated = matches!(part.get(next).copied(), Some('!' | '^'));
    if negated {
        next = next.saturating_add(1);
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        let ch = part.get(next).copied()?;
        if ch == ']' && !first {
            return Some((Element::Class { negated, items }, next.saturating_add(1)));
        }
        first = false;
        if ch == '['
            && let Some(close) = class_end(part, next)
        {
            items.push(Item::Every);
            next = close.saturating_add(2);
            continue;
        }
        let dash = part.get(next.saturating_add(1)).copied() == Some('-');
        match part.get(next.saturating_add(2)).copied() {
            Some(top) if dash && top != ']' => {
                items.push(Item::Range(ch, top));
                next = next.saturating_add(3);
            }
            Some(_) | None => {
                items.push(Item::Single(ch));
                next = next.saturating_add(1);
            }
        }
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
