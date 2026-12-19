//! What a workflow's token may do, held under the edits that widen it.
//!
//! Source: PR #1078 moved `actions/checkout` to v7.0.1 in every workflow. A
//! checkout of a pull request's own code under a write token is the classic
//! way a fork's code reaches the repository's secrets, and v7 names the switch
//! (`allow-unsafe-pr-checkout`) that allows it. Every workflow already says
//! what its token may do; nothing says what it may not.
//!
//! Promise: no workflow's token, at the top or in a job, is above the ceiling
//! the repository gave it; and no workflow runs a fork's code in the
//! repository's context (`pull_request_target`, `allow-unsafe-pr-checkout`).
//!
//! The ceilings are the permissions the committed workflows hold today; a
//! deliberate widening is a change to this table, in the same review.

use crate::replay::replay_sweep;
use crate::sim::{Rng, Trace};
use crate::workflow_text::{
    Pair, Tree, Verdict, calls, children, code, committed, edited, ensure, indent, job_field,
    jobs_of, or_empty, row_at, rows_of, site, workflows,
};

/// (workflow file, job or "" for the top level, scope, highest level), with the
/// levels none = 0, read = 1, write = 2.
const CEILINGS: [(&str, &str, &str, u8); 22] = [
    ("ci.yml", "", "contents", 1),
    ("ci.yml", "", "packages", 2),
    ("ci.yml", "changes", "contents", 1),
    ("ci.yml", "changes", "pull-requests", 1),
    ("ci.yml", "changes", "packages", 1),
    ("ci.yml", "workspace_build", "contents", 1),
    ("ci.yml", "workspace_build", "actions", 1),
    ("ci.yml", "workspace_build", "packages", 2),
    ("ci.yml", "build_verdict", "contents", 1),
    ("ci.yml", "build_verdict", "actions", 1),
    ("ci.yml", "build_verdict", "pull-requests", 2),
    ("ci-image.yml", "", "contents", 1),
    ("ci-image.yml", "", "packages", 2),
    ("logical_ci.yml", "", "contents", 1),
    ("logical_ci.yml", "", "packages", 2),
    ("consumer-gate.yml", "", "contents", 1),
    ("cache-budget.yml", "", "actions", 2),
    // Dispatching ci.yml's warm run and re-running a run both need `actions: write` (#1382).
    ("dependabot-warm.yml", "warm", "actions", 2),
    ("dependabot-warm.yml", "warm", "contents", 1),
    ("dependabot-warm.yml", "retest", "actions", 2),
    ("dependabot-warm.yml", "retest", "contents", 1),
    ("dependabot-warm.yml", "retest", "pull-requests", 1),
];

/// The top levels of the two workflows with more than two scopes.
const PAGES: [(&str, &str, &str, u8); 3] = [
    ("pages.yml", "", "contents", 1),
    ("pages.yml", "", "pages", 2),
    ("pages.yml", "", "id-token", 2),
];

/// Every scope a `permissions:` block may name.
const SCOPES: [&str; 14] = [
    "actions",
    "attestations",
    "checks",
    "contents",
    "deployments",
    "discussions",
    "id-token",
    "issues",
    "models",
    "packages",
    "pages",
    "pull-requests",
    "security-events",
    "statuses",
];

/// The levels, lowest first.
const LEVELS: [&str; 3] = ["none", "read", "write"];

/// The last component of a path.
fn basename(file: &str) -> &str {
    match file.rsplit_once('/') {
        Some((_dir, leaf)) => leaf,
        None => file,
    }
}

/// The rank of a level, if it is one.
fn rank(level: &str) -> Option<u8> {
    LEVELS
        .iter()
        .position(|known| *known == level)
        .and_then(|at| u8::try_from(at).ok())
}

/// The highest rank the file's job (or top level, for `""`) may hold in `scope`.
fn ceiling(file: &str, job: &str, scope: &str) -> u8 {
    let table: Vec<&(&str, &str, &str, u8)> = CEILINGS
        .iter()
        .chain(PAGES.iter())
        .filter(|row| row.0 == basename(file))
        .collect();
    let own = table.iter().any(|row| row.1 == job);
    let owner = if own { job } else { "" };
    match table.iter().find(|row| row.1 == owner && row.2 == scope) {
        Some(row) => row.3,
        None => 0,
    }
}

