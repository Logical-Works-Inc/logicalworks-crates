//! Rule 4's release jobs (ADR 0066): each job `release_jobs` names builds what
//! ships, so it pins `[toolchain] release` in its hosted-rust step and ends its
//! build in `ONE_TOOLCHAIN`, which fails the job unless rustup holds the release
//! alone. hosted-rust uninstalls every other toolchain and turns rustup's
//! auto-install off, so a second toolchain that any later step installed is still
//! in rustup's list when the proof runs. The job is read line by line, so its
//! keys must be plain and its actions known for that read to see every step.

use std::collections::BTreeSet;

use crate::lanes::Manifest;
use crate::pins::{indent, next_line_value, structural, uncommented};

/// The action that pins a job's toolchain and turns rustup's auto-install off.
const HOSTED: &str = "./.github/actions/hosted-rust";
/// The action that ends a release job's build: it fails the job unless rustup
/// holds the release alone and the `rustc` on `PATH` is the release's.
const ONE_TOOLCHAIN: &str = "./.github/actions/one-toolchain";
/// The actions a release job may use: a local one by its path, a remote one by
/// its name before `@`. None installs or selects a toolchain, so the proof covers
/// every step; any other action is code the gate never read.
const RELEASE_USES: &[&str] = &[
    "actions/checkout",
    HOSTED,
    "./.github/actions/kache-report",
    ONE_TOOLCHAIN,
    "actions/configure-pages",
    "actions/upload-pages-artifact",
    "actions/deploy-pages",
];
/// The keys a release job's step may hold, each spelled plain. A quoted key, a
/// flow mapping, an anchor or an alias is YAML the line reader cannot place.
const STEP_KEYS: &[&str] = &[
    "name:",
    "id:",
    "uses:",
    "with:",
    "run:",
    "shell:",
    "env:",
    "if:",
    "continue-on-error:",
    "timeout-minutes:",
    "working-directory:",
];
/// The keys a release job may hold. `container:` and `services:` bring a
/// toolchain past rustup, a job-level `uses:` runs steps the gate never read,
/// and `continue-on-error:` lets a failed proof pass.
const JOB_KEYS: &[&str] = &[
    "name:",
    "needs:",
    "if:",
    "runs-on:",
    "timeout-minutes:",
    "env:",
    "steps:",
    "strategy:",
    "environment:",
    "permissions:",
    "concurrency:",
    "outputs:",
];
/// The root entries a release job may name: the trees the gate reads (`.github`
/// only as `.github/actions`, and `scripts`) and the build's output. Any other
/// entry holds files no rule here reads, so a step could run one unseen.
const READ_ROOTS: &[&str] = &[".github", "scripts", "target"];
/// The prefixes of the variables a release job may expand: the runner's own. A
/// path a step builds from one is read whole, so `$GITHUB_WORKSPACE/crates` is
/// still refused; any other variable may hold a name built at run time.
const READ_VARIABLES: &[&str] = &["GITHUB_", "RUNNER_"];

/// `line` as the path reader sees it: quotes and backslashes dropped, so
/// `crat'es'` reads as `crates`; each `${{ .. }}` opened into its words; each
/// `${NAME}` written `$NAME`; and the brackets of a flow sequence that is the
/// whole value dropped.
fn plain(line: &str) -> String {
    let unquoted: String = line
        .chars()
        .filter(|ch| !matches!(*ch, '"' | '\'' | '\\'))
        .collect();
    let opened = unquoted.replace("${{", " ").replace("}}", " ");
    let mut text = String::with_capacity(opened.len());
    let mut rest = opened.as_str();
    while let Some((head, tail)) = rest.split_once("${") {
        text.push_str(head);
        match tail.split_once('}') {
            Some((name, after))
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_') =>
            {
                text.push('$');
                text.push_str(name);
                rest = after;
            }
            _ => {
                text.push_str("${");
                rest = tail;
            }
        }
    }
    text.push_str(rest);
    if let Some((key, value)) = text.split_once(": ")
        && let Some(items) = value
            .trim()
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
    {
        return format!("{key}: {items}");
    }
    text
}

