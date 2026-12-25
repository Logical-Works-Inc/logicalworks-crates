//! Which items exist only under `cfg(test)`, and which attributes mark a test.
//!
//! The scan skips test code for the error rules, so it has to say what test
//! code is. `#[test]`, `#[test_case]` and `#[rstest]` are tests; a `#[cfg(..)]`
//! is test-only when no assignment of its other atoms can satisfy it with `test`
//! false, decided by exhaustive SAT over at most [`MAX_CFG_ATOMS`] atoms.

use std::collections::{BTreeSet, HashMap};

use tree_sitter::Node;

use super::TestSpan;
use super::syntax::{self, Path, Tok};

/// The most free atoms a `cfg` may have before the scan stops enumerating
/// assignments and declines to call it test-only.
const MAX_CFG_ATOMS: usize = 12;

/// One parsed meta item: `name`, `name(..)` or `name = value`.
#[derive(Clone, Debug)]
pub(super) enum Meta {
    /// A bare path.
    Path(Path),
    /// A path with a parenthesised list. `children` is `None` when the list is
    /// not a well-formed meta list; every reader degrades conservatively then.
    List {
        /// The list's path (`all`, `any`, `not`, `feature`).
        path: Path,
        /// The entries, or `None` when they do not parse.
        children: Option<Vec<Meta>>,
    },
    /// `path = value`, with the value rendered as an atom key would carry it.
    NameValue {
        /// The left-hand path.
        path: Path,
        /// The value: a literal's text, or `..` for any other expression.
        value: String,
    },
}

/// The identifier token at `at`.
fn ident_at(tokens: &[Tok], at: usize) -> Option<&str> {
    tokens.get(at).and_then(Tok::ident)
}

/// The punctuation token at `at`.
fn punct_at(tokens: &[Tok], at: usize) -> Option<&str> {
    tokens.get(at).and_then(Tok::punct)
}

/// A path at `at` in `tokens`, advancing `at` past it.
fn parse_path(tokens: &[Tok], at: &mut usize) -> Option<Path> {
    let mut path = Path::default();
    if punct_at(tokens, *at) == Some("::") {
        path.leading = true;
        *at = at.saturating_add(1);
    }
    loop {
        path.segments
            .push(syntax::unraw(ident_at(tokens, *at)?).to_owned());
        *at = at.saturating_add(1);
        let more =
            punct_at(tokens, *at) == Some("::") && ident_at(tokens, at.saturating_add(1)).is_some();
        if !more {
            return Some(path);
        }
        *at = at.saturating_add(1);
    }
}

/// One meta item at `at`, advancing `at` past it.
fn parse_meta(tokens: &[Tok], at: &mut usize) -> Option<Meta> {
    let path = parse_path(tokens, at)?;
    if let Some(inner) = tokens.get(*at).and_then(Tok::group) {
        *at = at.saturating_add(1);
        return Some(Meta::List {
            path,
            children: parse_list(inner),
        });
    }
    if punct_at(tokens, *at) != Some("=") {
        return Some(Meta::Path(path));
    }
    *at = at.saturating_add(1);
    let start = *at;
    while tokens.get(*at).is_some() && punct_at(tokens, *at) != Some(",") {
        *at = at.saturating_add(1);
    }
    let value = tokens.get(start..*at)?;
    let rendered = match value.len() {
        0 => return None,
        1 => match value.first().and_then(Tok::literal) {
            Some(literal) => literal.to_owned(),
            None => "..".to_owned(),
        },
        _ => "..".to_owned(),
    };
    Some(Meta::NameValue {
        path,
        value: rendered,
    })
}

/// A comma-separated meta list with an optional trailing comma, or `None` when
/// any entry does not parse.
pub(super) fn parse_list(tokens: &[Tok]) -> Option<Vec<Meta>> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        found.push(parse_meta(tokens, &mut at)?);
        if at >= tokens.len() {
            break;
        }
        if punct_at(tokens, at) != Some(",") {
            return None;
        }
        at = at.saturating_add(1);
    }
    Some(found)
}

