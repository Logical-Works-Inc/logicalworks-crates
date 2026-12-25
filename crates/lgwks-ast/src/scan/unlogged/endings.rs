//! What an expression can end in: the reading of `break`, `if`, `match` and
//! blocks behind unlogged-err-raise.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use super::is_not_statement;
use crate::scan::syntax::{self, Fielded};

/// The values the `break`s of a file give, by the id of the loop or the
/// labelled block each leaves.
///
/// One walk finds them all, so each is given to one target: the nearest loop, or
/// the nearest with the label it names. An inner target may reuse an outer
/// label, and then takes the `break`s inside it.
pub(super) struct Breaks<'t>(BTreeMap<usize, Vec<Node<'t>>>);

impl<'t> Breaks<'t> {
    /// Every `break` under `root`.
    pub(super) fn of(source: &str, root: Node<'t>) -> Self {
        let mut walker = BreakWalker {
            source,
            open: Vec::new(),
            given: BTreeMap::new(),
        };
        walker.walk(root);
        Self(walker.given)
    }

    /// The values given to one loop or block.
    fn given(&self, target: Node<'t>) -> impl Iterator<Item = Node<'t>> {
        self.0.get(&target.id()).into_iter().flatten().copied()
    }
}

/// A loop or a labelled block that a `break` may leave.
struct Target<'s> {
    /// The id of its node.
    id: usize,
    /// The label it has.
    label: Option<&'s str>,
    /// Whether it is a loop, which a `break` with no label leaves.
    is_loop: bool,
}

/// The walk behind [`Breaks::of`].
struct BreakWalker<'s, 't> {
    /// The text the tree was parsed from.
    source: &'s str,
    /// What a `break` at this place could leave, innermost last.
    open: Vec<Target<'s>>,
    /// The values found, by target.
    given: BTreeMap<usize, Vec<Node<'t>>>,
}

impl<'t> BreakWalker<'_, 't> {
    /// Visit a node and everything under it.
    fn walk(&mut self, node: Node<'t>) {
        let kind = node.kind();
        if is_other_body(kind) {
            let outer = std::mem::take(&mut self.open);
            self.walk_children(node);
            self.open = outer;
            return;
        }
        let is_loop = matches!(
            kind,
            "loop_expression" | "while_expression" | "for_expression"
        );
        let label = label_of(self.source, node);
        if is_loop || (kind == "block" && label.is_some()) {
            let id = node.id();
            self.open.push(Target { id, label, is_loop });
            self.walk_children(node);
            self.open.pop();
            return;
        }
        if kind == "break_expression"
            && let Some(value) = broken_with(node)
        {
            let mut around = self.open.iter().rev();
            let target = around.find(|target| match label {
                Some(_) => target.label == label,
                None => target.is_loop,
            });
            if let Some(target) = target {
                self.given.entry(target.id).or_default().push(value);
            }
        }
        self.walk_children(node);
    }

    /// Visit every named child of a node.
    fn walk_children(&mut self, node: Node<'t>) {
        for child in syntax::named_kids(node) {
            self.walk(child);
        }
    }
}

