//! What the text of a shipped macro would load, wherever the macro puts it:
//! `include!(..)`, `mod x;` and `#[path = ".."]`.
//!
//! A repetition is read as if it stood there once, and what surrounds it also as
//! if it did not: `$(use $n;)*` ends no attribute before it.

use std::ops::Range;

use super::base_name;
use super::reading::{Reading, written};
use crate::scan::cfg;
use crate::scan::syntax::{self, Tok};

/// What the attributes just read say of the `mod` they are above. One that
/// excuses is held with the number of repetitions around it, because one written
/// above a repetition is above its first round alone.
#[derive(Clone, Copy, Default)]
struct Above {
    /// Where a `#[path]` is written, so the name below is no file's.
    pathed: Option<usize>,
    /// Whether one may be a `#[path]` only the macro knows.
    unknown: bool,
    /// Where a `cfg` leaves what comes next to a test build.
    test: Option<usize>,
}

impl Above {
    /// After a repetition with this `before` it, which may not have stood there.
    fn after(self, before: Self) -> Self {
        Self {
            pathed: before.pathed.filter(|_| self.pathed.is_some()),
            unknown: self.unknown || before.unknown,
            test: before.test.filter(|_| self.test.is_some()),
        }
    }

    /// After `token`: an item's end ends what is said of it, and only another
    /// attribute or a `pub` stands between a `cfg` and its `mod`.
    fn past(self, token: &Tok) -> Self {
        if token.punct() == Some(";") || token.is_brace() {
            return Self::default();
        }
        let between =
            token.punct() == Some("#") || token.ident() == Some("pub") || token.group().is_some();
        Self {
            test: self.test.filter(|_| between),
            ..self
        }
    }
}

/// The tokens of a macro's text with each repetition replaced by what it
/// repeats, and where each of those stood, outer first.
#[derive(Default)]
struct Flat<'k> {
    /// The tokens.
    tokens: Vec<&'k Tok>,
    /// The places of what was repeated; none is empty.
    repeats: Vec<Range<usize>>,
}

impl<'k> Flat<'k> {
    /// Append `tokens`. The text of a macro written inside another's arguments
    /// has `$` and a group for a repetition.
    fn push(&mut self, tokens: &'k [Tok]) {
        let mut dollar = false;
        for token in tokens {
            match *token {
                Tok::Repetition(ref inner) => self.repeat(inner),
                Tok::Group { ref inner, .. } if dollar => self.repeat(inner),
                Tok::Ident(_)
                | Tok::Punct(_)
                | Tok::Literal(_)
                | Tok::Group { .. }
                | Tok::Other => self.tokens.push(token),
            }
            dollar = token.punct() == Some("$");
        }
    }

    /// Append what one repetition repeats.
    fn repeat(&mut self, inner: &'k [Tok]) {
        let start = self.tokens.len();
        let slot = self.repeats.len();
        self.repeats.push(start..start);
        self.push(inner);
        let end = self.tokens.len();
        if start == end {
            self.repeats.truncate(slot);
        } else if let Some(repeat) = self.repeats.get_mut(slot) {
            repeat.end = end;
        }
    }

    /// Whether the token at `later` always stands where the one at `index` does.
    fn is_sure(&self, index: usize, later: usize) -> bool {
        let first = self.repeats.partition_point(|repeat| repeat.start <= index);
        let between = self.repeats.iter().skip(first);
        !between
            .take_while(|repeat| repeat.start <= later)
            .any(|repeat| repeat.contains(&later))
    }

    /// Whether the `mod` at `index` has a body, which then loads nothing itself.
    /// Only a brace right after the name is one: a macro may take any other text
    /// before a brace and still write `mod x;`. A name is `$` and an identifier
    /// where the grammar reads no metavariable.
    fn has_body(&self, index: usize) -> bool {
        let name = index.saturating_add(1);
        let dollar = self.tokens.get(name).and_then(|token| token.punct()) == Some("$");
        let after = name.saturating_add(if dollar { 2 } else { 1 });
        let brace = self.tokens.get(after).is_some_and(|token| token.is_brace());
        brace && self.is_sure(index, after)
    }
}