/// The single meta item an attribute's arguments are, or `None` when they are
/// anything else (a bare `#[cfg]`, an empty list, token soup). One trailing
/// comma is the same item: the Reference's grammar is
/// `cfg ( ConfigurationPredicate ,? )`.
fn single_meta(tokens: &[Tok]) -> Option<Meta> {
    let mut at = 0;
    let meta = parse_meta(tokens, &mut at)?;
    if punct_at(tokens, at) == Some(",") {
        at = at.saturating_add(1);
    }
    (at == tokens.len()).then_some(meta)
}

/// What one `cfg` expression evaluates to under one assignment of its atoms.
///
/// `Unevaluated` is an answer of its own rather than a value substituted for a
/// missing one: an atom the assignment never recorded means the walk that
/// collected the atoms and the evaluation that reads them understood different
/// shapes out of one expression, which is this scanner disagreeing with itself.
/// That is not a value the expression has, and folding it into `Satisfied`
/// would make the disagreement invisible to every caller above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// The expression holds under this assignment.
    Satisfied,
    /// The expression does not hold under this assignment.
    Unsatisfied,
    /// The expression could not be evaluated under this assignment.
    Unevaluated,
}

impl Verdict {
    /// Whether the expression can hold under some assignment. An expression
    /// this scanner could not evaluate is one it refuses to call test-only: an
    /// item kept in scope is a candidate for a finding, and an item dropped is a
    /// clean report for source nobody read.
    const fn may_hold(self) -> bool {
        matches!(self, Self::Satisfied | Self::Unevaluated)
    }

    /// `all` of two conjuncts: one unsatisfied conjunct is enough.
    const fn all(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unsatisfied, _) | (_, Self::Unsatisfied) => Self::Unsatisfied,
            (Self::Satisfied, Self::Satisfied) => Self::Satisfied,
            _ => Self::Unevaluated,
        }
    }

    /// `any` of two disjuncts: one satisfied disjunct is enough.
    const fn any(self, other: Self) -> Self {
        match (self, other) {
            (Self::Satisfied, _) | (_, Self::Satisfied) => Self::Satisfied,
            (Self::Unsatisfied, Self::Unsatisfied) => Self::Unsatisfied,
            _ => Self::Unevaluated,
        }
    }

    /// `not`: negating "unknown" is still unknown.
    const fn negate(self) -> Self {
        match self {
            Self::Satisfied => Self::Unsatisfied,
            Self::Unsatisfied => Self::Satisfied,
            Self::Unevaluated => Self::Unevaluated,
        }
    }
}

/// Structural rendering of a cfg atom: canonical where token text is
/// incidental, and identity-consistent within each SAT problem, which is all
/// the solver requires.
fn atom_key(meta: &Meta) -> String {
    match *meta {
        Meta::Path(ref path) => path.render(),
        Meta::List {
            ref path,
            ref children,
        } => {
            let head = path.render();
            match *children {
                Some(ref entries) => {
                    let inner = entries.iter().map(atom_key).collect::<Vec<_>>().join(",");
                    format!("{head}({inner})")
                }
                None => format!("{head}(?)"),
            }
        }
        Meta::NameValue {
            ref path,
            ref value,
        } => format!("{}={value}", path.render()),
    }
}

/// The combinator a list is, when its path is exactly that identifier.
fn combinator(path: &Path) -> Option<&str> {
    path.single()
        .filter(|name| matches!(*name, "all" | "any" | "not"))
}

/// Collect every free atom of a `cfg` expression, recursing through `all`,
/// `any` and `not`.
///
/// `test` is deliberately not collected: it is supplied as a fixed `false`, so
/// treating it as a free variable would let the solver satisfy an expression it
/// cannot satisfy in a non-test build. A combinator whose arguments do not parse
/// is recorded by its own text, which keeps the expression unsolvable rather
/// than silently dropping the atom.
fn collect_atoms(meta: &Meta, atoms: &mut BTreeSet<String>) {
    match *meta {
        Meta::Path(ref path) if path.single() == Some("test") => {}
        Meta::List {
            ref path,
            children: Some(ref entries),
        } if combinator(path).is_some() => {
            for entry in entries {
                collect_atoms(entry, atoms);
            }
        }
        Meta::Path(_) | Meta::List { .. } | Meta::NameValue { .. } => {
            atoms.insert(atom_key(meta));
        }
    }
}

