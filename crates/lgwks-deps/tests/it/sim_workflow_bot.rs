//! The update bot's reach over the actions the workflows run.
//!
//! Source: PR #1078 is the bot's own bump of `uses:` lines, and the
//! `dependabot.yml` entry above it says it covers "the composite action the
//! workflows call". A `github-actions` entry with only `directory: "/"` reads
//! `.github/workflows` and nothing else; the composite actions under
//! `.github/actions/*` call remote actions too, and those never get a bump PR.
//!
//! Promise: every remote action a composite action calls sits under a
//! directory the bot is told to read, so no pin the workflows depend on goes
//! stale unseen.

use std::collections::{BTreeMap, BTreeSet};

use crate::workflow_text::{
    Tree, Verdict, calls, code, committed, edited, ensure, flow_list, indent, rows_of, unquote,
};

/// The bot's file inside the tree.
const BOT: &str = ".github/dependabot.yml";

/// The directories the `github-actions` entries of `text` read.
fn actions_dirs(text: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut inside = false;
    let mut list_at: Option<usize> = None;
    for row in rows_of(text) {
        let body = code(row);
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(open) = list_at {
            if indent(body) > open && trimmed.starts_with("- ") {
                if inside {
                    dirs.push(unquote(trimmed.trim_start_matches("- ")));
                }
                continue;
            }
            list_at = None;
        }
        if let Some(kind) = trimmed.strip_prefix("- package-ecosystem:") {
            inside = unquote(kind) == "github-actions";
        } else if let Some(one) = trimmed.strip_prefix("directory:") {
            if inside {
                dirs.push(unquote(one));
            }
        } else if let Some(many) = trimmed.strip_prefix("directories:") {
            match flow_list(many) {
                Some(listed) if inside => dirs.extend(listed),
                Some(_) => {}
                None => list_at = Some(indent(body)),
            }
        }
    }
    dirs
}

/// Whether the directory pattern `pattern` reads `path`: `*` is one segment,
/// `**` any depth, anything else must match whole.
fn covers(pattern: &str, path: &str) -> bool {
    let want: Vec<&str> = pattern.split('/').collect();
    let have: Vec<&str> = path.split('/').collect();
    fits(&want, &have)
}

/// Segment-wise match behind `covers`.
fn fits(want: &[&str], have: &[&str]) -> bool {
    match want.split_first() {
        None => have.is_empty(),
        Some((&"**", rest)) => (0..=have.len()).any(|cut| match have.split_at_checked(cut) {
            Some((_, tail)) => fits(rest, tail),
            None => false,
        }),
        Some((&head, rest)) => match have.split_first() {
            Some((&seen, tail)) => (head == "*" || head == seen) && fits(rest, tail),
            None => false,
        },
    }
}

/// What the bot misses: whether `/` is unread, and the composite actions with a
/// remote call that no entry reads, with the call that proves it.
struct Blind {
    /// No github-actions entry reads `/`.
    no_root: bool,
    /// Composite action name to the sites of its unread remote calls.
    unread: BTreeMap<String, Vec<String>>,
}

/// Where the bot's reach stops short of the tree's remote calls.
fn blind_spots(tree: &Tree) -> Blind {
    let text = match tree.get(BOT) {
        Some(found) => found.as_str(),
        None => "",
    };
    let dirs = actions_dirs(text);
    let mut unread: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for call in calls(tree) {
        let Some(rest) = call.file.strip_prefix(".github/actions/") else {
            continue;
        };
        let Some((name, _)) = rest.split_once('/') else {
            continue;
        };
        let path = format!("/.github/actions/{name}");
        if !dirs.iter().any(|dir| covers(dir, &path)) {
            unread.entry(name.to_owned()).or_default().push(format!(
                "{} `{}@{}`",
                call.site(),
                call.action,
                call.git_ref
            ));
        }
    }
    Blind {
        no_root: !dirs.iter().any(|dir| dir == "/"),
        unread,
    }
}

/// The tree with the github-actions entry's directory row replaced by `rows`.
fn with_dirs(tree: &Tree, rows: &[&str]) -> Tree {
    edited(tree, BOT, |all| {
        let mut inside = false;
        let mut next = Vec::new();
        for row in all.drain(..) {
            let body = row.trim();
            if let Some(kind) = body.strip_prefix("- package-ecosystem:") {
                inside = unquote(kind) == "github-actions";
            }
            if inside && (body.starts_with("directory:") || body.starts_with("directories:")) {
                inside = false;
                next.extend(rows.iter().map(|line| (*line).to_owned()));
            } else {
                next.push(row);
            }
        }
        *all = next;
    })
}