impl Reading {
    /// Read what a shipped macro's own text would load.
    pub(super) fn macro_text(&mut self, tokens: &[Tok]) {
        let mut flat = Flat::default();
        flat.push(tokens);
        let mut above = Above::default();
        // The repetitions this place is in: where each ends, and what was above.
        let mut open: Vec<(usize, Above)> = Vec::new();
        let mut repeats = flat.repeats.iter().peekable();
        for (index, &token) in flat.tokens.iter().enumerate() {
            while let Some((_, before)) = open.pop_if(|&mut (end, _)| end <= index) {
                above = above.after(before);
            }
            while let Some(repeat) = repeats.next_if(|repeat| repeat.start == index) {
                open.push((repeat.end, above));
            }
            let here = Some(open.len());
            let tested = above.test == here;
            let ahead = |offset: usize| flat.tokens.get(index.saturating_add(offset)).copied();
            let next = ahead(1);
            let next_punct = next.and_then(Tok::punct);
            match token.ident().map(syntax::unraw) {
                Some("mod") => {
                    if !tested && !flat.has_body(index) {
                        self.blind |= above.unknown;
                        self.macro_module(next, above.pathed == here);
                    }
                    above = Above::default();
                }
                Some("include") if next_punct == Some("!") => match ahead(2).and_then(Tok::group) {
                    Some(arguments) => self.include(None, arguments),
                    None => self.blind = true,
                },
                // The macro's name handed on: what it includes is not here.
                Some("include") => {
                    let before = index.checked_sub(1).and_then(|at| flat.tokens.get(at));
                    let field = before.and_then(|token| token.punct()) == Some(".");
                    let labels = matches!(next_punct, Some("=" | ":" | "." | "::"));
                    self.blind |= !field && !labels;
                }
                _ => {}
            }
            if token.punct() == Some("#")
                && let Some(attribute) = next.and_then(Tok::group)
            {
                if !tested && self.macro_paths(attribute) {
                    above.pathed = here;
                }
                above.unknown |= may_be_path(attribute);
                if cfg::is_test_cfg(attribute) {
                    above.test = here;
                }
            }
            above = above.past(token);
            if let Some(inner) = token.group() {
                self.macro_text(inner);
            }
        }
    }

    /// Hold the files the `#[path]`s of an attribute in a macro's text name, and
    /// say whether there is one.
    fn macro_paths(&mut self, attribute: &[Tok]) -> bool {
        let mut paths = Vec::new();
        self.blind |= !path_values(attribute, &mut paths);
        let pathed = !paths.is_empty();
        for path in paths {
            match base_name(path) {
                Some(name) => self.name(vec![name], true),
                None => self.blind = true,
            }
        }
        pathed
    }

    /// Hold the file a `mod` with no body names in a macro's own text. The name
    /// of one below a `#[path]` is no file's.
    fn macro_module(&mut self, name: Option<&Tok>, pathed: bool) {
        match name.and_then(Tok::ident).map(syntax::unraw) {
            Some(name) => self.name(
                vec![format!("{name}.rs"), format!("{name}/mod.rs")],
                !pathed,
            ),
            None => self.blind = true,
        }
    }
}

/// Whether an attribute in a macro's text may turn out to be a `#[path]`: all of
/// it, or some of a `cfg_attr`, is what the macro is given.
fn may_be_path(attribute: &[Tok]) -> bool {
    let conditional = |name: &str| syntax::unraw(name) == "cfg_attr";
    match *attribute {
        [Tok::Ident(ref name), ref rest @ ..] => conditional(name) && holds_given(rest),
        [ref first, ..] => holds_given(std::slice::from_ref(first)),
        [] => false,
    }
}

/// Whether some token, at any depth, stands for what a macro is given.
fn holds_given(tokens: &[Tok]) -> bool {
    tokens.iter().any(|token| match *token {
        Tok::Other | Tok::Repetition(_) => true,
        Tok::Punct(ref text) => text == "$",
        Tok::Group { ref inner, .. } => holds_given(inner),
        Tok::Ident(_) | Tok::Literal(_) => false,
    })
}

/// Append every `path = ".."` in the tokens of an attribute, and say whether
/// each was written out.
pub(super) fn path_values(tokens: &[Tok], paths: &mut Vec<String>) -> bool {
    let mut known = true;
    for (index, token) in tokens.iter().enumerate() {
        let after = |offset: usize| tokens.get(index.saturating_add(offset));
        if token.ident().map(syntax::unraw) == Some("path")
            && after(1).and_then(Tok::punct) == Some("=")
        {
            match after(2).and_then(Tok::literal).and_then(written) {
                Some(path) => paths.push(path),
                None => known = false,
            }
        }
        if let Some(inner) = token.group() {
            known &= path_values(inner, paths);
        }
    }
    known
}
