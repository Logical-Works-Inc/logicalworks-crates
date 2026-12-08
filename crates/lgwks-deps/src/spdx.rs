//! SPDX licence expressions, read by their grammar (SPDX 2.3, Annex D).
//!
//! One parser serves both sides of the licence audit: the register's recorded
//! `license` and each `accepted_licenses` term are validated with it, and a
//! package's declared expression is judged with it (#1181). The precedence is
//! Annex D.4.5's, tightest first: parentheses, `+`, `WITH`, `AND`, `OR`.
//! Operators are upper case only (D.2), so `or` is an identifier in a place no
//! identifier may stand and the text is refused. Identifiers compare without
//! regard to case (D.2).
//!
//! `AND` and `OR` chains are kept flat, so a long chain costs no stack; only a
//! parenthesis nests, and nesting past [`MAX_DEPTH`] is refused, because the
//! text comes from a package manifest the audit does not trust.

/// The deepest parenthesis nesting the parser reads before it refuses.
const MAX_DEPTH: usize = 32;

/// One parsed licence expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expression {
    /// `id`, `id+` or `id WITH exception`: one operand (D.4.3, D.4.4).
    Term {
        /// The licence identifier, with its `+` when written.
        licence: String,
        /// The exception a `WITH` attaches.
        exception: Option<String>,
    },
    /// `a AND b ...`: every part must be met.
    All(Vec<Expression>),
    /// `a OR b ...`: one choice must be met.
    Any(Vec<Expression>),
}

/// Why a text is not an SPDX licence expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Malformed {
    /// Nothing, or an empty group.
    Empty,
    /// A word that is not an identifier, or an operator where an operand goes.
    Operand,
    /// An operand where an operator or the end goes, a chained `WITH`, or a
    /// `)` that closes nothing.
    Trailing,
    /// A `(` that never closes.
    Unclosed,
    /// Groups nested past [`MAX_DEPTH`].
    TooDeep,
}

/// One token of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'text> {
    /// `(`.
    Open,
    /// `)`.
    Close,
    /// An identifier or an operator.
    Word(&'text str),
}

/// The tokens of `text`: parentheses, and the words between spaces.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    for word in text.split_ascii_whitespace() {
        let mut rest = word;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix('(') {
                found.push(Token::Open);
                rest = after;
                continue;
            }
            if let Some(after) = rest.strip_prefix(')') {
                found.push(Token::Close);
                rest = after;
                continue;
            }
            let (head, tail) = match rest.find(['(', ')']) {
                Some(end) => rest.split_at(end),
                None => (rest, ""),
            };
            found.push(Token::Word(head));
            rest = tail;
        }
    }
    found
}

/// Whether `word` is an identifier: letters, digits, `.`, `-` and `_`, with one
/// trailing `+` when `plus` allows it, and never an operator.
fn is_identifier(word: &str, plus: bool) -> bool {
    let body = match word.strip_suffix('+') {
        Some(body) if plus => body,
        _ => word,
    };
    !body.is_empty()
        && !matches!(word, "AND" | "OR" | "WITH")
        && body
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
}

/// A recursive-descent reader over one expression's tokens.
struct Reader<'text> {
    /// Every token of the expression.
    tokens: Vec<Token<'text>>,
    /// The index of the next unread token.
    at: usize,
}