/// The value a `break` gives. The grammar reads `break (value).then()` as calls
/// that start at `break`, so there the value is the whole of them.
fn broken_with(node: Node<'_>) -> Option<Node<'_>> {
    let mut given = syntax::named_kids(node).into_iter();
    if let Some(value) = given.find(|child| child.kind() != "label") {
        return Some(value);
    }
    let mut value = node;
    while let Some(outer) = value.parent()
        && outer.start_byte() == node.start_byte()
        && matches!(
            outer.kind(),
            "call_expression" | "field_expression" | "try_expression" | "await_expression"
        )
    {
        value = outer;
    }
    (value.id() != node.id()).then_some(value)
}

/// The value a node only wraps: what is in parentheses, those after a `break`,
/// which the grammar reads as its arguments, among them.
pub(super) fn unwrapped(node: Node<'_>) -> Option<Node<'_>> {
    let held = match node.kind() {
        "parenthesized_expression" => node,
        "call_expression" if node.by_field("function")?.kind() == "break_expression" => {
            node.by_field("arguments")?
        }
        _ => return None,
    };
    match *syntax::named_kids(held).as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// The expressions `value` can end in: itself, or what the last expression of
/// its blocks, the branches of its `if`s and `match`es and the `break`s of its
/// loops and labelled blocks end in. An expression statement with no `;` before
/// the last one is an ending too, because only a `cfg` on each lets a value
/// stand there. No node is read twice, so the cost is that of the text.
pub(super) fn endings<'t>(breaks: &Breaks<'t>, value: Node<'t>) -> Vec<Node<'t>> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        if !seen.insert(node.id()) {
            continue;
        }
        if let Some(inner) = unwrapped(node) {
            pending.push(inner);
            continue;
        }
        match node.kind() {
            "loop_expression" => pending.extend(breaks.given(node)),
            "block" => {
                pending.extend(breaks.given(node));
                let mut statements = syntax::named_kids(node);
                statements.retain(|statement| !is_not_statement(*statement));
                let last = statements.last().copied();
                pending.extend(statements.into_iter().filter(|statement| {
                    statement.kind() == "expression_statement"
                        || last.is_some_and(|last| last.id() == statement.id())
                }));
            }
            "expression_statement" => {
                let dropped = syntax::kids(node)
                    .last()
                    .is_some_and(|end| end.kind() == ";");
                if !dropped {
                    pending.extend(syntax::named_kids(node));
                }
            }
            "if_expression" => {
                pending.extend(node.by_field("consequence"));
                pending.extend(node.by_field("alternative"));
            }
            "match_expression" => pending.extend(node.by_field("body")),
            "match_arm" => pending.extend(node.by_field("value")),
            "else_clause" | "match_block" | "unsafe_block" => {
                pending.extend(syntax::named_kids(node));
            }
            _ => found.push(node),
        }
    }
    found
}

/// The label a loop or a block has, or a `break` names.
fn label_of<'s>(source: &'s str, node: Node<'_>) -> Option<&'s str> {
    let mut children = syntax::named_kids(node).into_iter();
    let label = children.find(|child| child.kind() == "label")?;
    Some(syntax::text(source, label))
}

/// Whether a node of this kind holds a body of its own, which a `break` or a
/// `return` inside does not leave.
pub(super) fn is_other_body(kind: &str) -> bool {
    matches!(kind, "closure_expression" | "function_item" | "async_block")
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fmt::Write as _;

    use super::{Breaks, endings};
    use crate::scan::each_node;
    use crate::scan::syntax::Fielded;
    use crate::{Language, try_parse};

    /// How many endings the one function of `source` has.
    fn count(source: &str) -> Result<usize, Box<dyn Error>> {
        let parsed = try_parse(source, Language::Rust)?;
        let root = parsed.root().get_inner_node();
        let breaks = Breaks::of(source, root);
        let mut found = 0_usize;
        each_node(root, |node| {
            if let Some(body) = node
                .by_field("body")
                .filter(|_| node.kind() == "function_item")
            {
                found = found.saturating_add(endings(&breaks, body).len());
            }
        });
        Ok(found)
    }

    /// Each level adds the endings it writes and no more, whether every level
    /// reuses one label or each breaks to all the levels around it.
    #[test]
    fn endings_grow_with_the_text_and_not_with_the_labels() -> Result<(), Box<dyn Error>> {
        for depth in 1..=60_usize {
            let shadowed = format!(
                "fn f() {{ {}{}{} }}",
                "'a: loop { break 'a ".repeat(depth),
                "Err(E::A)",
                " }".repeat(depth)
            );
            assert_eq!(count(&shadowed)?, 1, "{depth} levels of one label");

            let mut breaks = 1_usize;
            let mut ladder = String::from("fn f() { ");
            for level in 0..depth {
                write!(ladder, "'l{level}: loop {{ ")?;
                for outer in 0..=level {
                    write!(ladder, "if x() {{ break 'l{outer} Err(E::A); }} ")?;
                    breaks = breaks.saturating_add(1);
                }
                write!(ladder, "break 'l{level} ")?;
            }
            ladder.push_str("Err(E::A)");
            ladder.push_str(" }".repeat(depth).as_str());
            ladder.push_str(" }");
            assert_eq!(
                count(&ladder)?,
                breaks,
                "{depth} levels that break to each one outside"
            );
        }
        Ok(())
    }
}
