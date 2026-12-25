//! Rule 12: every `curl` that CI runs from this repo is bounded in time.
//!
//! `curl` waits as long as a server holds the connection open. On run 45910843702
//! one job's fetch of the kache release hung 120 s before GitHub answered 504, and
//! the run walled at 323 s against its 300 s limit with every test green. So the
//! name may appear in the read set only as one spelling (`spelling.rs`): `-q`
//! first, so no `.curlrc` adds an option; `--globoff --max-time T`, T in 1..=300;
//! a closed list of options; then `--` and one quoted URL, all on one line. Such a
//! fetch ends within T s, or with `--retry` N in 1..=5, within `--retry-max-time`
//! plus one backoff wait of at most 2^(N-1) s plus T: curl decides on a retry only
//! while `--retry-max-time` has not passed, and drops a `Retry-After` past it.
//! Every other `curl` in the read set is a problem, in code, a string or a
//! comment, so no quoting state is read and none can be misread. The read set is
//! every workflow, every composite action
//! `action_files` finds, and every file under `TREES`.
//!
//! The rule reads spelling, never run-time values. Outside it, and named here: a
//! command built at run time (a variable's value, `eval`, `$(...)` output, a
//! `${{ }}` function, file or network content, `printf`, a glob that matches at
//! least half the four-char names over the portable file name chars, or one
//! pieced across quotes or expansions that pins a single letter, as `c$()*`
//! does); the count of URLs, each with its own deadline, that a
//! loop, `xargs`, `find -exec`, a YAML fold that runs the next line on, or an
//! outer shell that splits a quoted value makes; the binary `PATH` finds for the
//! name; other fetchers; shells other than bash; a file outside the read set that
//! a step runs, such as a file beside an action that sits outside
//! `.github/actions`; programs under `crates/`; and `.github/ci-image/Dockerfile`,
//! whose build reads only that directory under the 15-minute `timeout-minutes` of
//! `ci-image.yml`.
//! The cases are in `bounded_fetch/sim_bounded_fetch.rs`.

#[cfg(test)]
mod sim_bounded_fetch;

mod glob;
mod spelling;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::pins::uncommented;
use crate::{ParityError, fail, read};

/// The trees CI runs files from beside the workflows, read whole at any depth.
const TREES: [&str; 2] = [".github/actions", "scripts"];

/// The rule-12 violations of `text`, the file at `rel`: one per line that holds a
/// `curl` outside the bounded spelling, and one per line holding a word whose
/// expansions are too large to read for one.
pub(crate) fn problems(rel: &str, text: &str) -> Vec<String> {
    let found = spelling::hits(text);
    let vast = found.vast.into_iter().map(|line| {
        format!(
            "{rel}:{line} has a word whose brace lists, sequences or extglobs expand past what \
             rule 12 reads for a `curl`; split the word, or keep the data outside .github and \
             scripts"
        )
    });
    found
        .curl
        .into_iter()
        .map(|line| {
            format!(
                "{rel}:{line} has a `curl` outside the one bounded spelling (`curl -q --globoff \
                 --max-time <1-300> --fail --silent --show-error [--retry <1-5> \
                 [--retry-all-errors] --retry-max-time <1-300>] [--location] [--header \"v\"]... \
                 [--user-agent \"v\"] [--output \"v\"] -- \"url\"`), so a stalled server can hold \
                 the job past its wall (run 45910843702); spell it that way, and reword a comment \
                 that names it"
            )
        })
        .chain(vast)
        .collect()
}

/// Every regular file under `TREES` by path from `root`, and a problem for each
/// entry the walk does not read: a link or a special file. A tree the repo lacks
/// holds nothing to run.
pub(crate) fn tree_files(root: &Path) -> Result<(BTreeSet<String>, Vec<String>), ParityError> {
    let mut files = BTreeSet::new();
    let mut unread = Vec::new();
    let mut dirs: Vec<String> = TREES.iter().map(|tree| (*tree).to_owned()).collect();
    while let Some(dir) = dirs.pop() {
        let path = root.join(&dir);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(cause)
                if cause.kind() == std::io::ErrorKind::NotFound
                    && TREES.contains(&dir.as_str()) =>
            {
                continue;
            }
            Err(cause) => {
                return fail(ParityError::Io { path, cause }, "bounded_fetch::tree_files");
            }
        };
        if meta.is_file() {
            files.insert(dir);
        } else if meta.is_dir() {
            dirs.extend(
                names(root, &dir)?
                    .into_iter()
                    .map(|name| format!("{dir}/{name}")),
            );
        } else {
            unread.push(format!(
                "{dir} is a link or a special file, which rule 12 does not follow; commit the file \
                 in place"
            ));
        }
    }
    Ok((files, unread))
}

