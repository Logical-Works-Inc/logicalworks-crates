//! The expression language of a workflow's `if:` and `group:`, evaluated over a story's event.
//!
//! A condition that stops meaning what it meant is invisible to a text check: `==` ignores
//! case, `a || b` hands back its first truthy operand, a path the event lacks is null, and
//! a rewrite that keeps the promise may be spelled differently. So the promise tests run the
//! expression against events written for the story. A form this reader does not follow is a
//! refusal, never a guess.

use std::collections::BTreeMap;

use crate::replay::{Failure, refuse};

/// A value of the expression language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Val {
    /// Nothing.
    Null,
    /// A truth.
    Bool(bool),
    /// A whole number.
    Num(i64),
    /// Text.
    Text(String),
}

impl Val {
    /// The language's truthiness: null, false, 0 and the empty text are false.
    pub(crate) fn truthy(&self) -> bool {
        match *self {
            Self::Null => false,
            Self::Bool(flag) => flag,
            Self::Num(number) => number != 0,
            Self::Text(ref text) => !text.is_empty(),
        }
    }

    /// How a value is written into a string.
    pub(crate) fn show(&self) -> String {
        match *self {
            Self::Null => String::new(),
            Self::Bool(flag) => flag.to_string(),
            Self::Num(number) => number.to_string(),
            Self::Text(ref text) => text.clone(),
        }
    }
}

/// Context paths to values; a path the event does not carry is null.
pub(crate) type Ctx = BTreeMap<String, Val>;

/// Set `path` to `value`.
pub(crate) fn put(ctx: &mut Ctx, path: &str, value: &str) {
    ctx.insert(path.to_owned(), Val::Text(value.to_owned()));
}

/// One token of an expression.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    /// A quoted string.
    Text(String),
    /// A whole number.
    Num(i64),
    /// A name or dotted path.
    Path(String),
    /// An operator or bracket.
    Op(&'static str),
}

/// The two-character operators.
const DOUBLE: [&str; 4] = ["==", "!=", "&&", "||"];

/// The one-character operators.
const SINGLE: [&str; 4] = ["!", "(", ")", ","];

/// The operator that starts at `at`, longest first.
fn operator(chars: &[char], at: usize) -> Option<&'static str> {
    let first = chars.get(at).copied()?;
    if let Some(second) = chars.get(at.saturating_add(1)).copied() {
        let two: String = [first, second].iter().collect();
        if let Some(found) = DOUBLE.iter().find(|op| **op == two) {
            return Some(found);
        }
    }
    let one = first.to_string();
    SINGLE.iter().find(|op| **op == one).copied()
}

/// The string literal that opens at `at`: its text and the index past it.
fn literal(chars: &[char], at: usize) -> Result<(String, usize), Failure> {
    let mut text = String::new();
    let mut cursor = at.saturating_add(1);
    while let Some(next) = chars.get(cursor).copied() {
        cursor = cursor.saturating_add(1);
        if next != '\'' {
            text.push(next);
        } else if chars.get(cursor) == Some(&'\'') {
            text.push('\'');
            cursor = cursor.saturating_add(1);
        } else {
            return Ok((text, cursor));
        }
    }
    refuse("an unterminated string in an expression")
}

/// The tokens of `src`.
fn lex(src: &str) -> Result<Vec<Tok>, Failure> {
    let chars: Vec<char> = src.chars().collect();
    let mut at = 0_usize;
    let mut out = Vec::new();
    while let Some(ch) = chars.get(at).copied() {
        if ch.is_whitespace() {
            at = at.saturating_add(1);
        } else if ch == '\'' {
            let (text, past) = literal(&chars, at)?;
            out.push(Tok::Text(text));
            at = past;
        } else if let Some(op) = operator(&chars, at) {
            out.push(Tok::Op(op));
            at = at.saturating_add(op.len());
        } else if ch.is_ascii_digit() {
            let digits: String = chars
                .iter()
                .skip(at)
                .take_while(|next| next.is_ascii_digit())
                .collect();
            at = at.saturating_add(digits.len());
            out.push(Tok::Num(digits.parse::<i64>()?));
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let path: String = chars
                .iter()
                .skip(at)
                .take_while(|next| {
                    next.is_ascii_alphanumeric() || matches!(**next, '_' | '-' | '.')
                })
                .collect();
            at = at.saturating_add(path.len());
            out.push(Tok::Path(path));
        } else {
            return refuse(format!(
                "`{ch}` in `{src}` is outside the expressions read here"
            ));
        }
    }
    Ok(out)
}

/// The text of a value, when it is text.
fn text_of(value: &Val) -> Option<&str> {
    match *value {
        Val::Text(ref text) => Some(text),
        Val::Null | Val::Bool(_) | Val::Num(_) => None,
    }
}

/// `==` in the expression language: text ignores case, null equals the empty text.
fn loosely(left: &Val, right: &Val) -> bool {
    if let (Some(one), Some(two)) = (text_of(left), text_of(right)) {
        return one.eq_ignore_ascii_case(two);
    }
    let blank = |value: &Val| *value == Val::Null || *value == Val::Text(String::new());
    left == right || (blank(left) && blank(right))
}

