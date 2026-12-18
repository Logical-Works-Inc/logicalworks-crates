//! The truth of an `if:` or a `continue-on-error:` value, read as GitHub reads a
//! workflow expression, over three answers: true, false, or unknown.
//!
//! A function call and a context reference (`github.`, `needs.`, `matrix.`,
//! `env.`, `steps.`, `inputs.`, `vars.` and the rest) hold what only the run
//! knows, so each is unknown, and so is a comparison of two of them, even when
//! they are the same text: `github.ref == github.ref` is true only while the
//! value is not NaN-like, and the gate does not argue it. Truthiness follows
//! GitHub: `''`, `null`, `0`, `NaN` and `false` are falsy and everything else is
//! truthy. `==` is GitHub's loose equality: two values of one type compare as
//! that type (strings ignoring ASCII case, `NaN` never equal), and two of
//! different types both become numbers (`null` and `''` are 0, `true` is 1, a
//! string of letters is NaN); a string this cannot place as a number is
//! unknown. The grammar is `||`, `&&`, `==` `!=` `<` `<=` `>` `>=`, `!`,
//! parentheses, literals and `.`/`[ ]` access; text outside it is unknown.
//! <https://docs.github.com/en/actions/reference/workflows-and-actions/expressions>

use super::scalar::{Quoted, State};

/// The deepest nesting of parentheses, arguments and indexes read.
const MAX_DEPTH: usize = 32;

/// What a condition comes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Truth {
    /// True in every run.
    True,
    /// False in every run.
    False,
    /// Decided by the run, or not read.
    Unknown,
}

/// A value of the expression language.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Val {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, as canonical decimal text (`-1.5`, `0`).
    Num(String),
    /// A string.
    Str(String),
    /// Some value that is truthy.
    Truthy,
    /// Some value that is falsy.
    Falsy,
    /// A value only the run knows.
    Unknown,
}

impl Val {
    /// Whether the value is truthy in every run, falsy in every run, or neither.
    fn truth(&self) -> Truth {
        match *self {
            Self::Null | Self::Falsy | Self::Bool(false) => Truth::False,
            Self::Bool(true) | Self::Truthy => Truth::True,
            Self::Num(ref digits) => {
                if digits == "0" {
                    Truth::False
                } else {
                    Truth::True
                }
            }
            Self::Str(ref text) => {
                if text.is_empty() {
                    Truth::False
                } else {
                    Truth::True
                }
            }
            Self::Unknown => Truth::Unknown,
        }
    }

    /// `left || right`: `left` when it is truthy, else `right`.
    fn or(self, right: Self) -> Self {
        match self.truth() {
            Truth::True => self,
            Truth::False => right,
            Truth::Unknown => {
                if right.truth() == Truth::True {
                    Self::Truthy
                } else {
                    Self::Unknown
                }
            }
        }
    }

    /// `left && right`: `left` when it is falsy, else `right`.
    fn and(self, right: Self) -> Self {
        match self.truth() {
            Truth::False => self,
            Truth::True => right,
            Truth::Unknown => {
                if right.truth() == Truth::False {
                    Self::Falsy
                } else {
                    Self::Unknown
                }
            }
        }
    }

    /// The value as the number loose equality compares.
    fn number(&self) -> Number {
        match *self {
            Self::Null => Number::Is("0".to_owned()),
            Self::Bool(flag) => Number::Is(if flag { "1" } else { "0" }.to_owned()),
            Self::Num(ref digits) => Number::Is(digits.clone()),
            Self::Str(ref text) => string_number(text),
            Self::Truthy | Self::Falsy | Self::Unknown => Number::Unsure,
        }
    }

    /// `self == other` under GitHub's loose equality, `None` when unknown.
    fn equals(&self, other: &Self) -> Option<bool> {
        match (self, other) {
            (&Self::Null, &Self::Null) => Some(true),
            (&Self::Bool(left), &Self::Bool(right)) => Some(left == right),
            _ => match (self.text(), other.text()) {
                (Some(left), Some(right)) => {
                    (left.is_ascii() && right.is_ascii()).then(|| left.eq_ignore_ascii_case(right))
                }
                (Some(_), None) | (None, Some(_)) | (None, None) => self.numbers(other),
            },
        }
    }

