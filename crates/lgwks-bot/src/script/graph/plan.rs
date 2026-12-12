//! A graph declaration checked and indexed before any node runs: the refusal
//! that names what cannot run, and the plan the scheduler reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{FlowError, GraphNode, MAX_GRAPH_NODES};

/// Refuse a declaration that cannot run, naming what is wrong.
///
/// The check runs before any node starts and before the step is entered, so
/// an unrunnable graph costs nothing and records nothing.
pub(super) fn validate<T>(nodes: &[GraphNode<'_, T>]) -> Result<(), FlowError> {
    if let Some(reason) = refusal_reason(nodes) {
        lgwks_std::trace::debug!(
            reason = reason.as_str(),
            "validate: refusing a declaration that cannot run"
        );
        return Err(FlowError::graph(reason));
    }
    Ok(())
}

/// The first reason `nodes` cannot run: an empty graph, a past-ceiling graph,
/// an empty name, a duplicate name, an unknown or self need, or a cycle.
fn refusal_reason<T>(nodes: &[GraphNode<'_, T>]) -> Option<String> {
    if nodes.is_empty() {
        return Some(String::from("a graph runs at least one node"));
    }
    if nodes.len() > MAX_GRAPH_NODES {
        return Some(format!(
            "a graph runs at most {MAX_GRAPH_NODES} nodes, got {}",
            nodes.len()
        ));
    }
    let mut seen: BTreeSet<Arc<str>> = BTreeSet::new();
    for node in nodes {
        if node.name.is_empty() {
            return Some(String::from("a node is named the empty string"));
        }
        if !seen.insert(Arc::clone(&node.name)) {
            return Some(format!("a node is declared twice: {}", node.name));
        }
    }
    for node in nodes {
        for need in node.needs.iter() {
            if !seen.contains(need) {
                return Some(format!(
                    "{} needs {}, which no node declares",
                    node.name, need
                ));
            }
            if need == &node.name {
                return Some(format!("{} needs itself", node.name));
            }
        }
    }
    // Kahn's pass over names: what never reaches zero waits on a cycle. A
    // node's count is every need it lists, and a finished name releases it
    // once however often it lists that name, so a repeated need never
    // reaches zero. The dependants are indexed once, so a finished name
    // visits what needs it rather than every node.
    let mut outstanding: BTreeMap<Arc<str>, usize> = nodes
        .iter()
        .map(|node| (Arc::clone(&node.name), node.needs.len()))
        .collect();
    let mut dependants: BTreeMap<&str, Vec<&Arc<str>>> = BTreeMap::new();
    for node in nodes {
        let mut listed: BTreeSet<&str> = BTreeSet::new();
        for need in node.needs.iter() {
            if listed.insert(need.as_ref()) {
                dependants
                    .entry(need.as_ref())
                    .or_default()
                    .push(&node.name);
            }
        }
    }
    let mut ready: Vec<Arc<str>> = outstanding
        .iter()
        .filter(|item| *item.1 == 0)
        .map(|item| Arc::clone(item.0))
        .collect();
    while let Some(name) = ready.pop() {
        outstanding.remove(name.as_ref());
        for dependant in dependants.get(name.as_ref()).into_iter().flatten() {
            if let Some(count) = outstanding.get_mut(*dependant) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    ready.push(Arc::clone(dependant));
                }
            }
        }
    }
    outstanding
        .keys()
        .next()
        .map(|name| format!("the needs cycle through {name}: nothing can start it"))
}

/// A validated declaration as indices: each node's needs, its dependants, and
/// its height, the longest chain of work from it to the end of the graph.
pub(super) struct Plan {
    /// The names, in declaration order.
    pub(super) names: Vec<Arc<str>>,
    /// Each node's needs, as declaration indices.
    pub(super) needs: Vec<Vec<usize>>,
    /// The nodes that need each node, as declaration indices.
    pub(super) dependants: Vec<Vec<usize>>,
    /// Each node's own work plus the heaviest chain of dependants below it.
    pub(super) height: Vec<u64>,
}

impl Plan {
    /// The plan of a declaration [`validate`] accepted.
    pub(super) fn of<T>(nodes: &[GraphNode<'_, T>]) -> Result<Self, FlowError> {
        let index: BTreeMap<Arc<str>, usize> = nodes
            .iter()
            .enumerate()
            .map(|(at, node)| (Arc::clone(&node.name), at))
            .collect();
        let mut needs = Vec::with_capacity(nodes.len());
        let mut dependants: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        for (at, node) in nodes.iter().enumerate() {
            let mut resolved = Vec::with_capacity(node.needs.len());
            for need in node.needs.iter() {
                let of = *index
                    .get(need)
                    .ok_or_else(|| FlowError::graph(format!("{need} is not a declared node")))?;
                resolved.push(of);
                if let Some(below) = dependants.get_mut(of) {
                    below.push(at);
                }
            }
            needs.push(resolved);
        }
        // A topological order, then heights from the leaves up.
        let mut unmet: Vec<usize> = needs.iter().map(Vec::len).collect();
        let mut queue: Vec<usize> = unmet
            .iter()
            .enumerate()
            .filter(|entry| *entry.1 == 0)
            .map(|entry| entry.0)
            .collect();
        let mut order = Vec::with_capacity(nodes.len());
        while let Some(at) = queue.pop() {
            order.push(at);
            if let Some(below) = dependants.get(at) {
                for &next in below {
                    if let Some(count) = unmet.get_mut(next) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            queue.push(next);
                        }
                    }
                }
            }
        }
        let mut height: Vec<u64> = nodes.iter().map(|node| node.work).collect();
        for &at in order.iter().rev() {
            let below = match dependants.get(at) {
                Some(list) => list
                    .iter()
                    .filter_map(|next| height.get(*next))
                    .fold(0_u64, |heaviest, chain| heaviest.max(*chain)),
                None => 0,
            };
            if let Some(own) = height.get_mut(at) {
                *own = own.saturating_add(below);
            }
        }
        Ok(Self {
            names: nodes.iter().map(|node| Arc::clone(&node.name)).collect(),
            needs,
            dependants,
            height,
        })
    }
}