/// The names in `root`/`rel`, sorted so the verdict is the same on every host.
pub(crate) fn names(root: &Path, rel: &str) -> Result<Vec<String>, ParityError> {
    let dir = root.join(rel);
    let listing = match fs::read_dir(&dir) {
        Ok(listing) => listing,
        Err(cause) => return fail(ParityError::Io { path: dir, cause }, "bounded_fetch::names"),
    };
    let mut names = Vec::new();
    for entry in listing {
        match entry {
            Ok(entry) => names.push(entry.file_name().to_string_lossy().into_owned()),
            Err(cause) => {
                return fail(ParityError::Io { path: dir, cause }, "bounded_fetch::names");
            }
        }
    }
    names.sort();
    Ok(names)
}

/// Every workflow file under `root`, by path from it: each name GitHub runs, so a new file is
/// read the day it lands (rules 5 and 12).
pub(crate) fn workflow_files(root: &Path) -> Result<Vec<String>, ParityError> {
    Ok(names(root, ".github/workflows")?
        .into_iter()
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".yml") || lower.ends_with(".yaml")
        })
        .map(|name| format!(".github/workflows/{name}"))
        .collect())
}

/// The names a composite action's file may take.
const ACTION_NAMES: [&str; 2] = ["action.yml", "action.yaml"];

/// A `uses` key's value as the gate reads it.
enum Uses<'a> {
    /// A path the runner joins to the workspace, as written.
    Local(&'a str),
    /// A value written in a form outside the one this reader admits: empty on the
    /// key's line, a block scalar, an anchor, an alias or a tag. Never guessed at.
    Unread(&'a str),
}

/// Whether the line after `at` carries on a block value of `at`: the next line that
/// is neither blank nor a comment sits deeper than the key, as a plain scalar's
/// next line does in YAML.
fn runs_on(lines: &[&str], at: usize, key: usize) -> bool {
    lines
        .iter()
        .skip(at.saturating_add(1))
        .map(|line| line.trim_start())
        .zip(lines.iter().skip(at.saturating_add(1)))
        .find(|&(text, _)| !text.is_empty() && !text.starts_with('#'))
        .is_some_and(|(text, line)| line.len().saturating_sub(text.len()) > key)
}

/// A quoted value read whole: the text inside the quotes it opens with, or `None`
/// when the quote does not close at the end, holds an escape (`\` in double quotes,
/// `''` in single), or holds its own quote mark.
fn quoted(value: &str) -> Option<&str> {
    let mark = value.chars().next()?;
    let inner = value.strip_prefix(mark)?.strip_suffix(mark)?;
    let escapes = inner.contains(mark) || (mark == '"' && inner.contains('\\'));
    (!escapes).then_some(inner)
}

/// Each `uses` key in `text` the reader can tell is local or cannot read, in block
/// or flow style, its key quoted or bare. The grammar is closed: a block value is
/// the whole rest of its line, as YAML reads a plain scalar there, so a blank, a
/// comma or a quote mark that does not open it stays inside the path; a flow value
/// ends at `,` or `}`. A value that runs on to the next line, or a quoted one with
/// an escape or no closing quote, is unread, never cut to the part on the line.
fn uses_values(text: &str) -> Vec<Uses<'_>> {
    let mut values = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().map(|line| uncommented(line)).enumerate() {
        for (at, _) in line.match_indices("uses") {
            let Some(head) = line.get(..at) else {
                continue;
            };
            let bare = match head.strip_suffix(['"', '\'']) {
                Some(unquoted) => unquoted,
                None => head,
            };
            let bare = bare.trim_end();
            if !(bare.is_empty() || bare.ends_with(['-', '{', ','])) {
                continue;
            }
            let Some(tail) = line.get(at..).and_then(|tail| tail.strip_prefix("uses")) else {
                continue;
            };
            let tail = match tail.strip_prefix(['"', '\'']) {
                Some(unquoted) => unquoted,
                None => tail,
            };
            let Some(value) = tail.trim_start().strip_prefix(':') else {
                continue;
            };
            let flow = head.contains('{');
            let value = if flow {
                value.split([',', '}']).next()
            } else {
                Some(value)
            };
            let Some(value) = value.map(str::trim) else {
                continue;
            };
            let key = if head.ends_with(['"', '\'']) {
                at.saturating_sub(1)
            } else {
                at
            };
            let unread = value.is_empty()
                || value.starts_with(['>', '|', '*', '&', '!'])
                || (!flow && runs_on(&lines, index, key));
            if unread {
                values.push(Uses::Unread(value));
                continue;
            }
            let value = if value.starts_with(['"', '\'']) {
                match quoted(value) {
                    Some(inner) => inner,
                    None => {
                        values.push(Uses::Unread(value));
                        continue;
                    }
                }
            } else {
                value
            };
            if value.starts_with('.') {
                values.push(Uses::Local(value));
            }
        }
    }
    values
}

