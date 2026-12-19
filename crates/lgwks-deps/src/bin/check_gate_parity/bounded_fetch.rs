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

use crate::pins::uncommented;
use crate::{ParityError, fail, read};

/// The short options of curl 8.7.1 that take no value (`curl --help all`). Every
/// other letter is read as taking one, so a letter this list lacks can only hide a
/// deadline from the gate and refuse a fetch, never invent a deadline.
const SHORT_BARE: &str = "012346#:aBfgGIijJkLlMnNOpqRsSvVZ";

/// The long options of curl 8.7.1 that take no value; each also has a `--no-` form.
/// Every other long option is read as taking the next word, closed the same way.
const LONG_BARE: &[&str] = &[
    "alpn",
    "anyauth",
    "append",
    "basic",
    "buffer",
    "ca-native",
    "cert-status",
    "clobber",
    "compressed",
    "compressed-ssh",
    "create-dirs",
    "crlf",
    "digest",
    "disable",
    "disable-eprt",
    "disable-epsv",
    "disallow-username-in-url",
    "doh-cert-status",
    "doh-insecure",
    "fail",
    "fail-early",
    "fail-with-body",
    "false-start",
    "form-escape",
    "ftp-create-dirs",
    "ftp-pasv",
    "ftp-pret",
    "ftp-skip-pasv-ip",
    "ftp-ssl-ccc",
    "ftp-ssl-control",
    "get",
    "globoff",
    "haproxy-protocol",
    "head",
    "http0.9",
    "http1.0",
    "http1.1",
    "http2",
    "http2-prior-knowledge",
    "http3",
    "http3-only",
    "ignore-content-length",
    "include",
    "insecure",
    "ipv4",
    "ipv6",
    "junk-session-cookies",
    "keepalive",
    "list-only",
    "location",
    "location-trusted",
    "manual",
    "metalink",
    "mptcp",
    "negotiate",
    "netrc",
    "netrc-optional",
    "next",
    "npn",
    "ntlm",
    "ntlm-wb",
    "parallel",
    "parallel-immediate",
    "path-as-is",
    "post301",
    "post302",
    "post303",
    "progress-bar",
    "progress-meter",
    "proxy-anyauth",
    "proxy-basic",
    "proxy-ca-native",
    "proxy-digest",
    "proxy-http2",
    "proxy-insecure",
    "proxy-negotiate",
    "proxy-ntlm",
    "proxy-ssl-allow-beast",
    "proxy-ssl-auto-client-cert",
    "proxy-tlsv1",
    "proxytunnel",
    "raw",
    "remote-header-name",
    "remote-name",
    "remote-name-all",
    "remote-time",
    "remove-on-error",
    "retry-all-errors",
    "retry-connrefused",
    "sasl-ir",
    "sessionid",
    "show-error",
    "silent",
    "skip-existing",
    "socks5-basic",
    "socks5-gssapi",
    "socks5-gssapi-nec",
    "ssl",
    "ssl-allow-beast",
    "ssl-auto-client-cert",
    "ssl-no-revoke",
    "ssl-reqd",
    "ssl-revoke-best-effort",
    "sslv2",
    "sslv3",
    "styled-output",
    "suppress-connect-headers",
    "tcp-fastopen",
    "tcp-nodelay",
    "tftp-no-options",
    "tlsv1",
    "tlsv1.0",
    "tlsv1.1",
    "tlsv1.2",
    "tlsv1.3",
    "tr-encoding",
    "trace-ids",
    "trace-time",
    "use-ascii",
    "verbose",
    "version",
    "xattr",
];

