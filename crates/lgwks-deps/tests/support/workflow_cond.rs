//! A job's matrix rows and a step's `if:`, read the way a run reads them.
//!
//! A matrix reader that guesses is worse than none, so a matrix form it does
//! not understand is an error. A condition it cannot decide is "may run": a
//! duplicate artifact must not hide behind an `if:` this reader did not follow.

use crate::workflow_text::{
    Job, Row, children, code, flow_list, flow_map, indent, items, or_empty,
};

/// The rows a job's matrix expands to: one empty row for a job with none.
///
/// # Errors
///
/// A matrix form this reader does not understand, or one that mixes forms.
pub(crate) fn matrix_rows(rows: &[&str], job: &Job) -> Result<Vec<Row>, String> {
    let found = (job.start..job.end).find(|&index| {
        rows.get(index)
            .is_some_and(|row| indent(row) == 6 && code(row).trim() == "matrix:")
    });
    let Some(at) = found else {
        return Ok(vec![Row::new()]);
    };
    let mut include: Vec<Row> = Vec::new();
    let mut axes: Vec<(String, Vec<String>)> = Vec::new();
    for (index, key, value) in children(rows, at, 6) {
        if key == "include" && value.is_empty() {
            for (_row, item) in items(rows, index, 8) {
                let row = flow_map(&item).ok_or_else(|| {
                    format!(
                        "job {}: matrix row `{item}` is not a flow mapping",
                        job.name
                    )
                })?;
                include.push(row);
            }
        } else {
            let list = flow_list(&value).ok_or_else(|| {
                format!(
                    "job {}: matrix key `{key}` is a form this reader refuses",
                    job.name
                )
            })?;
            axes.push((key, list));
        }
    }
    if !include.is_empty() && axes.is_empty() {
        return Ok(include);
    }
    (include.is_empty() && !axes.is_empty())
        .then_some(())
        .ok_or_else(|| format!("job {}: matrix mixes forms or is empty", job.name))?;
    let mut product = vec![Row::new()];
    for axis in &axes {
        let (key, values) = (&axis.0, &axis.1);
        let mut grown = Vec::new();
        for base in &product {
            for value in values {
                let mut next = base.clone();
                next.insert(key.clone(), value.clone());
                grown.push(next);
            }
        }
        product = grown;
    }
    Ok(product)
}

/// Three-valued truth: a condition may be provably true, provably false, or
/// unknowable without a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tri {
    /// Holds for this row.
    Yes,
    /// Cannot hold for this row.
    No,
    /// Depends on something only a run knows.
    Maybe,
}

impl Tri {
    /// Negation.
    fn negate(self) -> Self {
        match self {
            Self::Yes => Self::No,
            Self::No => Self::Yes,
            Self::Maybe => Self::Maybe,
        }
    }

    /// Conjunction.
    fn both(self, other: Self) -> Self {
        match (self, other) {
            (Self::No, _) | (_, Self::No) => Self::No,
            (Self::Yes, Self::Yes) => Self::Yes,
            (Self::Yes, Self::Maybe) | (Self::Maybe, Self::Yes) | (Self::Maybe, Self::Maybe) => {
                Self::Maybe
            }
        }
    }

    /// Disjunction.
    fn either(self, other: Self) -> Self {
        match (self, other) {
            (Self::Yes, _) | (_, Self::Yes) => Self::Yes,
            (Self::No, Self::No) => Self::No,
            (Self::No, Self::Maybe) | (Self::Maybe, Self::No) | (Self::Maybe, Self::Maybe) => {
                Self::Maybe
            }
        }
    }

    /// A known truth.
    fn known(value: bool) -> Self {
        if value { Self::Yes } else { Self::No }
    }
}

/// What an expression evaluates to.
enum Val {
    /// A string.
    Text(String),
    /// A truth value.
    Truth(Tri),
}

/// The text a value is, if it is text.
fn text_of(value: &Val) -> Option<&str> {
    match *value {
        Val::Text(ref text) => Some(text.as_str()),
        Val::Truth(_) => None,
    }
}

/// A value's truthiness.
fn truth(value: &Val) -> Tri {
    match *value {
        Val::Text(ref text) if text.is_empty() => Tri::No,
        Val::Text(_) => Tri::Yes,
        Val::Truth(tri) => tri,
    }
}

/// Two values' equality, which is case-insensitive for text as in Actions.
fn same(left: &Val, right: &Val) -> Tri {
    match (text_of(left), text_of(right)) {
        (Some(one), Some(two)) if one.eq_ignore_ascii_case(two) => Tri::Yes,
        (Some(_), Some(_)) => Tri::No,
        _ => Tri::Maybe,
    }
}

/// Whether a character may be part of a context name.
fn name_char(ch: char) -> bool {
    ch.is_alphanumeric() || "_.-*".contains(ch)
}

/// Split a condition into tokens; a string literal keeps a leading quote.
fn tokenize(text: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
        } else if ch == '\'' {
            chars.next();
            let mut literal = String::from("'");
            loop {
                match chars.next() {
                    Some('\'') if chars.peek() == Some(&'\'') => {
                        chars.next();
                        literal.push('\'');
                    }
                    Some('\'') => break,
                    Some(inner) => literal.push(inner),
                    None => return None,
                }
            }
            tokens.push(literal);
        } else if name_char(ch) {
            let mut name = String::new();
            while let Some(&next) = chars.peek() {
                if !name_char(next) {
                    break;
                }
                name.push(next);
                chars.next();
            }
            tokens.push(name);
        } else {
            chars.next();
            let pair = match (ch, chars.peek()) {
                ('&', Some(&'&')) => Some("&&"),
                ('|', Some(&'|')) => Some("||"),
                ('=', Some(&'=')) => Some("=="),
                ('!', Some(&'=')) => Some("!="),
                _ => None,
            };
            if let Some(symbol) = pair {
                chars.next();
                tokens.push(symbol.to_owned());
            } else if "!(),".contains(ch) {
                tokens.push(ch.to_string());
            } else {
                return None;
            }
        }
    }
    Some(tokens)
}