/// The path from the repo root a local `uses:` value reaches, joined the way the
/// runner joins it: blank and `.` segments drop, `..` climbs, either slash
/// separates. `None` when it climbs out of the repo; `""` is the root.
fn resolve(value: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The composite actions the workflows reach, and each local call the gate cannot
/// follow to a file it reads.
pub(crate) struct Actions {
    /// Each composite action file, by path from the root.
    pub(crate) files: Vec<String>,
    /// One problem per local `uses:` that names no action file in the repo.
    pub(crate) lost: Vec<String>,
}

/// Every composite action file under `root`, by path from it: each one under
/// `.github/actions` at any depth, and each one a workflow or action calls by a
/// local `uses:` wherever it sits. The runner runs its steps for each workflow
/// that calls it, so a rule over workflow text reads these too (rules 4 and 12).
/// A local call that reaches no action file is lost, never skipped: the gate has
/// judged none of its steps. A symlinked directory is not walked, so a link loop
/// cannot hold the walk.
pub(crate) fn action_files(root: &Path) -> Result<Actions, ParityError> {
    let mut found = BTreeSet::new();
    let mut dirs = vec![".github/actions".to_owned()];
    while let Some(dir) = dirs.pop() {
        for name in names(root, &dir)? {
            let rel = format!("{dir}/{name}");
            let path = root.join(&rel);
            let own = match path.symlink_metadata() {
                Ok(meta) => meta,
                Err(cause) => {
                    return fail(
                        ParityError::Io { path, cause },
                        "bounded_fetch::action_files",
                    );
                }
            };
            if own.is_dir() {
                dirs.push(rel);
            } else if ACTION_NAMES.contains(&name.as_str()) {
                found.insert(rel);
            }
        }
    }
    let workflows = workflow_files(root)?;
    let mut callers = workflows.clone();
    callers.extend(found.iter().cloned());
    let mut lost = Vec::new();
    let mut read_already = BTreeSet::new();
    while let Some(caller) = callers.pop() {
        if !read_already.insert(caller.clone()) {
            continue;
        }
        let text = read(&root.join(&caller))?;
        for found_value in uses_values(&text) {
            let value = match found_value {
                Uses::Local(value) => value,
                Uses::Unread(raw) => {
                    lost.push(format!(
                        "{caller}: `uses: {raw}` is a form the gate does not read (a value on \
                         the next line, a block scalar, an anchor, an alias or a tag); write the \
                         value on the key's line"
                    ));
                    continue;
                }
            };
            let reached: Vec<String> = match resolve(value) {
                Some(dir) if workflows.contains(&dir) => continue,
                Some(dir) => ACTION_NAMES
                    .iter()
                    .map(|name| match dir.as_str() {
                        "" => (*name).to_owned(),
                        dir => format!("{dir}/{name}"),
                    })
                    .filter(|rel| root.join(rel).is_file())
                    .collect(),
                None => Vec::new(),
            };
            if reached.is_empty() {
                lost.push(format!(
                    "{caller}: `uses: {value}` reaches no action.yml or action.yaml inside the \
                     repo, so the gate cannot judge its steps; point it at a committed action"
                ));
            }
            for rel in reached {
                if found.insert(rel.clone()) {
                    callers.push(rel);
                }
            }
        }
    }
    lost.sort_unstable();
    lost.dedup();
    Ok(Actions {
        files: found.into_iter().collect(),
        lost,
    })
}

/// The rule-12 violations of every file in the read set under `root`, each file
/// read once.
pub(crate) fn committed_problems(root: &Path) -> Result<Vec<String>, ParityError> {
    let actions = action_files(root)?;
    let (mut files, mut found) = tree_files(root)?;
    files.extend(workflow_files(root)?);
    files.extend(actions.files);
    found.extend(actions.lost);
    for rel in files {
        found.extend(problems(&rel, &read(&root.join(&rel))?));
    }
    Ok(found)
}