/// Whether `word` names a file past the read trees or builds a name at run time:
/// a root entry outside `READ_ROOTS`, `.github` past `.github/actions`, `..`, a
/// glob or brace, a backtick, or a `$` that opens no `READ_VARIABLES` name
/// (`$(..)`, `$1`, `$d`).
fn unread_word(entries: &[String], word: &str) -> bool {
    if word.contains(['*', '?', '[', ']', '{', '}', '`']) {
        return true;
    }
    if word.split('$').skip(1).any(|after| {
        !READ_VARIABLES
            .iter()
            .any(|prefix| after.starts_with(prefix))
    }) {
        return true;
    }
    let parts: Vec<&str> = word
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    parts.iter().enumerate().any(|(at, part)| {
        *part == ".."
            || (*part == ".github" && parts.get(at.saturating_add(1)) != Some(&"actions"))
            || (!READ_ROOTS.contains(part) && entries.iter().any(|entry| entry == part))
    })
}

/// The words of `lines` that `unread_word` refuses, each once. A comment and a
/// blank line hold none.
fn unread_words(entries: &[String], lines: &[&str]) -> BTreeSet<String> {
    lines
        .iter()
        .filter(|line| structural(line))
        .flat_map(|line| {
            plain(uncommented(line))
                .split(|ch: char| ch.is_whitespace() || ";&|()<>=,:".contains(ch))
                .filter(|word| unread_word(entries, word))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The lines of a release job the path reader reads: every line but the job's
/// and each step's own `name:` (text a person reads, never run) and the block
/// `with:` of a hosted-rust step (inputs the gate reads as names, never paths).
fn read_lines<'text>(block: &[&'text str], all: &[Vec<&'text str>]) -> Vec<&'text str> {
    let child = block
        .iter()
        .find(|line| structural(line))
        .map(|line| indent(line));
    let mut skipped: Vec<*const u8> = block
        .iter()
        .filter(|line| Some(indent(line)) == child && line.trim_start().starts_with("name:"))
        .map(|line| line.as_ptr())
        .collect();
    for step in all {
        if let Some((at, _)) = own(step, "name:")
            && let Some(line) = step.get(at)
        {
            skipped.push(line.as_ptr());
        }
        let Some((at, "")) = own(step, "with:") else {
            continue;
        };
        if used(step) != Some(HOSTED) {
            continue;
        }
        let column = step.first().map(|line| key_column(line));
        skipped.extend(
            step.iter()
                .skip(at)
                .enumerate()
                .take_while(|entry| {
                    entry.0 == 0 || !structural(entry.1) || Some(indent(entry.1)) > column
                })
                .map(|(_, line)| line.as_ptr()),
        );
    }
    block
        .iter()
        .filter(|line| !skipped.contains(&line.as_ptr()))
        .copied()
        .collect()
}

/// The lines of the workflow's top-level `env:` and `defaults:`, which every
/// job reads: a `BASH_ENV` or a `working-directory` there runs in each step.
fn top_lines(workflow: &str) -> Vec<&str> {
    let mut on = false;
    workflow
        .lines()
        .filter(|line| {
            if structural(line) && !line.starts_with(' ') {
                on = matches!(line.trim_end(), "env:" | "defaults:");
                return false;
            }
            on
        })
        .collect()
}

/// The lines of job `job` in `workflow`: from its `  <job>:` key to the next key
/// at the same indent, or `None` unless the workflow has one top-level `jobs:` and
/// one such key in it. Keys are read only in the `jobs:` section, at its own
/// indent: a block scalar's text there is deeper, so it never reads as a job.
fn job_block<'text>(workflow: &'text str, job: &str) -> Option<Vec<&'text str>> {
    let mut tops = workflow
        .lines()
        .enumerate()
        .filter(|entry| entry.1.trim_end() == "jobs:");
    let (start, _) = tops.next()?;
    if tops.next().is_some() {
        return None;
    }
    let section: Vec<&str> = workflow
        .lines()
        .skip(start.checked_add(1)?)
        .take_while(|line| !structural(line) || line.starts_with(' '))
        .collect();
    let key = format!("  {job}:");
    let mut keys = section
        .iter()
        .enumerate()
        .filter(|entry| entry.1.trim_end() == key);
    let (at, _) = keys.next()?;
    if keys.next().is_some() {
        return None;
    }
    Some(
        section
            .iter()
            .skip(at.checked_add(1)?)
            .take_while(|line| !structural(line) || line.starts_with("   "))
            .copied()
            .collect(),
    )
}

/// The steps of a job's block, each the lines of one `- ` item of its `steps:`.
/// `steps:` counts only at the job's own key indent, and only once: a block
/// scalar's text sits deeper, and a job with two `steps:` keys yields no steps, so
/// the caller refuses it.
fn steps<'text>(block: &[&'text str]) -> Vec<Vec<&'text str>> {
    let Some(child) = block
        .iter()
        .find(|line| structural(line))
        .map(|line| indent(line))
    else {
        return Vec::new();
    };
    let mut keys = block
        .iter()
        .enumerate()
        .filter(|entry| indent(entry.1) == child && entry.1.trim() == "steps:");
    let (Some((at, _)), None) = (keys.next(), keys.next()) else {
        return Vec::new();
    };
    let body: Vec<&str> = block
        .iter()
        .skip(at.saturating_add(1))
        .take_while(|line| {
            !structural(line)
                || indent(line) > child
                || (indent(line) == child && line.trim_start().starts_with("- "))
        })
        .copied()
        .collect();
    let Some(item) = body.iter().find(|line| line.trim_start().starts_with("- ")) else {
        return Vec::new();
    };
    let at = indent(item);
    let mut found: Vec<Vec<&str>> = Vec::new();
    for line in body {
        let opens = indent(line) == at && line.trim_start().starts_with("- ");
        match found.last_mut() {
            Some(step) if !opens => step.push(line),
            _ if opens => found.push(vec![line]),
            _ => {}
        }
    }
    found
}