/// `line` without a YAML or shell comment. A `#` opens one only where a shell reads
/// it so: outside quotes, at the start of the line or after a blank, so the
/// `#` in `echo "run #1"; curl ...` hides nothing after it.
fn code(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut blank_before = true;
    for (at, ch) in line.char_indices() {
        if quote.is_none()
            && !escaped
            && ch == '#'
            && blank_before
            && let Some(before) = line.get(..at)
        {
            return before;
        }
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if ch == '\\' => escaped = true,
            Some(mark) if ch == mark => quote = None,
            Some(_) => {}
            None if escaped => escaped = false,
            None if ch == '\\' => escaped = true,
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None => {}
        }
        blank_before = ch.is_whitespace();
    }
    line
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

/// Whether `word` names `curl`: the last path component, split at either slash, is
/// `curl` or, as a Windows runner finds it, `curl.exe` in any case.
fn is_curl(word: &str) -> bool {
    let mut parts = word.rsplit(['/', '\\']);
    parts
        .next()
        .is_some_and(|name| name == "curl" || name.eq_ignore_ascii_case("curl.exe"))
}

/// Whether `value` is a deadline curl accepts: decimal digits with at most one
/// point and a digit that is not zero. A value this reads wrong (an exponent, a
/// `$VAR`) is refused, never taken as a bound.
fn positive(value: &str) -> bool {
    value.matches('.').count() <= 1
        && value.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        && value.chars().any(|ch| matches!(ch, '1'..='9'))
}

/// Whether `name` is a long option that takes no value, or the `--no-` form of one.
fn bare_long(name: &str) -> bool {
    LONG_BARE.contains(&name)
        || name
            .strip_prefix("no-")
            .is_some_and(|rest| LONG_BARE.contains(&rest))
}

/// The next word, taken as the value of the option before it. When that word would
/// set a deadline were the option bare, the deadline reads as none: an option the
/// bare lists lack can then hide a deadline and refuse a fetch, never invent one.
fn swallow<'a>(
    args: &mut impl Iterator<Item = &'a String>,
    last: &mut Option<bool>,
) -> Option<&'a str> {
    let word = args.next()?;
    let short = word.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
    if word == "--max-time"
        || word.starts_with("--max-time=")
        || short.is_some_and(|flags| flags.contains('m'))
    {
        *last = Some(false);
    }
    Some(word.as_str())
}

/// Whether the arguments of one `curl` hold a real deadline as curl reads them: the
/// last `--max-time N`, `--max-time=N`, `-m N`, `-mN` or `m` in a short cluster
/// (`-fsSm 20`) wins, and zero is no limit. Every option outside the bare lists
/// takes the next word, so `--stderr --max-time 5` names a file, not a deadline.
fn bounds(args: &[String]) -> bool {
    let mut last: Option<bool> = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            if attached.is_none() && bare_long(name) {
                continue;
            }
            let value = attached.or_else(|| swallow(&mut args, &mut last));
            if name == "max-time" {
                last = Some(value.is_some_and(positive));
            }
        } else if let Some(cluster) = arg.strip_prefix('-') {
            let mut flags = cluster.chars();
            while let Some(flag) = flags.next() {
                if SHORT_BARE.contains(flag) {
                    continue;
                }
                let attached: String = flags.by_ref().collect();
                let value = if attached.is_empty() {
                    swallow(&mut args, &mut last)
                } else {
                    Some(attached.as_str())
                };
                if flag == 'm' {
                    last = Some(value.is_some_and(positive));
                }
            }
        }
    }
    last == Some(true)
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
            if ACTION_NAMES.contains(&name.as_str()) && path.is_file() {
                found.insert(rel);
            } else if path.is_dir() && !path.is_symlink() {
                dirs.push(rel);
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

/// The rule-12 violations of every workflow and action committed under `root`.
pub(crate) fn committed_problems(root: &Path) -> Result<Vec<String>, ParityError> {
    let mut files = workflow_files(root)?;
    let actions = action_files(root)?;
    files.extend(actions.files);
    let mut found = actions.lost;
    for rel in files {
        found.extend(problems(&rel, &read(&root.join(&rel))?));
    }
    Ok(found)
}