/// One `permissions:` block.
struct Block {
    /// The workflow file.
    file: String,
    /// The job, or `""` for the top level.
    job: String,
    /// The row of the `permissions:` key.
    at: usize,
    /// What follows the colon on that row.
    inline: String,
    /// The scopes it lists.
    entries: Vec<Pair>,
}

/// Every `permissions:` block of the workflows.
fn blocks(tree: &Tree) -> Vec<Block> {
    let mut found = Vec::new();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for (at, row) in rows.iter().enumerate() {
            if indent(row) != 0 {
                continue;
            }
            if let Some(rest) = code(row).strip_prefix("permissions:") {
                found.push(Block {
                    file: file.clone(),
                    job: String::new(),
                    at,
                    inline: rest.trim().to_owned(),
                    entries: children(&rows, at, 0),
                });
            }
        }
        for job in jobs_of(&rows) {
            if let Some((at, inline)) = job_field(&rows, &job, "permissions") {
                found.push(Block {
                    file: file.clone(),
                    job: job.name.clone(),
                    at,
                    inline,
                    entries: children(&rows, at, 4),
                });
            }
        }
    }
    found
}

/// Why a token is wider than its ceiling, or a fork's code runs in the repository.
fn permission_problems(tree: &Tree) -> Vec<String> {
    let mut out = Vec::new();
    for (file, text) in workflows(tree) {
        if !blocks(tree)
            .iter()
            .any(|block| block.file == *file && block.job.is_empty())
        {
            out.push(format!("{} has no top-level `permissions:`", site(file, 1)));
        }
        for (index, row) in text.lines().enumerate() {
            for word in ["pull_request_target", "allow-unsafe-pr-checkout"] {
                if code(row).contains(word) {
                    out.push(format!(
                        "{} `{word}` runs a fork's code with the repository's token",
                        site(file, index.saturating_add(1))
                    ));
                }
            }
        }
    }
    for block in blocks(tree) {
        let at = site(&block.file, block.at.saturating_add(1));
        if !block.inline.is_empty() && block.inline != "{}" {
            out.push(format!(
                "{at} `permissions: {}` grants every scope",
                block.inline
            ));
        }
        for entry in &block.entries {
            let (row, scope, level) = (&entry.0, &entry.1, &entry.2);
            let here = site(&block.file, row.saturating_add(1));
            let Some(have) = rank(level) else {
                out.push(format!(
                    "{here} `{scope}: {level}` is not none, read or write"
                ));
                continue;
            };
            if !SCOPES.contains(&scope.as_str()) {
                out.push(format!("{here} `{scope}` is not a scope of the token"));
            } else if have > ceiling(&block.file, &block.job, scope) {
                out.push(format!(
                    "{here} `{scope}: {level}` is above the ceiling of `{}` in `{}`",
                    basename(&block.file),
                    block.job
                ));
            }
        }
    }
    out
}

/// A tree with an entry of a block set to `level`, or added when it is not there.
fn with_entry(tree: &Tree, block: &Block, scope: &str, level: &str) -> (Tree, usize) {
    let found = block
        .entries
        .iter()
        .find(|entry| entry.1 == scope)
        .map(|entry| entry.0);
    let pad = " ".repeat(
        indent(row_at(
            &rows_of(&or_empty(tree.get(&block.file).cloned())),
            block.at,
        ))
        .saturating_add(2),
    );
    let row = [pad.as_str(), scope, ": ", level].concat();
    let landed = match found {
        Some(at) => at,
        None => block.at.saturating_add(1),
    };
    let next = edited(tree, &block.file, |rows| match found {
        Some(at) => {
            if let Some(slot) = rows.get_mut(at) {
                *slot = row;
            }
        }
        None => rows.insert(landed, row),
    });
    (next, landed.saturating_add(1))
}