/// The key text of one line of a step: past its indent and a leading `-`.
fn key_text(line: &str) -> &str {
    let line = line.trim_start();
    match line.strip_prefix('-') {
        Some(item) => item.trim_start(),
        None => line,
    }
}

/// The value of `key` in one line of a step, without quotes or a trailing comment.
fn value<'text>(line: &'text str, key: &str) -> Option<&'text str> {
    let rest = key_text(line).strip_prefix(key)?;
    Some(uncommented(rest).trim().trim_matches(['"', '\'']))
}

/// The column a line's key starts at, past its indent and a leading `- `.
fn key_column(line: &str) -> usize {
    line.len().saturating_sub(key_text(line).len())
}

/// The index and value of the step's own `key`: a line at the column the step's
/// `- ` opens, never a key nested in a mapping or written in a block scalar.
fn own<'text>(step: &[&'text str], key: &str) -> Option<(usize, &'text str)> {
    let column = key_column(step.first()?);
    step.iter().enumerate().find_map(|(at, line)| {
        (key_column(line) == column).then_some(())?;
        Some((at, value(line, key)?))
    })
}

/// The step's own `uses:` value.
fn used<'text>(step: &[&'text str]) -> Option<&'text str> {
    own(step, "uses:").map(|(_, action)| action)
}

/// The values of the `toolchain:` keys among the direct children of the step's
/// own block `with:`, each on its key's line or as the plain scalar on the next; a
/// line deeper than the first child is a block scalar's text, a comment or blank
/// line is no line of YAML, and text inside another key's value is never a pin. A
/// flow `with: {..}` pins nothing.
fn with_pins(step: &[&str]) -> Vec<String> {
    let Some((at, "")) = own(step, "with:") else {
        return Vec::new();
    };
    let Some(column) = step.first().map(|line| key_column(line)) else {
        return Vec::new();
    };
    let inner: Vec<&str> = step
        .iter()
        .skip(at.saturating_add(1))
        .filter(|line| structural(line))
        .take_while(|line| indent(line) > column)
        .copied()
        .collect();
    let Some(child) = inner.first().map(|line| indent(line)) else {
        return Vec::new();
    };
    inner
        .iter()
        .enumerate()
        .filter(|entry| indent(entry.1) == child)
        .filter_map(|(at, line)| match value(line, "toolchain:")? {
            "" => next_line_value(&inner, at),
            pin => Some(pin),
        })
        .map(|pin| pin.trim_matches(['"', '\'']))
        .filter(|pin| !pin.is_empty() && !pin.starts_with('$'))
        .map(str::to_owned)
        .collect()
}