    /// The text of a string value.
    fn text(&self) -> Option<&str> {
        match *self {
            Self::Str(ref text) => Some(text),
            Self::Null
            | Self::Bool(_)
            | Self::Num(_)
            | Self::Truthy
            | Self::Falsy
            | Self::Unknown => None,
        }
    }

    /// `self == other` once both read as numbers, `None` when either cannot.
    fn numbers(&self, other: &Self) -> Option<bool> {
        match (self.number(), other.number()) {
            (Number::Unsure, _) | (_, Number::Unsure) => None,
            (Number::Is(left), Number::Is(right)) => Some(left == right),
            (Number::Nan, _) | (_, Number::Nan) => Some(false),
        }
    }
}

/// A value read as a number.
enum Number {
    /// This number, as canonical decimal text.
    Is(String),
    /// Not a number: equal to nothing.
    Nan,
    /// A string this cannot place.
    Unsure,
}

/// The number a string is. Empty is 0, plain decimal text is that number, and
/// text of letters only is NaN; hex, exponents, `Infinity` and anything with
/// blanks are unsure.
fn string_number(text: &str) -> Number {
    if text.is_empty() {
        return Number::Is("0".to_owned());
    }
    if text.chars().all(|ch| ch.is_ascii_alphabetic()) {
        let named = text.eq_ignore_ascii_case("infinity") || text.eq_ignore_ascii_case("nan");
        return if named { Number::Unsure } else { Number::Nan };
    }
    match decimal(text) {
        Some(digits) => Number::Is(digits),
        None => Number::Unsure,
    }
}