/// A tree with a block turned into an inline value.
fn inlined(tree: &Tree, block: &Block, value: &str) -> Tree {
    let end = match block.entries.last() {
        Some(entry) => entry.0.saturating_add(1),
        None => block.at.saturating_add(1),
    };
    edited(tree, &block.file, |rows| {
        let tail = rows.split_off(end.min(rows.len()));
        rows.truncate(block.at.saturating_add(1));
        if let Some(slot) = rows.get_mut(block.at) {
            let pad = " ".repeat(indent(slot));
            *slot = [pad.as_str(), "permissions: ", value].concat();
        }
        rows.extend(tail);
    })
}

/// Set one scope of one block and require exactly the refusal the ceiling gives.
fn set_scope(tree: &Tree, block: &Block, scope: &str, level: &str) -> Verdict {
    let (next, line) = with_entry(tree, block, scope, level);
    let found = permission_problems(&next);
    let above = rank(level) > Some(ceiling(&block.file, &block.job, scope));
    let at = site(&block.file, line);
    let hits = found.iter().filter(|problem| problem.contains(&at)).count();
    ensure(
        found.len() == usize::from(above) && hits == usize::from(above),
        || {
            format!(
                "`{scope}: {level}` at {at} in `{}`: the ceiling is {}, so it is above: {above}; got {found:?}",
                block.job,
                ceiling(&block.file, &block.job, scope)
            )
        },
    )
}

/// A seeded scope and level written into a seeded block.
fn seeded_scope(tree: &Tree, all: &[Block], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let block = rng.pick_named("blocks", all)?;
    let scope = *rng.pick_named("scopes", &SCOPES)?;
    let level = *rng.pick_named("levels", &LEVELS)?;
    set_scope(tree, block, scope, level)?;
    trace.record(&[block.file.as_str(), block.job.as_str(), scope, level].join(" "));
    Ok(())
}

/// A job copies a `permissions:` snippet: its own block, above the job's ceiling or not.
fn job_snippets(tree: &Tree) -> Verdict {
    let have: Vec<(String, String)> = blocks(tree)
        .iter()
        .map(|block| (block.file.clone(), block.job.clone()))
        .collect();
    let mut tried = 0_usize;
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            if have.contains(&(file.clone(), job.name.clone())) {
                continue;
            }
            for level in ["write", "read"] {
                let bad = rank(level) > Some(ceiling(file, &job.name, "contents"));
                let next = edited(tree, file, |lines| {
                    lines.insert(
                        job.start.saturating_add(1),
                        format!("      contents: {level}"),
                    );
                    lines.insert(job.start.saturating_add(1), "    permissions:".to_owned());
                });
                let found = permission_problems(&next);
                let at = site(file, job.start.saturating_add(3));
                ensure(
                    found.iter().any(|problem| problem.contains(&at)) == bad,
                    || {
                        format!(
                            "`contents: {level}` copied into `{}` of {file}: flagged must be {bad}: {found:?}",
                            job.name
                        )
                    },
                )?;
                tried = tried.saturating_add(1);
            }
        }
    }
    ensure(tried >= 10, || {
        format!("only {tried} job snippets were tried")
    })
}

/// The row of the workflow's `on:` key.
fn on_row(rows: &[&str]) -> Option<usize> {
    rows.iter()
        .position(|row| indent(row) == 0 && code(row).trim() == "on:")
}

/// Fork triggers, a token turned to `write-all` or `read-all`, a deleted top block.
fn trust_switches(tree: &Tree) -> Verdict {
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        let Some(on) = on_row(&rows) else {
            return crate::replay::refuse(format!("{file} has no `on:` to put a trigger under"));
        };
        let next = edited(tree, file, |lines| {
            lines.insert(on.saturating_add(1), "  pull_request_target:".to_owned())
        });
        let at = site(file, on.saturating_add(2));
        let found = permission_problems(&next);
        ensure(
            found
                .iter()
                .any(|problem| problem.contains(&at) && problem.contains("pull_request_target")),
            || format!("a `pull_request_target:` trigger added to {file} went unnamed: {found:?}"),
        )?;
    }
    for block in blocks(tree) {
        for value in ["write-all", "read-all"] {
            let found = permission_problems(&inlined(tree, &block, value));
            let at = site(&block.file, block.at.saturating_add(1));
            ensure(
                found
                    .iter()
                    .any(|problem| problem.contains(&at) && problem.contains(value)),
                || {
                    format!(
                        "`permissions: {value}` in `{}` of {} went unnamed: {found:?}",
                        block.job, block.file
                    )
                },
            )?;
        }
        let none = permission_problems(&inlined(tree, &block, "{}"));
        ensure(none.is_empty(), || {
            format!("`permissions: {{}}` is the narrowest token and was refused: {none:?}")
        })?;
    }
    Ok(())
}