/// A recursive reader that evaluates as it goes.
struct Eval<'ctx> {
    /// The tokens.
    toks: Vec<Tok>,
    /// The next token.
    at: usize,
    /// The event.
    ctx: &'ctx Ctx,
}

impl Eval<'_> {
    /// Consume `op` if it is next.
    fn eat(&mut self, op: &'static str) -> bool {
        let next = matches!(self.toks.get(self.at), Some(&Tok::Op(found)) if found == op);
        if next {
            self.at = self.at.saturating_add(1);
        }
        next
    }

    /// `a || b`: the first truthy operand, else the last.
    fn or(&mut self) -> Result<Val, Failure> {
        let mut left = self.and()?;
        while self.eat("||") {
            let right = self.and()?;
            if !left.truthy() {
                left = right;
            }
        }
        Ok(left)
    }

    /// `a && b`: the first falsy operand, else the last.
    fn and(&mut self) -> Result<Val, Failure> {
        let mut left = self.equality()?;
        while self.eat("&&") {
            let right = self.equality()?;
            if left.truthy() {
                left = right;
            }
        }
        Ok(left)
    }

    /// `a == b` and `a != b`.
    fn equality(&mut self) -> Result<Val, Failure> {
        let mut left = self.unary()?;
        loop {
            if self.eat("==") {
                let right = self.unary()?;
                left = Val::Bool(loosely(&left, &right));
            } else if self.eat("!=") {
                let right = self.unary()?;
                left = Val::Bool(!loosely(&left, &right));
            } else {
                return Ok(left);
            }
        }
    }

    /// `!a`.
    fn unary(&mut self) -> Result<Val, Failure> {
        if self.eat("!") {
            let inner = self.unary()?;
            return Ok(Val::Bool(!inner.truthy()));
        }
        self.primary()
    }

    /// The value a path names in the event; a path it lacks is null.
    fn lookup(&self, path: &str) -> Val {
        match path {
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            _ => match self.ctx.get(path) {
                Some(found) => found.clone(),
                None => Val::Null,
            },
        }
    }

    /// A literal, a path, a call or a group.
    fn primary(&mut self) -> Result<Val, Failure> {
        let next = self.toks.get(self.at).cloned();
        self.at = self.at.saturating_add(1);
        match next {
            Some(Tok::Op("(")) => {
                let inner = self.or()?;
                if self.eat(")") {
                    Ok(inner)
                } else {
                    refuse("an unclosed group")
                }
            }
            Some(Tok::Text(text)) => Ok(Val::Text(text)),
            Some(Tok::Num(number)) => Ok(Val::Num(number)),
            Some(Tok::Path(path)) if self.eat("(") => self.call(&path),
            Some(Tok::Path(path)) => Ok(self.lookup(&path)),
            Some(Tok::Op(op)) => refuse(format!("`{op}` where a value belongs")),
            None => refuse("an expression ends where a value belongs"),
        }
    }

    /// A call of one of the string functions; the open bracket is already read.
    fn call(&mut self, name: &str) -> Result<Val, Failure> {
        let mut args: Vec<String> = Vec::new();
        while !self.eat(")") {
            args.push(self.or()?.show().to_lowercase());
            if !self.eat(",") && !matches!(self.toks.get(self.at), Some(&Tok::Op(")"))) {
                return refuse(format!("a call of {name} is not closed"));
            }
        }
        let (Some(haystack), Some(needle), 2) = (args.first(), args.get(1), args.len()) else {
            return refuse(format!(
                "`{name}` with {} arguments is not read here",
                args.len()
            ));
        };
        match name.to_lowercase().as_str() {
            "contains" => Ok(Val::Bool(haystack.contains(needle.as_str()))),
            "startswith" => Ok(Val::Bool(haystack.starts_with(needle.as_str()))),
            "endswith" => Ok(Val::Bool(haystack.ends_with(needle.as_str()))),
            _ => refuse(format!("the function `{name}` is not read here")),
        }
    }
}

/// The value of `src` over `ctx`.
pub(crate) fn evaluate(src: &str, ctx: &Ctx) -> Result<Val, Failure> {
    let toks = lex(src)?;
    let mut eval = Eval { toks, at: 0, ctx };
    let value = eval.or()?;
    if eval.at == eval.toks.len() {
        Ok(value)
    } else {
        refuse(format!("`{src}` has text after its expression"))
    }
}

/// A condition: its expression, with or without the `${{ }}` around it.
pub(crate) fn condition(src: &str, ctx: &Ctx) -> Result<bool, Failure> {
    let bare = src.trim();
    let inner = match bare
        .strip_prefix("${{")
        .and_then(|rest| rest.strip_suffix("}}"))
    {
        Some(found) => found,
        None => bare,
    };
    Ok(evaluate(inner, ctx)?.truthy())
}

/// A template with each `${{ }}` replaced by its value.
pub(crate) fn interpolate(template: &str, ctx: &Ctx) -> Result<String, Failure> {
    let mut out = String::new();
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once("${{") {
        out.push_str(head);
        let Some((expression, after)) = tail.split_once("}}") else {
            return refuse(format!("an unclosed expression in `{template}`"));
        };
        out.push_str(&evaluate(expression, ctx)?.show());
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}
