//! The module tree of a set of Rust files, read from their source: which files
//! no build without `test` compiles (#946).
//!
//! A file is a module only through a `mod name;` declaration, so whether it is
//! test code is a fact about the declarations that load it, never about its own
//! text. The paths are the Rust Reference's ("Modules", the `path` attribute):
//!
//! | Declared in | `mod b;` loads | `#[path = "p"] mod b;` loads |
//! |---|---|---|
//! | a mod-rs file `dir/x.rs` | `dir/b.rs`, `dir/b/mod.rs` | `dir/p` |
//! | a non-mod-rs file `dir/a.rs` | `dir/a/b.rs`, `dir/a/b/mod.rs` | `dir/p` |
//! | inline `mod i { .. }` in a mod-rs file | `dir/i/b.rs`, `dir/i/b/mod.rs` | `dir/i/p` |
//! | inline `mod i { .. }` in `dir/a.rs` | `dir/a/i/b.rs`, `dir/a/i/b/mod.rs` | `dir/a/i/p` |
//!
//! A mod-rs file is a crate root, a `mod.rs`, `lib.rs` or `main.rs`, or a file
//! loaded through `#[path]`. A file one set holds may be loaded twice, as two
//! modules, so a node of the graph is a file plus whether it is read as mod-rs.
//! A crate root is a file no other file of the set declares: `lib.rs`, an
//! integration test, a binary. Roots are found in rounds, each taking the files
//! nothing still unread could declare, so a root is never mistaken for a module.
//!
//! A declaration is test-only when the estate's one test-code rule
//! ([`super::test_only_spans`], ADR 0113) covers it. A file is test code when
//! every node of it has a declarer and every declaration of that node is
//! test-only or sits in a test-only node. A file that does not parse declares
//! nothing, so what it would have loaded is read as shipped: the gate errs
//! towards reading code, never towards skipping it. A declaration a macro
//! writes (`cfg_if!`) is not read, for the same reason.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use tree_sitter::Node;

use super::syntax::{self, Fielded};
use super::{TestSpan, cfg};

/// One `mod name;` declaration as written.
pub(super) struct Declaration {
    /// The module's name.
    name: String,
    /// The `#[path = ".."]` on it, when it has one.
    path: Option<String>,
    /// The inline modules around it, outermost first: each one's directory
    /// part, its own `#[path]` when it has one and its name otherwise.
    inline: Vec<String>,
    /// Whether the test-code rule covers it.
    test: bool,
}

/// Every `mod name;` declaration of a parsed file, in source order. Inline
/// modules are walked; a function body is not, because a module declared in a
/// block is not a file the crate's tree loads by name.
pub(super) fn declarations(source: &str, root: Node<'_>) -> Vec<Declaration> {
    let spans = cfg::test_only_spans(source, root);
    let mut found = Vec::new();
    let mut inline = Vec::new();
    walk(source, root, &spans, &mut inline, &mut found);
    found
}

/// Read the module items under `parent` (a file or an inline module's body).
fn walk(
    source: &str,
    parent: Node<'_>,
    spans: &[TestSpan],
    inline: &mut Vec<String>,
    found: &mut Vec<Declaration>,
) {
    for item in syntax::named_kids(parent) {
        if item.kind() != "mod_item" {
            continue;
        }
        let Some(name) = item.by_field("name") else {
            continue;
        };
        let name = syntax::unraw(syntax::text(source, name)).to_owned();
        let path = path_attribute(source, item);
        match item.by_field("body") {
            Some(body) => {
                let part = match path {
                    Some(target) => target,
                    None => name,
                };
                inline.push(part);
                walk(source, body, spans, inline, found);
                inline.pop();
            }
            None => {
                let at = item.start_byte();
                found.push(Declaration {
                    name,
                    path,
                    inline: inline.clone(),
                    test: spans.iter().any(|span| span.bytes.contains(&at)),
                });
            }
        }
    }
}

/// The string of a `#[path = ".."]` above `item`.
fn path_attribute(source: &str, item: Node<'_>) -> Option<String> {
    syntax::attributes(item).into_iter().find_map(|attribute| {
        let attr = syntax::attribute(source, attribute)?;
        if attr.path.single() != Some("path") {
            return None;
        }
        syntax::string_value(source, attr.value?)
    })
}