/// A `cfg` expression with each free atom replaced by its bit in an
/// assignment, so one assignment evaluates with no key rendering or lookup.
enum Compiled {
    /// A fixed verdict: `test`, an atom no assignment records, or a
    /// combinator whose arguments do not parse.
    Fixed(Verdict),
    /// The free atom at this bit of the assignment.
    Atom(usize),
    /// `all(..)`.
    All(Vec<Compiled>),
    /// `any(..)`.
    Any(Vec<Compiled>),
    /// `not(..)` of exactly one entry.
    Not(Box<Compiled>),
}

/// Compiles `meta` against `atoms`, the sorted free atoms whose positions are
/// the assignment bits; `test` is fixed false.
fn compile(meta: &Meta, atoms: &HashMap<String, usize>) -> Compiled {
    match *meta {
        Meta::Path(ref path) if path.single() == Some("test") => {
            Compiled::Fixed(Verdict::Unsatisfied)
        }
        Meta::List {
            ref path,
            ref children,
        } => match (combinator(path), children.as_deref()) {
            (Some("all"), Some(entries)) => {
                Compiled::All(entries.iter().map(|entry| compile(entry, atoms)).collect())
            }
            (Some("any"), Some(entries)) => {
                Compiled::Any(entries.iter().map(|entry| compile(entry, atoms)).collect())
            }
            (Some("not"), Some(entries)) => match entries.first() {
                Some(only) if entries.len() == 1 => Compiled::Not(Box::new(compile(only, atoms))),
                _ => compile_atom(meta, atoms),
            },
            (Some("all" | "any"), None) => Compiled::Fixed(Verdict::Unevaluated),
            _ => compile_atom(meta, atoms),
        },
        Meta::Path(_) | Meta::NameValue { .. } => compile_atom(meta, atoms),
    }
}

/// One atom's bit, or `Unevaluated` when no assignment records it.
fn compile_atom(meta: &Meta, atoms: &HashMap<String, usize>) -> Compiled {
    match atoms.get(atom_key(meta).as_str()) {
        Some(&bit) => Compiled::Atom(bit),
        None => Compiled::Fixed(Verdict::Unevaluated),
    }
}

/// Evaluate a compiled `cfg` expression under one assignment of its free
/// atoms, bit `n` holding atom `n`.
fn evaluate(compiled: &Compiled, assignment: usize) -> Verdict {
    match *compiled {
        Compiled::Fixed(verdict) => verdict,
        Compiled::Atom(bit) => {
            if assignment & (1 << bit) != 0 {
                Verdict::Satisfied
            } else {
                Verdict::Unsatisfied
            }
        }
        Compiled::All(ref entries) => entries.iter().fold(Verdict::Satisfied, |held, entry| {
            held.all(evaluate(entry, assignment))
        }),
        Compiled::Any(ref entries) => entries.iter().fold(Verdict::Unsatisfied, |held, entry| {
            held.any(evaluate(entry, assignment))
        }),
        Compiled::Not(ref only) => evaluate(only, assignment).negate(),
    }
}

/// Whether no assignment of the atoms outside `test` can satisfy the
/// expression, i.e. the item exists only under `cfg(test)`.
fn requires_test(meta: &Meta) -> bool {
    let mut atoms = BTreeSet::new();
    collect_atoms(meta, &mut atoms);
    if atoms.len() > MAX_CFG_ATOMS {
        return false;
    }
    let width = atoms.len();
    let bits: HashMap<String, usize> = atoms
        .into_iter()
        .enumerate()
        .map(|(bit, atom)| (atom, bit))
        .collect();
    let compiled = compile(meta, &bits);
    !(0..(1usize << width)).any(|assignment| evaluate(&compiled, assignment).may_hold())
}