/// The composite actions that call a remote action.
fn owners(tree: &Tree) -> BTreeSet<String> {
    calls(tree)
        .iter()
        .filter_map(|call| call.file.strip_prefix(".github/actions/"))
        .filter_map(|rest| rest.split_once('/'))
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// The reader flagged exactly `names` and, if `no_root`, the missing root.
fn expect(tree: &Tree, label: &str, no_root: bool, names: &BTreeSet<String>) -> Verdict {
    let found = blind_spots(tree);
    let flagged: BTreeSet<String> = found.unread.keys().cloned().collect();
    ensure(found.no_root == no_root && &flagged == names, || {
        format!(
            "{label}: root missing {} (want {no_root}), flagged {flagged:?} (want {names:?})",
            found.no_root
        )
    })
}

/// The update bot reads every directory a remote `uses:` lives in.
#[test]
fn sim_dependabot_sees_every_action_a_composite_action_calls() -> Verdict {
    // A maintainer trusts the comment above `directory: "/"` that says the composite
    // action is covered; composite actions pin remote actions that no bump PR will
    // ever touch, and the pins rot until a runner image drops their node.
    let tree = committed()?;
    ensure(!owners(&tree).is_empty(), || {
        "no composite action with a remote call was found to guard".to_owned()
    })?;
    let found = blind_spots(&tree);
    let lines: Vec<String> = found
        .unread
        .iter()
        .flat_map(|(name, sites)| {
            sites.iter().map(move |site| {
                format!("{site} in composite `{name}`: no github-actions entry of {BOT} reads it")
            })
        })
        .collect();
    ensure(!found.no_root && lines.is_empty(), || {
        format!(
            "the bot misses pinned actions (no root: {}):\n  {}",
            found.no_root,
            lines.join("\n  ")
        )
    })
}

/// The reader itself tells a covering entry from a lookalike.
#[test]
fn sim_the_bot_reader_tells_cover_from_lookalike() -> Verdict {
    // A directory list that names a lookalike, a shallower glob, a commented row or
    // a cargo entry must not count as cover, or the real test above could be quieted
    // by a change that reads nothing.
    let tree = committed()?;
    let owned = owners(&tree);
    ensure(owned.len() >= 2, || {
        format!("want two composite owners, saw {owned:?}")
    })?;
    let none = BTreeSet::new();
    let root = "    directory: \"/\"";
    expect(&with_dirs(&tree, &[root]), "root only", false, &owned)?;
    expect(
        &with_dirs(&tree, &["    directories: [\"/\", \"/.github/actions/*\"]"]),
        "star glob",
        false,
        &none,
    )?;
    expect(
        &with_dirs(
            &tree,
            &[
                "    directories:",
                "      - \"/\"",
                "      - \"/.github/actions/**\"",
            ],
        ),
        "deep glob in a block list",
        false,
        &none,
    )?;
    expect(
        &with_dirs(&tree, &["    directories: [\"/\", \"/.github/*\"]"]),
        "one segment too shallow",
        false,
        &owned,
    )?;
    expect(
        &with_dirs(
            &tree,
            &[root, "    # directories: [\"/.github/actions/*\"]"],
        ),
        "commented out",
        false,
        &owned,
    )?;
    expect(
        &with_dirs(&tree, &["    directories: [\"/.github/actions/*\"]"]),
        "no root",
        true,
        &none,
    )?;
    for name in &owned {
        let one = format!("/.github/actions/{name}");
        let lookalike = format!("    directories: [\"/\", \"{one}-old\"]");
        let only: BTreeSet<String> = owned
            .iter()
            .filter(|other| *other == name)
            .cloned()
            .collect();
        expect(
            &with_dirs(&tree, &[&lookalike]),
            "lookalike of one",
            false,
            &owned,
        )?;
        let exact = format!("    directories: [\"/\", \"{one}\"]");
        let rest: BTreeSet<String> = owned.difference(&only).cloned().collect();
        expect(
            &with_dirs(&tree, &[&exact]),
            "one named exactly",
            false,
            &rest,
        )?;
    }
    let cargo_only = edited(&with_dirs(&tree, &[root]), BOT, |all| {
        all.push("  - package-ecosystem: cargo".to_owned());
        all.push("    directories: [\"/.github/actions/*\"]".to_owned());
    });
    expect(&cargo_only, "a cargo entry is not cover", false, &owned)
}