/// `text`, an optional `-` and decimal digits with one optional point, as
/// canonical text; `None` for any other spelling.
fn decimal(text: &str) -> Option<String> {
    let (sign, body) = match text.strip_prefix('-') {
        Some(body) => ("-", body),
        None => ("", text),
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (body, ""),
    };
    let digits = |part: &str| part.chars().all(|ch| ch.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) || body.ends_with('.') {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    if whole.is_empty() && fraction.is_empty() {
        return Some("0".to_owned());
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    if fraction.is_empty() {
        Some(format!("{sign}{whole}"))
    } else {
        Some(format!("{sign}{whole}.{fraction}"))
    }
}

/// A recursive-descent reader over the characters of one expression.
struct Parser {
    /// The expression.
    chars: Vec<char>,
    /// The next character.
    at: usize,
    /// How deep the reader is.
    depth: usize,
}

impl Parser {
    /// The next character.
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Skips blanks.
    fn blanks(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at = self.at.saturating_add(1);
        }
    }

    /// Consumes `text` when it is next, after blanks.
    fn eat(&mut self, text: &str) -> bool {
        self.blanks();
        let fits = text
            .chars()
            .enumerate()
            .all(|(offset, ch)| self.chars.get(self.at.saturating_add(offset)) == Some(&ch));
        if fits {
            self.at = self.at.saturating_add(text.chars().count());
        }
        fits
    }

    /// Consumes characters while `keep` holds, as text.
    fn take(&mut self, keep: impl Fn(char) -> bool) -> String {
        let mut text = String::new();
        while let Some(ch) = self.peek().filter(|&ch| keep(ch)) {
            text.push(ch);
            self.at = self.at.saturating_add(1);
        }
        text
    }

    /// `a || b || c`.
    fn or(&mut self) -> Option<Val> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth = self.depth.saturating_add(1);
        let found = self.disjunction();
        self.depth = self.depth.saturating_sub(1);
        found
    }

    /// The body of `or`.
    fn disjunction(&mut self) -> Option<Val> {
        let mut left = self.conjunction()?;
        while self.eat("||") {
            left = left.or(self.conjunction()?);
        }
        Some(left)
    }

    /// `a && b && c`.
    fn conjunction(&mut self) -> Option<Val> {
        let mut left = self.comparison()?;
        while self.eat("&&") {
            left = left.and(self.comparison()?);
        }
        Some(left)
    }

    /// `a == b`, `a != b`, `a < b`.
    fn comparison(&mut self) -> Option<Val> {
        let mut left = self.negation()?;
        loop {
            let verdict = if self.eat("==") {
                Some(false)
            } else if self.eat("!=") {
                Some(true)
            } else if self.eat("<=") || self.eat(">=") || self.eat("<") || self.eat(">") {
                self.negation()?;
                left = Val::Unknown;
                continue;
            } else {
                return Some(left);
            };
            let right = self.negation()?;
            left = match (left.equals(&right), verdict) {
                (Some(same), Some(negate)) => Val::Bool(same != negate),
                (_, _) => Val::Unknown,
            };
        }
    }

    /// `!a`, `!!a`.
    fn negation(&mut self) -> Option<Val> {
        let mut marks = 0_usize;
        while self.eat("!") {
            marks = marks.saturating_add(1);
        }
        let operand = self.access()?;
        if marks == 0 {
            return Some(operand);
        }
        let even = marks % 2 == 0;
        Some(match operand.truth() {
            Truth::Unknown => Val::Unknown,
            Truth::True => Val::Bool(even),
            Truth::False => Val::Bool(!even),
        })
    }

    /// A primary and the `.name`, `.*` and `[ ... ]` that follow it.
    fn access(&mut self) -> Option<Val> {
        let mut value = self.primary()?;
        loop {
            if self.eat(".") {
                if self.eat("*") {
                    value = Val::Unknown;
                    continue;
                }
                if self.take(is_name).is_empty() {
                    return None;
                }
                value = Val::Unknown;
            } else if self.eat("[") {
                self.or()?;
                if !self.eat("]") {
                    return None;
                }
                value = Val::Unknown;
            } else {
                return Some(value);
            }
        }
    }

    /// A literal, a parenthesized expression, a call or a context name.
    fn primary(&mut self) -> Option<Val> {
        self.blanks();
        match self.peek()? {
            '(' => {
                self.at = self.at.saturating_add(1);
                let inner = self.or()?;
                self.eat(")").then_some(inner)
            }
            '\'' => self.string(),
            ch if ch.is_ascii_digit() || ch == '-' => Some(number(&self.take(is_number_char))),
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                let name = self.take(is_name);
                if self.eat("(") {
                    self.arguments()?;
                    return Some(Val::Unknown);
                }
                Some(match name.as_str() {
                    "true" => Val::Bool(true),
                    "false" => Val::Bool(false),
                    "null" => Val::Null,
                    _ => Val::Unknown,
                })
            }
            _ => None,
        }
    }

    /// The arguments of a call, up to and including its `)`.
    fn arguments(&mut self) -> Option<()> {
        if self.eat(")") {
            return Some(());
        }
        loop {
            self.or()?;
            if self.eat(")") {
                return Some(());
            }
            if !self.eat(",") {
                return None;
            }
        }
    }

    /// A `'...'` string, `''` standing for one quote.
    fn string(&mut self) -> Option<Val> {
        self.at = self.at.saturating_add(1);
        let mut text = String::new();
        loop {
            let ch = self.peek()?;
            self.at = self.at.saturating_add(1);
            if ch != '\'' {
                text.push(ch);
            } else if self.peek() == Some('\'') {
                text.push('\'');
                self.at = self.at.saturating_add(1);
            } else {
                return Some(Val::Str(text));
            }
        }
    }
}

/// Whether `ch` can be in a context or function name.
fn is_name(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

/// Whether `ch` can be in a number literal, hex and exponent spellings included.
fn is_number_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+')
}

/// The value of the number literal `text`: decimal text is read, any other
/// spelling (hex, exponent, `-Infinity`) is unknown.
fn number(text: &str) -> Val {
    match decimal(text) {
        Some(digits) => Val::Num(digits),
        None => Val::Unknown,
    }
}

/// The scalar a one-line `if:` or boolean key holds, its quotes and comment
/// gone; `None` for an empty value, a block or an unreadable quote.
fn scalar(value: &str) -> Option<String> {
    let value = value.trim();
    for mark in ['\'', '"'] {
        if let Some(rest) = value.strip_prefix(mark) {
            let quoted = Quoted::open(mark, rest);
            return (quoted.state() == State::Closed).then(|| quoted.text().to_owned());
        }
    }
    let plain = match value.split_once(" #") {
        Some((before, _)) => before,
        None => value,
    };
    let plain = plain.trim();
    (!plain.is_empty() && !plain.starts_with(['|', '>', '#'])).then(|| plain.to_owned())
}

