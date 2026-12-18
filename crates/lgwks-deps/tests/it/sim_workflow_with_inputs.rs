//! A `with:` key of a pinned action is an input that release declares.
//!
//! Source: PR #1078 moved `actions/checkout` and `actions/upload-artifact` to
//! new majors in five workflows. The runner ignores a `with:` key the action
//! does not declare and warns nowhere a person reads, so `if-no-file-found:
//! error` (a typo) is a guard that never guards, and a `retention-days` the
//! release refuses fails only when the run reaches that step.
//!
//! The test proves the checker clean on the committed text, then breaks the
//! text in memory (a typed key, a deleted key, a value out of range, a hidden
//! path with no flag) and requires a refusal that names the step's line.

use std::collections::BTreeMap;

use crate::workflow_text::{
    Call, Pair, Tree, Verdict, calls, committed, edited, ensure, indent, or_empty, step_of,
    with_of, with_value,
};

/// `actions/checkout@v7.0.1`'s declared inputs, read from its `action.yml`.
const CHECKOUT_INPUTS: [&str; 21] = [
    "repository",
    "ref",
    "token",
    "ssh-key",
    "ssh-known-hosts",
    "ssh-strict",
    "ssh-user",
    "persist-credentials",
    "path",
    "clean",
    "filter",
    "sparse-checkout",
    "sparse-checkout-cone-mode",
    "fetch-depth",
    "fetch-tags",
    "show-progress",
    "lfs",
    "submodules",
    "set-safe-directory",
    "github-server-url",
    "allow-unsafe-pr-checkout",
];

/// `actions/upload-artifact@v7.0.2`'s declared inputs.
const UPLOAD_INPUTS: [&str; 8] = [
    "name",
    "path",
    "if-no-files-found",
    "retention-days",
    "compression-level",
    "overwrite",
    "include-hidden-files",
    "archive",
];

/// `actions/download-artifact@v8`'s declared inputs.
const DOWNLOAD_INPUTS: [&str; 10] = [
    "name",
    "artifact-ids",
    "path",
    "pattern",
    "merge-multiple",
    "github-token",
    "repository",
    "run-id",
    "skip-decompress",
    "digest-mismatch",
];

/// The inputs that say which artifacts a download fetches.
const NAMERS: [&str; 3] = ["name", "pattern", "artifact-ids"];

/// The values an upload must not carry.
const BAD_VALUES: [(&str, &str); 7] = [
    ("retention-days", "120"),
    ("retention-days", "0"),
    ("retention-days", "ninety"),
    ("retention-days", "7d"),
    ("compression-level", "10"),
    ("if-no-files-found", "errror"),
    ("if-no-files-found", "Error"),
];

/// The inputs a pinned action declares, if this suite tracks it.
fn inputs_of(action: &str) -> Option<&'static [&'static str]> {
    match action {
        "actions/checkout" => Some(&CHECKOUT_INPUTS),
        "actions/upload-artifact" => Some(&UPLOAD_INPUTS),
        "actions/download-artifact" => Some(&DOWNLOAD_INPUTS),
        _ => None,
    }
}

/// A number inside `low..=high`.
fn within(text: &str, low: u32, high: u32) -> bool {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let have = text.bytes().fold(0_u32, |sum, byte| {
        sum.saturating_mul(10)
            .saturating_add(u32::from(byte.saturating_sub(b'0')))
    });
    low <= have && have <= high
}

/// Whether a path has a hidden component, which `upload-artifact` skips unless told.
fn hides(path: &str) -> bool {
    path.split('/')
        .any(|part| part.starts_with('.') && part != "." && part != "..")
}

/// Whether some problem names `at`.
fn names(problems: &[String], at: &str) -> bool {
    problems.iter().any(|problem| problem.contains(at))
}