impl<'text> Reader<'text> {
    /// The next token, left in place.
    fn peek(&self) -> Option<Token<'text>> {
        self.tokens.get(self.at).copied()
    }

    /// Consume the next token when it is the word `operator`.
    fn eat(&mut self, operator: &str) -> bool {
        let found = self.peek() == Some(Token::Word(operator));
        if found {
            self.at = self.at.saturating_add(1);
        }
        found
    }

    /// `all ("OR" all)*`, flat.
    fn any(&mut self, depth: usize) -> Result<Expression, Malformed> {
        let mut parts = vec![self.all(depth)?];
        while self.eat("OR") {
            parts.push(self.all(depth)?);
        }
        Ok(flatten(parts, Expression::Any))
    }

    /// `atom ("AND" atom)*`, flat.
    fn all(&mut self, depth: usize) -> Result<Expression, Malformed> {
        let mut parts = vec![self.atom(depth)?];
        while self.eat("AND") {
            parts.push(self.atom(depth)?);
        }
        Ok(flatten(parts, Expression::All))
    }

    /// `"(" any ")"`, or a term.
    fn atom(&mut self, depth: usize) -> Result<Expression, Malformed> {
        let Some(token) = self.peek() else {
            return refuse(Malformed::Operand);
        };
        self.at = self.at.saturating_add(1);
        match token {
            Token::Open => {
                let inner = depth.saturating_add(1);
                if inner > MAX_DEPTH {
                    return refuse(Malformed::TooDeep);
                }
                if self.peek() == Some(Token::Close) {
                    return refuse(Malformed::Empty);
                }
                let group = self.any(inner)?;
                match self.peek() {
                    Some(Token::Close) => {
                        self.at = self.at.saturating_add(1);
                        Ok(group)
                    }
                    None => refuse(Malformed::Unclosed),
                    Some(_) => refuse(Malformed::Trailing),
                }
            }
            Token::Close => refuse(Malformed::Operand),
            Token::Word(licence) if is_identifier(licence, true) => {
                let exception = if self.eat("WITH") {
                    match self.peek() {
                        Some(Token::Word(name)) if is_identifier(name, false) => {
                            self.at = self.at.saturating_add(1);
                            Some(name.to_owned())
                        }
                        _ => return refuse(Malformed::Operand),
                    }
                } else {
                    None
                };
                Ok(Expression::Term {
                    licence: licence.to_owned(),
                    exception,
                })
            }
            Token::Word(_) => refuse(Malformed::Operand),
        }
    }
}

/// The refusal `kind`, logged where it is made so an operator sees why a
/// licence was not read.
fn refuse<T>(kind: Malformed) -> Result<T, Malformed> {
    lgwks_std::trace::debug!(?kind, "spdx: the text is not a licence expression");
    Err(kind)
}

/// One part as itself; several under `group`.
fn flatten(mut parts: Vec<Expression>, group: fn(Vec<Expression>) -> Expression) -> Expression {
    if parts.len() == 1
        && let Some(only) = parts.pop()
    {
        return only;
    }
    group(parts)
}

/// `text` as an SPDX licence expression.
pub(crate) fn parse(text: &str) -> Result<Expression, Malformed> {
    let mut reader = Reader {
        tokens: tokens(text),
        at: 0,
    };
    if reader.tokens.is_empty() {
        return refuse(Malformed::Empty);
    }
    let expression = reader.any(0)?;
    if reader.at < reader.tokens.len() {
        return refuse(Malformed::Trailing);
    }
    Ok(expression)
}

/// Whether `text` is one term: `id`, `id+` or `id WITH exception`, the shape of
/// an `accepted_licenses` entry.
pub(crate) fn is_term(text: &str) -> bool {
    matches!(parse(text), Ok(Expression::Term { .. }))
}

/// One accepted term: the licence and the exception it carries, if any.
type Accepted = (String, Option<String>);