/// True when one attribute marks its item as test-only: a test harness macro
/// (`test`, `test_case`, `rstest`) or a `cfg` that cannot hold outside `test`.
///
/// The `cfg` arm reads its arguments as a single meta item; an attribute whose
/// arguments are not a well-formed one (a bare `#[cfg]`, or token soup) is not a
/// test marker and answers `false`.
fn is_test_attribute(source: &str, item: Node<'_>) -> bool {
    let Some(attr) = syntax::attribute(source, item) else {
        return false;
    };
    if attr
        .path
        .last()
        .is_some_and(|name| matches!(name, "test" | "test_case" | "rstest"))
    {
        return true;
    }
    attr.path.single() == Some("cfg")
        && attr
            .arguments
            .is_some_and(|tree| is_test_predicate(&syntax::tokens(source, tree)))
}

/// Whether the arguments of a `cfg` are one predicate that needs `test`.
fn is_test_predicate(arguments: &[Tok]) -> bool {
    single_meta(arguments).is_some_and(|meta| requires_test(&meta))
}

/// Whether the tokens of an attribute in a macro's text are a `cfg` that needs
/// `test`.
pub(super) fn is_test_cfg(attribute: &[Tok]) -> bool {
    match *attribute {
        [ref name, ref arguments] => {
            name.ident().map(syntax::unraw) == Some("cfg")
                && arguments.group().is_some_and(is_test_predicate)
        }
        _ => false,
    }
}

/// True for an item whose attributes mark it test-only.
pub(super) fn is_test_item(source: &str, item: Node<'_>) -> bool {
    syntax::attributes(item)
        .into_iter()
        .any(|attribute| is_test_attribute(source, attribute))
}

/// Every item under `root` that exists only in test builds, in source order.
///
/// A test item is one span and its children are not listed again. An inner
/// `#![cfg(test)]` gates what holds it: the whole file at the root, the module
/// whose body it opens anywhere else. The walk holds one stack of the nodes
/// still to visit, so a deep tree costs heap, never call stack; the checked
/// parse has already bounded its depth and size.
pub(super) fn test_only_spans(source: &str, root: Node<'_>) -> Vec<TestSpan> {
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let children = syntax::named_kids(node);
        let gated = children.iter().any(|child| {
            child.kind() == "inner_attribute_item" && is_test_attribute(source, *child)
        });
        if gated {
            found.push(gate_span(source, node));
            continue;
        }
        for child in children {
            if child.kind() == "attribute_item" {
                continue;
            }
            if is_test_item(source, child) {
                found.push(item_span(child));
            } else {
                pending.push(child);
            }
        }
    }
    found.sort_by_key(|span| span.bytes.start);
    found
}

/// What an inner test `cfg` inside `holder` gates: the whole source at the
/// root, the item a declaration list is the body of, or the holder itself.
fn gate_span(source: &str, holder: Node<'_>) -> TestSpan {
    match holder.parent() {
        None => TestSpan {
            bytes: 0..source.len(),
            lines: 1..=source.lines().count().max(1),
        },
        Some(owner) if holder.kind() == "declaration_list" => item_span(owner),
        Some(_) => item_span(holder),
    }
}

/// An item's span: from its first outer attribute to its last byte, as bytes
/// and as 1-based inclusive lines.
fn item_span(item: Node<'_>) -> TestSpan {
    let first = match syntax::attributes(item).first() {
        Some(attribute) => *attribute,
        None => item,
    };
    let start = first.start_position().row.saturating_add(1);
    let end = item.end_position();
    // A node whose last byte is a newline ends at column 0 of the next row.
    let last = if end.column == 0 && end.row >= start {
        end.row
    } else {
        end.row.saturating_add(1)
    };
    TestSpan {
        bytes: first.start_byte()..item.end_byte(),
        lines: start..=last.max(start),
    }
}

/// True when an attribute names a test or a test helper: `test`, or any name
/// starting with `test_`.
///
/// Deliberately looser than [`is_test_item`]: this decides only whether to
/// disable a rule, so a helper wrongly classified as test-only costs a missed
/// finding for that helper alone, never a false accusation on production code.
pub(super) fn is_test_or_helper(source: &str, item: Node<'_>) -> bool {
    syntax::attributes(item).into_iter().any(|attribute| {
        match syntax::attribute(source, attribute) {
            Some(attr) => attr
                .path
                .last()
                .is_some_and(|name| name == "test" || name.starts_with("test_")),
            None => false,
        }
    })
}