/// A path with `.` dropped and each `..` taking back the part before it, as a
/// declaration names a file; a `..` with nothing before it is kept.
fn normal(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

/// Whether a file's name alone makes it mod-rs.
fn named_mod_rs(file: &Path) -> bool {
    matches!(
        file.file_name().and_then(|name| name.to_str()),
        Some("mod.rs" | "lib.rs" | "main.rs")
    )
}

/// The files `declaration` in `file` may load, each with whether it is then
/// read as mod-rs. Both candidates of a plain declaration are named; the caller
/// keeps the ones the set holds.
fn targets(file: &Path, mod_rs: bool, declaration: &Declaration) -> Vec<(PathBuf, bool)> {
    let dir = match file.parent() {
        Some(parent) => parent.to_path_buf(),
        None => PathBuf::new(),
    };
    let mut base = dir.clone();
    if !mod_rs && let Some(stem) = file.file_stem() {
        base.push(stem);
    }
    for part in &declaration.inline {
        base.push(part);
    }
    match declaration.path {
        Some(ref target) if declaration.inline.is_empty() => {
            vec![(normal(&dir.join(target)), true)]
        }
        Some(ref target) => vec![(normal(&base.join(target)), true)],
        None => vec![
            (
                normal(&base.join(format!("{}.rs", declaration.name))),
                false,
            ),
            (normal(&base.join(&declaration.name).join("mod.rs")), true),
        ],
    }
}

/// A node of the graph: a file of the set, and whether it is read as mod-rs.
type Module = (PathBuf, bool);

/// One declaration edge: whether it is test-only, and the module it sits in.
type Declarer = (bool, Module);

/// The files of a set no build without `test` compiles, from each file's
/// declarations (`None` for a file that did not parse). Paths are compared after
/// [`normal`], and answered as the caller spelled them.
pub(super) fn test_only(files: &BTreeMap<PathBuf, Option<Vec<Declaration>>>) -> BTreeSet<PathBuf> {
    let by_normal: BTreeMap<PathBuf, &PathBuf> =
        files.keys().map(|key| (normal(key), key)).collect();
    let declared = |file: &Path| files.get(file).and_then(Option::as_ref);
    let mut incoming: BTreeMap<Module, Vec<Declarer>> = BTreeMap::new();
    let mut reached: BTreeSet<Module> = BTreeSet::new();
    let mut unread: BTreeSet<PathBuf> = files.keys().cloned().collect();
    while !unread.is_empty() {
        let mut pending: Vec<Module> = Vec::new();
        for seed in roots(&unread, &by_normal, &declared) {
            unread.remove(&seed);
            if reached.insert((seed.clone(), true)) {
                pending.push((seed, true));
            }
        }
        while let Some(module) = pending.pop() {
            for declaration in declared(&module.0).into_iter().flatten() {
                for (target, mod_rs) in targets(&module.0, module.1, declaration) {
                    let Some(&key) = by_normal.get(&target) else {
                        continue;
                    };
                    let node = (key.clone(), mod_rs || named_mod_rs(key));
                    incoming
                        .entry(node.clone())
                        .or_default()
                        .push((declaration.test, module.clone()));
                    unread.remove(key);
                    if reached.insert(node.clone()) {
                        pending.push(node);
                    }
                }
            }
        }
    }
    let test_nodes = settle(&incoming);
    let mut files_of: BTreeMap<&PathBuf, bool> = BTreeMap::new();
    for node in &reached {
        let test = test_nodes.contains(node);
        files_of
            .entry(&node.0)
            .and_modify(|every| *every = *every && test)
            .or_insert(test);
    }
    files_of
        .into_iter()
        .filter(|entry| entry.1)
        .map(|entry| entry.0.clone())
        .collect()
}

/// The unread files nothing unread could declare, read either way; every
/// unread file when each is someone's candidate (a cycle a crate cannot hold).
fn roots<'f>(
    unread: &BTreeSet<PathBuf>,
    by_normal: &BTreeMap<PathBuf, &PathBuf>,
    declared: &impl Fn(&Path) -> Option<&'f Vec<Declaration>>,
) -> Vec<PathBuf> {
    let mut candidates: BTreeSet<&PathBuf> = BTreeSet::new();
    for file in unread {
        let readings: &[bool] = if named_mod_rs(file) {
            &[true]
        } else {
            &[true, false]
        };
        for declaration in declared(file).into_iter().flatten() {
            for &mod_rs in readings {
                for (target, _) in targets(file, mod_rs, declaration) {
                    if let Some(&key) = by_normal.get(&target)
                        && key != file
                    {
                        candidates.insert(key);
                    }
                }
            }
        }
    }
    let free: Vec<PathBuf> = unread
        .iter()
        .filter(|file| !candidates.contains(file))
        .cloned()
        .collect();
    if free.is_empty() {
        unread.iter().cloned().collect()
    } else {
        free
    }
}

/// The modules that are test code: declared, and every declaration test-only
/// or inside a module already found to be test code. Grows to a fixed point.
fn settle(incoming: &BTreeMap<Module, Vec<Declarer>>) -> BTreeSet<Module> {
    let mut test_nodes: BTreeSet<Module> = BTreeSet::new();
    loop {
        let grown: Vec<Module> = incoming
            .iter()
            .filter(|entry| !test_nodes.contains(entry.0))
            .filter(|entry| {
                entry
                    .1
                    .iter()
                    .all(|declarer| declarer.0 || test_nodes.contains(&declarer.1))
            })
            .map(|entry| entry.0.clone())
            .collect();
        if grown.is_empty() {
            return test_nodes;
        }
        test_nodes.extend(grown);
    }
}
