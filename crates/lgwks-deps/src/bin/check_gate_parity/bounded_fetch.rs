//! Rule 12: every `curl` a workflow or an action runs has a deadline.
//!
//! `curl` waits as long as a server holds the connection open. On run
//! 45910843702 one job's fetch of the kache release hung 120 s before GitHub
//! answered 504, and the run walled at 323 s against its 300 s limit with every
//! test green. A fetch with `--max-time` fails inside its bound, so its retry
//! starts at once. Every file under `.github/workflows` and every composite
//! action `action_files` finds is read, so a new workflow is held the day it
//! lands. Lines are read with their numbers, so `logical_lines` (which drops
//! them) is not this reader. The cases are in `bounded_fetch/sim_bounded_fetch.rs`.

#[cfg(test)]
mod sim_bounded_fetch;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::{ParityError, fail, read};

/// The short options that take a value (`curl --help all`): a word after one is
/// that value, never a flag. `m` is the deadline.
const SHORT_VALUED: &str = "AbcCdeEFHKmoPQrtTuwxXyYz";

/// The long options that take a value; one spelled `--name=value` carries it.
const LONG_VALUED: &[&str] = &[
    "cacert",
    "cert",
    "config",
    "connect-timeout",
    "continue-at",
    "cookie",
    "cookie-jar",
    "data",
    "data-ascii",
    "data-binary",
    "data-raw",
    "data-urlencode",
    "dump-header",
    "form",
    "form-string",
    "header",
    "json",
    "key",
    "limit-rate",
    "max-filesize",
    "max-redirs",
    "output",
    "proxy",
    "range",
    "referer",
    "request",
    "resolve",
    "retry",
    "retry-delay",
    "retry-max-time",
    "time-cond",
    "upload-file",
    "url",
    "user",
    "user-agent",
    "write-out",
    "speed-time",
];

/// `line` without a YAML or shell comment: a whole-line `#`, or a ` #` that
/// opens a word.
fn code(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    match line.split_once(" #") {
        Some((before, _)) => before,
        None => line,
    }
}

/// The commands of `text` as a shell reads them: split at `| ; & ( ) \``,
/// words split at blanks, with quotes and backslashes resolved so a quoted
/// argument is one word whatever it holds.
fn commands(text: &str) -> Vec<Vec<String>> {
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut open = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if let Some(mark) = quote {
            if ch == mark {
                quote = None;
            } else if ch == '\\' && mark == '"' {
                match chars.next() {
                    Some(next) if matches!(next, '"' | '\\' | '$' | '`') => word.push(next),
                    Some(next) => {
                        word.push('\\');
                        word.push(next);
                    }
                    None => word.push('\\'),
                }
            } else {
                word.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                open = true;
            }
            '\\' => {
                open = true;
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            _ if ch.is_whitespace() || matches!(ch, '|' | ';' | '&' | '(' | ')' | '`') => {
                if open {
                    words.push(std::mem::take(&mut word));
                    open = false;
                }
                if !ch.is_whitespace() && !words.is_empty() {
                    found.push(std::mem::take(&mut words));
                }
            }
            _ => {
                word.push(ch);
                open = true;
            }
        }
    }
    if open {
        words.push(word);
    }
    if !words.is_empty() {
        found.push(words);
    }
    found
}

/// Whether `word` names `curl`: the last path component is `curl`.
fn is_curl(word: &str) -> bool {
    word.rsplit('/').next() == Some("curl")
}

/// Whether `value` is a deadline curl accepts: decimal digits with at most one
/// point and a digit that is not zero. A value this reads wrong (an exponent, a
/// `$VAR`) is refused, never taken as a bound.
fn positive(value: &str) -> bool {
    value.matches('.').count() <= 1
        && value.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        && value.chars().any(|ch| matches!(ch, '1'..='9'))
}