/// Whether the value text is one this cannot read as a one-line scalar: empty,
/// a block, or a quote that does not close on its line.
pub(super) fn unread(value: &str) -> bool {
    scalar(value).is_none()
}

/// The truth of the value text after `if:` or `continue-on-error:`, in the bare
/// form or the `${{ }}` form.
pub(super) fn truth(value: &str) -> Truth {
    let Some(text) = scalar(value) else {
        return Truth::Unknown;
    };
    let text = text.trim();
    let inner = match text.strip_prefix("${{") {
        Some(rest) => match rest.strip_suffix("}}") {
            Some(inner) => inner,
            None => return Truth::Unknown,
        },
        None => text,
    };
    if inner.contains("${{") || inner.contains("}}") {
        return Truth::Unknown;
    }
    let mut parser = Parser {
        chars: inner.chars().collect(),
        at: 0,
        depth: 0,
    };
    let value = parser.or();
    parser.blanks();
    match value {
        Some(value) if parser.peek().is_none() => value.truth(),
        Some(_) | None => Truth::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::{Truth, truth};

    /// The truth of `value`, the text after `if:`.
    fn of(value: &str) -> Truth {
        truth(value)
    }

    #[test]
    fn constants_spelled_as_expressions_are_read() {
        for never in [
            "${{ !true }}",
            "1 == 2",
            "${{ 'a' == 'b' }}",
            "${{ '' }}",
            "${{ null }}",
            "success() && false",
            "\"false\"",
            "github.ref == github.ref && false",
            "false",
            "0",
            "${{ 0 || '' }}",
            "!(true || github.x)",
            "${{ 'A' != 'a' }}",
        ] {
            assert_eq!(of(never), Truth::False, "{never}");
        }
        for always in [
            "${{ 1 == 1 }}",
            "${{ !false }}",
            "${{ 'a' == 'a' }}",
            "${{ true || false }}",
            "${{ true && true }}",
            "true",
            "${{ 'false' }}",
            "${{ 'it''s' == 'IT''S' }}",
            "null == ''",
            "1 == '1'",
            "true == 1",
            "${{ 'x' != 1 }}",
            "${{ !!'a' }}",
            "false || github.x || 1",
        ] {
            assert_eq!(of(always), Truth::True, "{always}");
        }
    }

    #[test]
    fn what_only_the_run_knows_is_unknown() {
        for open in [
            "success()",
            "always()",
            "!cancelled()",
            "github.event_name != 'schedule'",
            "github.ref == github.ref",
            "needs.changes.outputs.code == 'true' && github.event_name != 'pull_request'",
            "failure() && needs.changes.outputs.code != 'false'",
            "matrix.part == ''",
            "steps.classify.outputs.bot == 'false'",
            "env.ROUTED == 'true' && (startsWith(matrix.p, 'slice:1/') || matrix.p == '')",
            "${{ matrix.experimental }}",
            "inputs.run == true",
            "vars['x'] && false || github.y",
            "1 == 0x1",
            "'1e3' == 1000",
            "'a b' == 1",
        ] {
            assert_eq!(of(open), Truth::Unknown, "{open}");
        }
    }

    #[test]
    fn text_outside_the_grammar_is_unknown() {
        for odd in [
            "",
            "|",
            "> x",
            "true false",
            "(true",
            "true)",
            "'open",
            "1 +",
            "${{ true",
            "x ${{ false }}",
            "${{ false }} && ${{ false }}",
        ] {
            assert_eq!(of(odd), Truth::Unknown, "{odd}");
        }
    }

    #[test]
    fn a_comment_and_quotes_are_the_yaml_around_the_expression() {
        assert_eq!(of("false # never"), Truth::False);
        assert_eq!(of("'github.x == 1'"), Truth::Unknown);
        assert_eq!(of("\"${{ false }}\""), Truth::False);
        assert_eq!(of("'${{ 1 == 1 }}'"), Truth::True);
    }

    #[test]
    fn a_deeply_nested_expression_is_unknown_not_a_crash() {
        let nested = format!("{}true{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(of(&nested), Truth::Unknown);
        assert_eq!(of(&format!("{}true", "!".repeat(5001))), Truth::False);
        assert_eq!(of(&format!("{}true", "!".repeat(5000))), Truth::True);
    }
}