/// `allow-unsafe-pr-checkout: true` added to every checkout that has no `with:`.
fn unsafe_checkouts(tree: &Tree) -> Verdict {
    let mut tried = 0_usize;
    for call in calls(tree)
        .iter()
        .filter(|call| call.action == "actions/checkout")
    {
        let Some(text) = tree.get(&call.file) else {
            continue;
        };
        let rows = rows_of(text);
        let step = crate::workflow_text::step_of(&rows, call.number.saturating_sub(1));
        if crate::workflow_text::step_field(&rows, &step, "with").is_some() {
            continue;
        }
        let pad = " ".repeat(step.col);
        let next = edited(tree, &call.file, |lines| {
            lines.insert(
                call.number,
                [pad.as_str(), "  allow-unsafe-pr-checkout: true"].concat(),
            );
            lines.insert(call.number, [pad.as_str(), "with:"].concat());
        });
        let at = site(&call.file, call.number.saturating_add(2));
        let found = permission_problems(&next);
        ensure(found.iter().any(|problem| problem.contains(&at)), || {
            format!(
                "`allow-unsafe-pr-checkout: true` added under {} went unnamed: {found:?}",
                call.site()
            )
        })?;
        tried = tried.saturating_add(1);
    }
    ensure(tried >= 5, || {
        format!("only {tried} checkouts without `with:` were found")
    })
}

/// A top-level block deleted, in every file that has one.
fn deleted_top(tree: &Tree) -> Verdict {
    for block in blocks(tree).iter().filter(|block| block.job.is_empty()) {
        let end = match block.entries.last() {
            Some(entry) => entry.0.saturating_add(1),
            None => block.at.saturating_add(1),
        };
        let next = edited(tree, &block.file, |rows| {
            let tail = rows.split_off(end.min(rows.len()));
            rows.truncate(block.at);
            rows.extend(tail);
        });
        let found = permission_problems(&next);
        ensure(
            found.iter().any(|problem| {
                problem.contains(&site(&block.file, 1)) && problem.contains("no top-level")
            }),
            || {
                format!(
                    "{} lost its `permissions:` and nothing said so: {found:?}",
                    block.file
                )
            },
        )?;
    }
    Ok(())
}

#[test]
fn sim_no_workflow_widens_a_token_past_its_ceiling() -> Verdict {
    // A bot-bumped checkout "needs" write access to push a fix, an agent copies a snippet that
    // says `permissions: write-all`, a maintainer enables `pull_request_target` to get secrets in a
    // fork's run: each is one line in a diff that reads as housekeeping.
    let tree = committed()?;
    let baseline = permission_problems(&tree);
    ensure(baseline.is_empty(), || {
        format!("the committed tokens already exceed their ceilings: {baseline:#?}")
    })?;
    let all = blocks(&tree);
    ensure(all.len() >= 9, || {
        format!("only {} permission blocks were found", all.len())
    })?;
    for block in &all {
        for entry in &block.entries {
            set_scope(&tree, block, &entry.1, "write")?;
            set_scope(&tree, block, &entry.1, "read")?;
        }
    }
    trust_switches(&tree)?;
    unsafe_checkouts(&tree)?;
    deleted_top(&tree)?;
    job_snippets(&tree)?;
    replay_sweep("scopes written into blocks", 96, |rng, trace| {
        seeded_scope(&tree, &all, rng, trace)
    })
}