/// Whether `accepted` names the term `licence` (with `exception`) exactly.
fn admits(accepted: &[Accepted], licence: &str, exception: Option<&str>) -> bool {
    accepted.iter().any(|entry| {
        entry.0.eq_ignore_ascii_case(licence)
            && match (entry.1.as_deref(), exception) {
                (None, None) => true,
                (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
                (Some(_), None) | (None, Some(_)) => false,
            }
    })
}

/// The operands that keep `expression` from being met under `accepted`, in
/// the order written; empty when it is met.
///
/// An `OR` is met by one met choice and reports nothing then; when no choice is
/// met it reports every choice's operands. An `AND` reports each part's. A
/// `WITH` term is met only by the whole term: when the bare licence is accepted
/// it reports the exception alone, otherwise the licence and the exception.
fn unmet(expression: &Expression, accepted: &[Accepted]) -> Vec<String> {
    match *expression {
        Expression::Term {
            ref licence,
            ref exception,
        } => {
            if admits(accepted, licence, exception.as_deref()) {
                return Vec::new();
            }
            let mut missing = Vec::new();
            if exception.is_none() || !admits(accepted, licence, None) {
                missing.push(licence.clone());
            }
            missing.extend(exception.iter().cloned());
            missing
        }
        Expression::All(ref parts) => parts
            .iter()
            .flat_map(|part| unmet(part, accepted))
            .collect(),
        Expression::Any(ref parts) => {
            let mut missing = Vec::new();
            for part in parts {
                let each = unmet(part, accepted);
                if each.is_empty() {
                    return Vec::new();
                }
                missing.extend(each);
            }
            missing
        }
    }
}

/// The operands of the declared `expression` that `accepted` does not meet,
/// in the order written: empty when the expression is admitted.
///
/// A declared text that is not SPDX is reported whole, fail-closed: no licence
/// the audit cannot read is admitted. An accepted entry that is not one term
/// admits nothing.
pub(crate) fn rejected(expression: &str, accepted: &[String]) -> Vec<String> {
    let parsed = match parse(expression) {
        Ok(parsed) => parsed,
        Err(malformed) => {
            lgwks_std::trace::debug!(
                ?malformed,
                expression,
                "spdx: a declared licence is not SPDX"
            );
            return vec![expression.to_owned()];
        }
    };
    let terms: Vec<Accepted> = accepted
        .iter()
        .filter_map(|entry| match parse(entry) {
            Ok(Expression::Term { licence, exception }) => Some((licence, exception)),
            Ok(Expression::All(_) | Expression::Any(_)) => {
                lgwks_std::trace::debug!(
                    entry,
                    "spdx: an accepted entry is not one term; it admits nothing"
                );
                None
            }
            Err(malformed) => {
                lgwks_std::trace::debug!(
                    ?malformed,
                    entry,
                    "spdx: an accepted entry is not SPDX; it admits nothing"
                );
                None
            }
        })
        .collect();
    unmet(&parsed, &terms)
}

/// Each case cites the SPDX 2.3 Annex D clause it holds the parser to.
#[cfg(test)]
mod tests {
    use super::{Expression, Malformed, is_term, parse, rejected};

    /// A term with no exception.
    fn id(licence: &str) -> Expression {
        Expression::Term {
            licence: licence.to_owned(),
            exception: None,
        }
    }

    /// `rejected` under `accepted`, as owned strings.
    fn unmet(expression: &str, accepted: &[&str]) -> Vec<String> {
        let accepted: Vec<String> = accepted.iter().map(|entry| (*entry).to_owned()).collect();
        rejected(expression, &accepted)
    }

    /// D.4.5: `AND` binds tighter than `OR`, chains stay flat, and a group
    /// nests; parentheses written tight to a word split from it.
    #[test]
    fn precedence_and_grouping_build_the_tree_d_4_5() {
        assert_eq!(parse("MIT"), Ok(id("MIT")));
        assert_eq!(
            parse("A AND B OR C"),
            Ok(Expression::Any(vec![
                Expression::All(vec![id("A"), id("B")]),
                id("C")
            ]))
        );
        assert_eq!(
            parse("A AND (B OR C) AND D"),
            Ok(Expression::All(vec![
                id("A"),
                Expression::Any(vec![id("B"), id("C")]),
                id("D")
            ]))
        );
        assert_eq!(parse("(MIT)"), Ok(id("MIT")));
        assert_eq!(parse("((A OR B))"), parse("A OR B"));
    }

    /// D.4.4 and D.3: `WITH` makes one operand, and `+` stays on its licence.
    #[test]
    fn with_and_plus_are_one_operand_d_4_4() {
        assert_eq!(
            parse("Apache-2.0 WITH LLVM-exception"),
            Ok(Expression::Term {
                licence: "Apache-2.0".to_owned(),
                exception: Some("LLVM-exception".to_owned()),
            })
        );
        assert_eq!(parse("GPL-2.0+"), Ok(id("GPL-2.0+")));
        assert!(is_term("GPL-2.0+ WITH Classpath-exception-2.0"));
        assert!(!is_term("MIT OR Apache-2.0"));
        assert!(!is_term("MIT WITH"));
    }

    /// D.2 and D.4.5: every malformed shape gets its own typed refusal.
    #[test]
    fn each_malformed_shape_is_refused_by_kind_d_2() {
        let deep = format!("{}MIT{}", "(".repeat(33), ")".repeat(33));
        let shallow = format!("{}MIT{}", "(".repeat(32), ")".repeat(32));
        for (text, kind) in [
            ("", Malformed::Empty),
            ("   ", Malformed::Empty),
            ("()", Malformed::Empty),
            ("MIT OR", Malformed::Operand),
            ("OR MIT", Malformed::Operand),
            (")", Malformed::Operand),
            ("MIT/Apache-2.0", Malformed::Operand),
            ("MIT WITH GPL-2.0+", Malformed::Operand),
            ("MIT WITH (X)", Malformed::Operand),
            ("MIT or Apache-2.0", Malformed::Trailing),
            ("MIT Apache-2.0", Malformed::Trailing),
            ("A WITH B WITH C", Malformed::Trailing),
            ("(MIT) WITH X", Malformed::Trailing),
            ("MIT)", Malformed::Trailing),
            ("(MIT OR ISC", Malformed::Unclosed),
            ("(MIT ISC)", Malformed::Trailing),
            (deep.as_str(), Malformed::TooDeep),
        ] {
            assert_eq!(parse(text), Err(kind), "{text:?}");
        }
        assert_eq!(parse(&shallow), Ok(id("MIT")));
    }

    /// D.2: identifiers are matched without regard to case; operators are not.
    #[test]
    fn identifiers_match_without_case_and_operators_with_it_d_2() {
        assert!(unmet("mit", &["MIT"]).is_empty());
        assert!(
            unmet(
                "apache-2.0 WITH llvm-exception",
                &["Apache-2.0 WITH LLVM-exception"]
            )
            .is_empty()
        );
        assert_eq!(unmet("MIT", &["MIT-0"]), vec!["MIT".to_owned()]);
        assert_eq!(unmet("MIT-0", &["MIT"]), vec!["MIT-0".to_owned()]);
    }

    /// D.4.2 and D.4.3: one met `OR` choice admits, an `AND` names each unmet
    /// part, and a `WITH` term is met only whole.
    #[test]
    fn choices_and_conjunctions_report_only_what_is_unmet_d_4_2() {
        assert!(unmet("ISC OR MIT", &["MIT"]).is_empty());
        assert!(unmet("MIT OR ISC", &["MIT"]).is_empty());
        assert_eq!(unmet("ISC OR Zlib", &["MIT"]), vec!["ISC", "Zlib"]);
        assert_eq!(unmet("MIT AND ISC", &["MIT"]), vec!["ISC"]);
        assert_eq!(unmet("ISC AND MIT AND Zlib", &["MIT"]), vec!["ISC", "Zlib"]);
        assert_eq!(
            unmet("Apache-2.0 WITH LLVM-exception", &["Apache-2.0"]),
            vec!["LLVM-exception"]
        );
        assert_eq!(
            unmet("Apache-2.0 WITH LLVM-exception", &["MIT"]),
            vec!["Apache-2.0", "LLVM-exception"]
        );
        assert_eq!(
            unmet("Apache-2.0", &["Apache-2.0 WITH LLVM-exception"]),
            vec!["Apache-2.0"]
        );
    }

    /// Fail-closed: a declared text that is not SPDX is named whole, and an
    /// accepted entry that is not one term admits nothing.
    #[test]
    fn unreadable_text_is_refused_whole_and_admits_nothing() {
        assert_eq!(unmet("MIT or ISC", &["MIT"]), vec!["MIT or ISC"]);
        assert_eq!(unmet("MIT", &["MIT OR ISC"]), vec!["MIT"]);
        assert_eq!(unmet("MIT", &["(MIT"]), vec!["MIT"]);
        assert!(unmet("MIT", &["(MIT OR ISC", "MIT"]).is_empty());
    }
}