/// Why the values an upload passes are wrong.
fn upload_values(at: &str, pairs: &[Pair]) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["name", "path"] {
        if with_value(pairs, key).is_none() {
            out.push(format!(
                "{at} an upload with no `{key}:` collides or uploads nothing"
            ));
        }
    }
    if let Some(days) = with_value(pairs, "retention-days")
        && !days.contains("${{")
        && !within(&days, 1, 90)
    {
        out.push(format!("{at} retention-days `{days}` is not 1 to 90"));
    }
    if let Some(level) = with_value(pairs, "compression-level")
        && !within(&level, 0, 9)
    {
        out.push(format!("{at} compression-level `{level}` is not 0 to 9"));
    }
    if let Some(policy) = with_value(pairs, "if-no-files-found")
        && !["error", "warn", "ignore"].contains(&policy.as_str())
    {
        out.push(format!(
            "{at} if-no-files-found `{policy}` is not error, warn or ignore"
        ));
    }
    let path = or_empty(with_value(pairs, "path"));
    if hides(&path) && with_value(pairs, "include-hidden-files").as_deref() != Some("true") {
        out.push(format!(
            "{at} path `{path}` is hidden and no `include-hidden-files: true` says to upload it"
        ));
    }
    out
}

/// A call with the `with:` pairs of its step.
struct Tracked<'call> {
    /// The call.
    call: &'call Call,
    /// Its `with:` rows.
    pairs: Vec<Pair>,
}

/// The tracked calls of the tree with their `with:` pairs.
fn tracked_steps<'call>(tree: &Tree, all: &'call [Call]) -> Vec<Tracked<'call>> {
    let mut rows_by_file: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (file, text) in tree {
        rows_by_file.insert(file.as_str(), text.lines().collect());
    }
    let mut out = Vec::new();
    for call in all.iter().filter(|call| inputs_of(&call.action).is_some()) {
        if let Some(rows) = rows_by_file.get(call.file.as_str()) {
            let step = step_of(rows, call.number.saturating_sub(1));
            out.push(Tracked {
                call,
                pairs: with_of(rows, &step),
            });
        }
    }
    out
}

/// Every `with:` problem of the tracked actions in the tree.
fn with_problems(tree: &Tree) -> Vec<String> {
    let all = calls(tree);
    let mut out = Vec::new();
    for step in tracked_steps(tree, &all) {
        let call = step.call;
        let at = call.site();
        let Some(declared) = inputs_of(&call.action) else {
            continue;
        };
        for pair in &step.pairs {
            if !declared.contains(&pair.1.as_str()) {
                out.push(format!(
                    "{at} `{}:` (line {}) is not an input of {}; the runner ignores it",
                    pair.1,
                    pair.0.saturating_add(1),
                    call.action
                ));
            }
        }
        if call.action == "actions/upload-artifact" {
            out.extend(upload_values(&at, &step.pairs));
        }
        let names_nothing = NAMERS
            .iter()
            .all(|key| with_value(&step.pairs, key).is_none());
        if call.action == "actions/download-artifact" && names_nothing {
            out.push(format!(
                "{at} a download that names nothing fetches every artifact"
            ));
        }
    }
    out
}

/// The spaces of the row at `row`.
fn pad_of(rows: &[String], row: usize) -> String {
    match rows.get(row) {
        Some(text) => " ".repeat(indent(text)),
        None => String::new(),
    }
}

/// Set (or, with `None`, delete) the `with:` row at `row` of the file.
fn rewrite_pair(tree: &Tree, file: &str, row: usize, key: &str, value: Option<&str>) -> Tree {
    edited(tree, file, |rows| {
        let pad = pad_of(rows, row);
        match (value, rows.get_mut(row)) {
            (Some(text), Some(slot)) => *slot = [pad.as_str(), key, ": ", text].concat(),
            (None, Some(_)) => {
                let tail = rows.split_off(row.saturating_add(1));
                rows.pop();
                rows.extend(tail);
            }
            (_, None) => {}
        }
    })
}

/// Insert a `key: value` row before the row at `row`, at its indentation.
fn insert_pair(tree: &Tree, file: &str, row: usize, key: &str, value: &str) -> Tree {
    edited(tree, file, |rows| {
        let pad = pad_of(rows, row);
        rows.insert(row, [pad.as_str(), key, ": ", value].concat());
    })
}