/// Whether `action` is one of `RELEASE_USES`: a local entry exactly, a remote
/// entry followed by its `@` ref.
fn release_use(action: &str) -> bool {
    RELEASE_USES.iter().any(|entry| {
        if entry.starts_with('.') {
            action == *entry
        } else {
            action
                .strip_prefix(entry)
                .is_some_and(|rest| rest.starts_with('@'))
        }
    })
}

/// Whether the step holds a line the reader cannot place: a key outside
/// `STEP_KEYS` or written twice at the step's own column, or a line shallower
/// than that column.
fn odd_step(step: &[&str]) -> bool {
    let Some(first) = step.first() else {
        return true;
    };
    let column = key_column(first);
    let mut seen: Vec<&str> = Vec::new();
    for (at, line) in step.iter().enumerate() {
        if !structural(line) {
            continue;
        }
        let (depth, text) = if at == 0 {
            (column, key_text(line))
        } else {
            (indent(line), line.trim_start())
        };
        if depth < column {
            return true;
        }
        if depth > column {
            continue;
        }
        let Some(key) = STEP_KEYS.iter().find(|key| text.starts_with(**key)) else {
            return true;
        };
        if seen.contains(key) {
            return true;
        }
        seen.push(key);
    }
    false
}

/// Whether the job's block holds a key outside `JOB_KEYS` at its own indent, or
/// a line shallower than that indent.
fn odd_job(block: &[&str]) -> bool {
    let Some(child) = block
        .iter()
        .find(|line| structural(line))
        .map(|line| indent(line))
    else {
        return true;
    };
    block.iter().filter(|line| structural(line)).any(|line| {
        indent(line) < child
            || (indent(line) == child
                && !JOB_KEYS
                    .iter()
                    .any(|key| line.trim_start().starts_with(key)))
    })
}

/// The structure a release job needs for `ONE_TOOLCHAIN` to prove its build:
/// plain keys, actions from `RELEASE_USES` alone, and one unconditional proof
/// step pinned to `release`, after which no step runs a command or a hosted-rust.
fn proof_problems(
    name: &str,
    job: &str,
    release: &str,
    block: &[&str],
    all: &[Vec<&str>],
) -> Vec<String> {
    let mut found = Vec::new();
    if odd_job(block) || all.iter().any(|step| odd_step(step)) {
        found.push(format!(
            "{name} job {job:?} holds a key outside the plain set a release job may use \
             ({JOB_KEYS:?} for the job, {STEP_KEYS:?} for a step), so the gate cannot read \
             what its steps run"
        ));
    }
    let foreign: BTreeSet<&str> = all
        .iter()
        .filter_map(|step| used(step))
        .filter(|action| !release_use(action))
        .collect();
    if !foreign.is_empty() {
        found.push(format!(
            "{name} job {job:?} uses {foreign:?}, outside {RELEASE_USES:?}, so a step may build \
             on a toolchain the gate never read"
        ));
    }
    let proofs: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|entry| used(entry.1) == Some(ONE_TOOLCHAIN))
        .map(|entry| entry.0)
        .collect();
    let Some((&at, &[])) = proofs.split_first() else {
        found.push(format!(
            "{name} job {job:?} runs {} {ONE_TOOLCHAIN} steps, and needs exactly one to prove \
             that toolchain.release {release:?} alone built it",
            proofs.len()
        ));
        return found;
    };
    let Some(proof) = all.get(at) else {
        return found;
    };
    if own(proof, "if:").is_some() || own(proof, "continue-on-error:").is_some() {
        found.push(format!(
            "{name} job {job:?} runs {ONE_TOOLCHAIN} under `if:` or `continue-on-error:`, so its \
             proof may never fail the job"
        ));
    }
    if with_pins(proof) != [release] {
        found.push(format!(
            "{name} job {job:?} runs a {ONE_TOOLCHAIN} step whose own `with:` does not pin \
             toolchain.release {release:?}, so it proves another toolchain"
        ));
    }
    let late = all
        .iter()
        .skip(at.saturating_add(1))
        .any(|step| own(step, "run:").is_some() || used(step) == Some(HOSTED));
    if late {
        found.push(format!(
            "{name} job {job:?} runs a command or a hosted-rust step after {ONE_TOOLCHAIN}, so \
             that step builds past the proof"
        ));
    }
    found
}