/// Whether the arguments of one `curl` hold a real deadline: `--max-time N`,
/// `--max-time=N`, `-m N`, `-mN` or `m` closing a short cluster (`-fsSm 20`).
/// The value of any other option is skipped, so `-H "X: --max-time"` is a header.
fn bounds(args: &[String]) -> bool {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if let Some(long) = arg.strip_prefix("--") {
            match long.split_once('=') {
                Some(("max-time", value)) if positive(value) => return true,
                Some(_) => {}
                None if long == "max-time" => {
                    if args.next().is_some_and(|value| positive(value)) {
                        return true;
                    }
                }
                None if LONG_VALUED.contains(&long) => {
                    args.next();
                }
                None => {}
            }
        } else if let Some(cluster) = arg.strip_prefix('-') {
            let mut flags = cluster.chars();
            while let Some(flag) = flags.next() {
                if !SHORT_VALUED.contains(flag) {
                    continue;
                }
                let attached: String = flags.by_ref().collect();
                let value = if attached.is_empty() {
                    args.next().map(String::as_str)
                } else {
                    Some(attached.as_str())
                };
                if flag == 'm' && value.is_some_and(positive) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether one command of a list or pipeline runs a `curl` with no deadline.
/// Each `curl` word opens its own command, so one bound never covers the next.
/// A word that holds blanks before the first `curl` is a script handed to
/// another program (`bash -c "curl ..."`), and is read the same way.
fn unbounded(words: &[String]) -> bool {
    let mut args: Vec<String> = Vec::new();
    let mut open = false;
    for word in words {
        if is_curl(word) {
            if open && !bounds(&args) {
                return true;
            }
            open = true;
            args.clear();
        } else if open {
            args.push(word.clone());
        } else if word.contains(char::is_whitespace)
            && commands(word).iter().any(|inner| unbounded(inner))
        {
            return true;
        }
    }
    open && !bounds(&args)
}

/// The rule-12 violations of `text`, the file at `rel`: one per logical line
/// (backslash continuations joined) that holds a `curl` with no deadline,
/// named by the line it starts on.
pub(crate) fn problems(rel: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let mut command = code(line).to_owned();
        while command.trim_end().ends_with('\\') {
            let Some((_, next)) = lines.next() else {
                break;
            };
            command = format!(
                "{} {}",
                command.trim_end().trim_end_matches('\\'),
                code(next)
            );
        }
        if commands(&command).iter().any(|words| unbounded(words)) {
            found.push(format!(
                "{rel}:{} has a `curl` with no `--max-time`, so a stalled server holds the job \
                 past its wall (run 45910843702); bound every fetch",
                index.saturating_add(1)
            ));
        }
    }
    found
}

/// The names in `root`/`rel`, sorted so the verdict is the same on every host.
fn names(root: &Path, rel: &str) -> Result<Vec<String>, ParityError> {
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

/// The directory, from the repo root, of each local action `text` calls by
/// `uses: ./<dir>`; `""` is the root. A path that climbs out with `..` is skipped.
fn local_uses(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let line = match line.strip_prefix('-') {
                Some(item) => item.trim_start(),
                None => line,
            };
            let value = line.strip_prefix("uses:")?.trim_start();
            let value = value.split([' ', '\t']).next()?.trim_matches(['"', '\'']);
            let dir = value.strip_prefix("./")?.trim_end_matches('/');
            (!dir.split('/').any(|part| part == "..")).then(|| dir.to_owned())
        })
        .collect()
}

/// Every composite action file under `root`, by path from it: each one under
/// `.github/actions` at any depth, and each one a workflow or action calls by
/// `uses: ./<dir>` wherever it sits. The runner runs its steps for each workflow
/// that calls it, so a rule over workflow text reads these too (rules 4 and 12).
/// A symlinked directory is not walked, so a link loop cannot hold the walk.
pub(crate) fn action_files(root: &Path) -> Result<Vec<String>, ParityError> {
    let mut found = BTreeSet::new();
    let mut dirs = vec![".github/actions".to_owned()];
    while let Some(dir) = dirs.pop() {
        for name in names(root, &dir)? {
            let rel = format!("{dir}/{name}");
            let path = root.join(&rel);
            if ACTION_NAMES.contains(&name.as_str()) && path.is_file() {
                found.insert(rel);
            } else if path.is_dir() && !path.is_symlink() {
                dirs.push(rel);
            }
        }
    }
    let mut callers = workflow_files(root)?;
    callers.extend(found.iter().cloned());
    let mut read_already = BTreeSet::new();
    while let Some(caller) = callers.pop() {
        if !read_already.insert(caller.clone()) {
            continue;
        }
        for dir in local_uses(&read(&root.join(&caller))?) {
            for name in ACTION_NAMES {
                let rel = match dir.as_str() {
                    "" => name.to_owned(),
                    dir => format!("{dir}/{name}"),
                };
                if root.join(&rel).is_file() && found.insert(rel.clone()) {
                    callers.push(rel);
                }
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// The rule-12 violations of every workflow and action committed under `root`.
pub(crate) fn committed_problems(root: &Path) -> Result<Vec<String>, ParityError> {
    let mut files = workflow_files(root)?;
    files.extend(action_files(root)?);
    let mut found = Vec::new();
    for rel in files {
        found.extend(problems(&rel, &read(&root.join(&rel))?));
    }
    Ok(found)
}