/// A recursive-descent evaluator of the condition subset the workflows use.
struct Reader<'row> {
    /// The tokens.
    tokens: Vec<String>,
    /// The next token.
    at: usize,
    /// The matrix row the condition is evaluated for.
    row: &'row Row,
}

impl Reader<'_> {
    /// The next token.
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(String::as_str)
    }

    /// Consume `symbol` if it is next.
    fn eat(&mut self, symbol: &str) -> bool {
        let hit = self.peek() == Some(symbol);
        if hit {
            self.at = self.at.saturating_add(1);
        }
        hit
    }

    /// `a || b`.
    fn or(&mut self) -> Option<Val> {
        let mut left = self.and()?;
        while self.eat("||") {
            let right = self.and()?;
            left = Val::Truth(truth(&left).either(truth(&right)));
        }
        Some(left)
    }

    /// `a && b`.
    fn and(&mut self) -> Option<Val> {
        let mut left = self.equality()?;
        while self.eat("&&") {
            let right = self.equality()?;
            left = Val::Truth(truth(&left).both(truth(&right)));
        }
        Some(left)
    }

    /// `a == b`, `a != b`.
    fn equality(&mut self) -> Option<Val> {
        let left = self.unary()?;
        if self.eat("==") {
            let right = self.unary()?;
            return Some(Val::Truth(same(&left, &right)));
        }
        if self.eat("!=") {
            let right = self.unary()?;
            return Some(Val::Truth(same(&left, &right).negate()));
        }
        Some(left)
    }

    /// `!a`.
    fn unary(&mut self) -> Option<Val> {
        if self.eat("!") {
            let inner = self.unary()?;
            return Some(Val::Truth(truth(&inner).negate()));
        }
        self.primary()
    }

    /// A literal, a context lookup, a call or a parenthesised expression.
    fn primary(&mut self) -> Option<Val> {
        let token = self.peek()?.to_owned();
        self.at = self.at.saturating_add(1);
        if token == "(" {
            let inner = self.or()?;
            return self.eat(")").then_some(inner);
        }
        if let Some(text) = token.strip_prefix('\'') {
            return Some(Val::Text(text.to_owned()));
        }
        if self.eat("(") {
            let mut args = Vec::new();
            while !self.eat(")") {
                args.push(self.or()?);
                if !self.eat(",") && self.peek() != Some(")") {
                    return None;
                }
            }
            return Some(Val::Truth(call(&token, &args)));
        }
        Some(self.lookup(&token))
    }

    /// A bare name: a matrix axis, the one env the suite pins, a boolean, or unknown.
    fn lookup(&self, name: &str) -> Val {
        if let Some(axis) = name.strip_prefix("matrix.") {
            return Val::Text(or_empty(self.row.get(axis).cloned()));
        }
        match name {
            "env.ROUTED" => Val::Text("true".to_owned()),
            "true" => Val::Truth(Tri::Yes),
            "false" => Val::Truth(Tri::No),
            _ => Val::Truth(Tri::Maybe),
        }
    }
}

/// A function call: the two text functions the workflows use, case-insensitive
/// as in Actions; every other function is unknowable here.
fn call(name: &str, args: &[Val]) -> Tri {
    let (2, Some(left), Some(right)) = (
        args.len(),
        args.first().and_then(text_of),
        args.get(1).and_then(text_of),
    ) else {
        return Tri::Maybe;
    };
    let (left, right) = (left.to_ascii_lowercase(), right.to_ascii_lowercase());
    match name.to_ascii_lowercase().as_str() {
        "startswith" => Tri::known(left.starts_with(&right)),
        "contains" => Tri::known(left.contains(&right)),
        _ => Tri::Maybe,
    }
}

/// Whether a step guarded by `condition` may run for `row`. What cannot be
/// parsed, or is unknowable offline, may run.
pub(crate) fn may_run(condition: Option<&str>, row: &Row) -> bool {
    let Some(text) = condition else {
        return true;
    };
    let wrapped = text
        .trim()
        .strip_prefix("${{")
        .and_then(|rest| rest.strip_suffix("}}"));
    let body = match wrapped {
        Some(inner) => inner,
        None => text,
    };
    let Some(tokens) = tokenize(body) else {
        return true;
    };
    let mut reader = Reader { tokens, at: 0, row };
    match reader.or() {
        Some(done) if reader.at == reader.tokens.len() => truth(&done) != Tri::No,
        Some(_) | None => true,
    }
}

/// `template` with `${{ matrix.K }}` and `${{ strategy.job-index }}` filled in
/// and any other expression replaced by `other`, or kept as written.
pub(crate) fn expand(template: &str, row: &Row, index: usize, other: Option<&str>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("${{") {
        out.push_str(before);
        let Some((expr, tail)) = after.split_once("}}") else {
            out.push_str("${{");
            rest = after;
            continue;
        };
        let expr = expr.trim();
        if let Some(axis) = expr.strip_prefix("matrix.") {
            out.push_str(&or_empty(row.get(axis).cloned()));
        } else if expr == "strategy.job-index" {
            out.push_str(&index.to_string());
        } else if let Some(fill) = other {
            out.push_str(fill);
        } else {
            out.push_str(&["${{ ", expr, " }}"].concat());
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}