/// Each job of the workflow `name` that `release_jobs` names and that the
/// workflow lacks, that runs no hosted-rust step, whose hosted-rust step's own
/// `with:` does not pin `release` (hosted-rust resolves an empty input to the
/// nightly, so a pin anywhere else pins nothing), that `proof_problems` refuses,
/// or that names a word `unread_word` refuses. `entries` are the names at the
/// repository's root.
pub(crate) fn release_job_problems(
    manifest: &Manifest,
    name: &str,
    text: &str,
    entries: &[String],
) -> Vec<String> {
    let release = manifest.release.as_str();
    let mut found = Vec::new();
    let holds_one = manifest.release_jobs.iter().any(|entry| {
        entry
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(' '))
    });
    let top = unread_words(entries, &top_lines(text));
    if holds_one && !top.is_empty() {
        found.push(format!(
            "{name} names {top:?} in its top-level `env:` or `defaults:`, which its release jobs \
             read: a path past {READ_ROOTS:?} or a name built at run time, so a step may run a \
             file the gate never read"
        ));
    }
    for entry in &manifest.release_jobs {
        let Some(job) = entry
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(' '))
        else {
            continue;
        };
        let Some(block) = job_block(text, job) else {
            found.push(format!(
                "{name} has no single job {job:?} under one `jobs:` key, which release_jobs names"
            ));
            continue;
        };
        let all = steps(&block);
        let is_hosted = |step: &Vec<&str>| used(step) == Some(HOSTED);
        // Only a checkout may run before the pin: any other step builds on the nightly.
        let before = match all.iter().position(is_hosted) {
            Some(first) => all.get(..first),
            None => None,
        };
        let early = before
            .into_iter()
            .flatten()
            .any(|step| !used(step).is_some_and(|action| action.starts_with("actions/checkout@")));
        if early {
            found.push(format!(
                "{name} job {job:?} runs a step before its hosted-rust step pins \
                 toolchain.release {release:?}, so that step builds on the nightly"
            ));
        }
        let hosted: Vec<&Vec<&str>> = all.iter().filter(|step| is_hosted(step)).collect();
        // A step that may be skipped or may fail quietly installs nothing for the steps after it.
        if hosted
            .iter()
            .any(|step| own(step, "if:").is_some() || own(step, "continue-on-error:").is_some())
        {
            found.push(format!(
                "{name} job {job:?} runs its hosted-rust step under `if:` or \
                 `continue-on-error:`, so the release {release:?} may never be installed"
            ));
        }
        if hosted.is_empty() {
            found.push(format!(
                "{name} job {job:?} runs no hosted-rust step, so nothing pins toolchain.release {release:?}"
            ));
        }
        let unpinned = |step: &&Vec<&str>| {
            let pins = with_pins(step);
            pins.is_empty() || pins.iter().any(|pin| pin != release)
        };
        if hosted.iter().any(unpinned) {
            found.push(format!(
                "{name} job {job:?} runs a hosted-rust step whose own `with:` does not pin \
                 toolchain.release {release:?}, so it builds the release's proof on the nightly"
            ));
        }
        found.extend(proof_problems(name, job, release, &block, &all));
        let words = unread_words(entries, &read_lines(&block, &all));
        if !words.is_empty() {
            found.push(format!(
                "{name} job {job:?} names {words:?}: a path past {READ_ROOTS:?} (`.github` only \
                 as `.github/actions`) or a name built at run time, so a step may run a file the \
                 gate never read"
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests;