/// `key` mistyped three ways: a dropped letter, a doubled one, `-` as `_`.
fn typos(key: &str) -> Vec<String> {
    let dropped = or_empty(key.get(..key.len().saturating_sub(1)).map(str::to_owned));
    let mut out = vec![dropped, [key, "s"].concat(), key.replace('-', "_")];
    out.retain(|typo| typo != key);
    out
}

/// Whether deleting `key` from this step breaks a promise.
fn required(step: &Tracked<'_>, key: &str) -> bool {
    match step.call.action.as_str() {
        "actions/upload-artifact" => key == "name" || key == "path",
        "actions/download-artifact" => {
            let present = NAMERS
                .iter()
                .filter(|other| with_value(&step.pairs, other).is_some())
                .count();
            NAMERS.contains(&key) && present == 1
        }
        _ => false,
    }
}

/// Values an upload must not carry, and the hidden-path guard with its control.
fn values_and_hidden(tree: &Tree, steps: &[Tracked<'_>]) -> Verdict {
    let mut tried = 0_usize;
    for step in steps
        .iter()
        .filter(|step| step.call.action == "actions/upload-artifact")
    {
        let (file, at) = (step.call.file.as_str(), step.call.site());
        let Some(first) = step.pairs.first() else {
            continue;
        };
        for (key, bad) in BAD_VALUES {
            let next = match step.pairs.iter().find(|pair| pair.1 == key) {
                Some(pair) => rewrite_pair(tree, file, pair.0, key, Some(bad)),
                None => insert_pair(tree, file, first.0, key, bad),
            };
            let problems = with_problems(&next);
            ensure(names(&problems, &at), || {
                format!("{at} `{key}: {bad}` went unnamed")
            })?;
            tried = tried.saturating_add(1);
        }
        let Some(path) = step.pairs.iter().find(|pair| pair.1 == "path") else {
            continue;
        };
        let value = [".cache/", path.2.as_str()].concat();
        let hidden = rewrite_pair(tree, file, path.0, "path", Some(&value));
        ensure(names(&with_problems(&hidden), &at), || {
            format!("{at} uploads a hidden path with no flag")
        })?;
        let allowed = insert_pair(&hidden, file, path.0, "include-hidden-files", "true");
        let after = with_problems(&allowed);
        ensure(!names(&after, &at), || {
            format!("{at} says to include hidden files and is still refused: {after:?}")
        })?;
    }
    ensure(tried >= 60, || {
        format!("only {tried} bad values were tried")
    })
}

#[test]
fn sim_a_with_key_is_an_input_the_pinned_action_declares() -> Verdict {
    // `if-no-file-found: error` reads as a guard and is a typo the runner ignores, so the
    // upload that finds nothing passes green; a pasted `retention-days: 120` is refused only
    // when the run reaches the step; a path under `.cache/` uploads nothing since upload-artifact v4.4.
    let tree = committed()?;
    let baseline = with_problems(&tree);
    ensure(baseline.is_empty(), || {
        format!("the committed `with:` blocks are already wrong: {baseline:#?}")
    })?;
    let all = calls(&tree);
    let steps = tracked_steps(&tree, &all);
    ensure(steps.len() >= 30, || {
        format!("only {} tracked steps were found", steps.len())
    })?;
    for step in &steps {
        let at = step.call.site();
        let file = step.call.file.as_str();
        for pair in &step.pairs {
            for typo in typos(&pair.1) {
                let problems = with_problems(&rewrite_pair(&tree, file, pair.0, &typo, Some("x")));
                ensure(names(&problems, &at), || {
                    format!("{at} `{}` typed `{typo}` went unnamed", pair.1)
                })?;
            }
            let after = with_problems(&rewrite_pair(&tree, file, pair.0, &pair.1, None));
            let flagged = names(&after, &at);
            ensure(flagged == required(step, &pair.1), || {
                format!(
                    "{at} deleting `{}` must flag only a required key; flagged={flagged}: {after:?}",
                    pair.1
                )
            })?;
        }
    }
    values_and_hidden(&tree, &steps)
}
