//! Rule 4, its second half: no workflow, composite action, script or cargo
//! config selects a toolchain or a compiler past rule 4's `toolchain:` pins.
//!
//! The closure is at run time. hosted-rust, the one owner of selection,
//! uninstalls every toolchain but its pin and turns rustup's auto-install off,
//! and this rule refuses hosted-rust without that line. A release job then ends
//! its build in one-toolchain (`release_jobs.rs` requires it), which fails the
//! job unless rustup holds the release alone, no compiler variable is set, and
//! the `rustc` on `PATH` is the release's. So a second toolchain a command,
//! action or script installed, or a job-wide path to another compiler, fails it.
//!
//! Text is read to refuse what one step could do and undo before that proof.
//! Every workflow, composite action but hosted-rust and one-toolchain, file
//! under `scripts/` and the root's `.cargo/config.toml` is read whole, comments
//! too, after quotes and backslashes are dropped. Refused: each rustup verb
//! outside `READ_ONLY` (the first word after `rustup` that is no flag, across
//! `\` continuations); a `rustup` whose command or line ends before its verb,
//! or whose looked-up path feeds a command (`unread`), so the verb is unread; each
//! `RUSTUP_` variable; the rustup installer; each `+` word that can name a
//! toolchain, a path included; any use but a read or an empty value of a
//! `SELECTING` name or `build.` key; any mention of `GITHUB_PATH`; and the
//! same for a `STEERING` name (cargo's wrappers, `PATH`) outside a workflow's
//! jobs `release_jobs` does not name. A name built at run time, a cargo config
//! written by a step, and a toolchain fetched past rustup are #1377.

use crate::lanes::Manifest;

/// The words a named job may pass besides `+<release>`, each as (file, job,
/// word): a `+<toolchain>` word, `rustup <verb>` or a `STEERING` name. A file
/// outside the workflows has no jobs, and its entry names the job `""`.
/// `miri_unsafe` and the `miri` lane of `scripts/gate-lanes.toml` run Miri,
/// which installs a dated nightly of its own and builds no artifact; `image`
/// proves the CI image carries the channel it read from `rust-toolchain.toml`.
/// `.cargo/config.toml` runs clippy-driver ahead of each workspace compile;
/// `scripts/ci-local.sh` sets `PATH` for a local run no release job makes. An
/// entry whose job `release_jobs` names counts for nothing.
const EXCEPTIONS: &[(&str, &str, &str)] = &[
    ("ci.yml", "miri_unsafe", "+nightly-2026-10-01"),
    ("ci.yml", "miri_unsafe", "rustup toolchain"),
    ("ci-image.yml", "image", "+${pinned}"),
    ("scripts/gate-lanes.toml", "", "+nightly-2026-10-01"),
    ("scripts/gate-lanes.toml", "", "rustup toolchain"),
    (".cargo/config.toml", "", "RUSTC_WORKSPACE_WRAPPER"),
    ("scripts/ci-local.sh", "", "PATH"),
];

/// The commands whose `+` flag is no toolchain: `chmod +x` and `set +e`.
const PLUS_FLAGS: &[&str] = &["chmod", "set"];

/// The rustup verbs that neither install, remove nor select a toolchain, nor
/// change rustup's settings. Any other verb, an expansion included, is refused:
/// `default`, `install`, `override`, `run`, `self`, `set`, `uninstall`,
/// `update` and each verb rustup adds later.
const READ_ONLY: &[&str] = &[
    "check",
    "completions",
    "component",
    "doc",
    "help",
    "man",
    "show",
    "target",
    "which",
];

/// The one `rustup toolchain` verb that changes nothing.
const TOOLCHAIN_READ: &str = "list";

/// Where the reading of a rustup command's verb stands within one line.
#[derive(Clone, Copy)]
enum Verb {
    /// No rustup command is open.
    Closed,
    /// A `rustup` word was read; its verb is the next word that is no flag.
    Due,
    /// `rustup toolchain` was read; its verb is the next word that is no flag.
    Toolchain,
    /// `rustup` was read as what `command -v`, `which`, `type` or `hash` looks
    /// up: a read, unless its path feeds the next command (`$(..)`, a pipe).
    Probed,
}

/// The words after `rustup` that end it with a read: it prints and exits.
const PRINTS: &[&str] = &["--version", "-V", "--help", "-h"];

/// The commands whose operand `rustup` is looked up, never run.
const PROBES: &[&str] = &["which", "type", "hash", "whence"];

/// The rustup command still open when its line or command ends, with its verb
/// unread: on another line (a YAML fold), past a pipe (`xargs rustup`) or in
/// a variable. A probed `rustup` is open only where its path feeds a command.
fn unread(verb: Verb, feeds: bool) -> Option<&'static str> {
    match verb {
        Verb::Due => Some("rustup"),
        Verb::Toolchain => Some("rustup toolchain"),
        Verb::Probed if feeds => Some("rustup"),
        Verb::Probed | Verb::Closed => None,
    }
}

/// The problem a rustup command still open where its command ends owes, on
/// line `number` of `name` in `job`, unless a named exception allows it.
fn hidden_verb(
    manifest: &Manifest,
    name: &str,
    job: Option<&str>,
    number: usize,
    (verb, feeds): (Verb, bool),
) -> Option<String> {
    let open = unread(verb, feeds)?;
    (!allowed(manifest, name, job, open)).then(|| {
        format!(
            "{name}:{number} runs `{open}` with its verb past where this rule reads \
             (another line, a pipe, `$(..)` or a variable), so the verb may install or \
             select a toolchain; write a read-only verb right after it"
        )
    })
}

/// The action a release job ends in. It reads the names this rule refuses
/// others to set, and builds nothing, so it is read by nothing here.
const PROOF_REL: &str = ".github/actions/one-toolchain/action.yml";

/// The line hosted-rust runs after it uninstalls every toolchain but its pin.
const NO_AUTO_INSTALL: &str = "rustup set auto-install disable";

/// The job each line of `text` sits in: from a `  <job>:` key under the
/// top-level `jobs:` to the next such key or top-level key.
fn jobs_by_line(text: &str) -> Vec<Option<&str>> {
    let mut in_jobs = false;
    let mut job = None;
    let mut found = Vec::new();
    for line in text.lines() {
        let body = line.trim_start();
        let depth = line.len().saturating_sub(body.len());
        let structural = !body.is_empty() && !body.starts_with('#');
        if structural && depth == 0 {
            in_jobs = line.trim_end() == "jobs:";
            job = None;
        } else if in_jobs && structural && depth == 2 {
            job = body.trim_end().strip_suffix(':');
        }
        found.push(job);
    }
    found
}

/// The word `words` puts where `;`, `&`, `||` or a redirect ended a command.
const BREAK: &str = ";";

/// The word `words` puts where a backtick, a pipe or a parenthesis ended a
/// command: what the command printed may become the next one's name or input.
const FEED: &str = "|";

/// The words of `line` as a shell reads them once quoting is gone: quotes and
/// backslashes join what they split, and an operator is a `BREAK` or a `FEED`.
fn words(line: &str) -> Vec<String> {
    let mut flat = String::with_capacity(line.len());
    let ors = line.replace("||", ";");
    for ch in ors.chars().filter(|&ch| !matches!(ch, '"' | '\'' | '\\')) {
        let mark = match ch {
            ';' | '&' | '<' | '>' => BREAK,
            '`' | '|' | '(' | ')' => FEED,
            _ => {
                flat.push(ch);
                continue;
            }
        };
        flat.push(' ');
        flat.push_str(mark);
        flat.push(' ');
    }
    flat.split_whitespace().map(str::to_owned).collect()
}

/// The command name of `word`: its value past an assignment's last `=`, and
/// then its text past the last `/`.
fn command(word: &str) -> &str {
    let value = match word.rsplit_once('=') {
        Some((_, value)) => value,
        None => word,
    };
    match value.rsplit_once('/') {
        Some((_, name)) => name,
        None => value,
    }
}

/// Whether `word` can name a toolchain to rustup: a `+` and then anything but
/// `=` (`+=`), `%` (`date +%s`), `+` or `-`, or digits alone (`tail -n +2`).
/// A name, an expansion and a path (`+/opt/x`, `+./x`, `+~/x`) all can.
fn names_toolchain(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('+') else {
        return false;
    };
    let Some(first) = rest.chars().next() else {
        return false;
    };
    !matches!(first, '=' | '%' | '+' | '-') && !rest.chars().all(|ch| ch.is_ascii_digit())
}

/// The shell lines of `text`, each a line and the lines its trailing `\`
/// continues, with the index of its first line.
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut joined = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (at, line) in text.lines().enumerate() {
        let (start, mut held) = match open.take() {
            Some(pending) => pending,
            None => (at, String::new()),
        };
        held.push(' ');
        held.push_str(line);
        if line.trim_end().ends_with('\\') {
            open = Some((start, held));
        } else {
            joined.push((start, held));
        }
    }
    joined.extend(open);
    joined
}

/// Whether `release_jobs` names `job` of the workflow `name`.
fn release_job(manifest: &Manifest, name: &str, job: &str) -> bool {
    manifest.release_jobs.iter().any(|entry| {
        entry
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(' '))
            == Some(job)
    })
}

/// Whether `word`, a `+` word of `job` in the workflow `name`, selects only the
/// release or a named exception outside every release job.
fn allowed(manifest: &Manifest, name: &str, job: Option<&str>, word: &str) -> bool {
    if word.strip_prefix('+') == Some(manifest.release.as_str()) {
        return true;
    }
    let fits = |listed: &str| match job {
        Some(job) => listed == job && !release_job(manifest, name, job),
        None => listed.is_empty(),
    };
    EXCEPTIONS
        .iter()
        .any(|&(file, listed, spelled)| file == name && spelled == word && fits(listed))
}

/// The variables and `build.` keys that name the compiler cargo runs (the
/// cargo book, "Environment variables" and "Configuration"), compared with `-`
/// as `_` and in any case.
const SELECTING: &[&str] = &[
    "RUSTC",
    "RUSTDOC",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTDOC",
];

/// The variables that put a program ahead of the compiler: cargo's wrappers,
/// in any case, and `PATH`, as Linux spells it.
const STEERING: &[&str] = &[
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "PATH",
];

/// The file of the runner's that puts a directory ahead of every later step's
/// `PATH`.
const RUNNER_PATH: &str = "GITHUB_PATH";

/// How one mention of a name is used. Anything not shown to be a read, an
/// empty value or the compiler run as a command counts as setting it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mention {
    /// `$NAME`, or `${NAME}` and its `-`, `+` and `?` forms.
    Read,
    /// `NAME=` with no value, or a YAML key whose value is `""` or `''`.
    Empty,
    /// `rustc` or `rustdoc`, lower case and no key, run as a command.
    Command,
    /// Any other use, which may set it.
    Sets,
}

/// How the name at `start..end` of `flat` is used; `raw` is the line before
/// its quotes were dropped.
fn mention(raw: &str, flat: &str, start: usize, end: usize) -> Mention {
    let (Some(before), Some(word), Some(rest)) =
        (flat.get(..start), flat.get(start..end), flat.get(end..))
    else {
        return Mention::Sets;
    };
    let assigns = ["=", ":=", "+="].iter().any(|op| rest.starts_with(op));
    if before.ends_with('$') || before.ends_with("${") {
        return if before.ends_with("${") && assigns {
            Mention::Sets
        } else {
            Mention::Read
        };
    }
    let ends = |text: &str| {
        text.chars()
            .next()
            .is_none_or(|ch| ch.is_whitespace() || matches!(ch, ';' | '&' | '|' | ')' | '`'))
    };
    if let Some(value) = rest.strip_prefix('=') {
        return if ends(value) {
            Mention::Empty
        } else {
            Mention::Sets
        };
    }
    if let Some(value) = rest.strip_prefix(':') {
        let raw = raw.trim_end();
        let quoted = raw.ends_with(": \"\"") || raw.ends_with(": ''");
        return if value.trim().is_empty() && quoted {
            Mention::Empty
        } else {
            Mention::Sets
        };
    }
    let keyed = before.ends_with(['.', ':']) || assigns || rest.trim_start().starts_with('=');
    if matches!(word, "rustc" | "rustdoc") && !keyed {
        Mention::Command
    } else {
        Mention::Sets
    }
}

/// Each line of `name` that points cargo at another compiler or program: sets
/// a `SELECTING` name anywhere, a `STEERING` name outside a workflow's other
/// jobs or a named exception, or names `RUNNER_PATH` at all.
fn compiler_problems(
    manifest: &Manifest,
    name: &str,
    job: Option<&str>,
    number: usize,
    raw: &str,
) -> Vec<String> {
    let flat: String = raw
        .chars()
        .filter(|&ch| !matches!(ch, '"' | '\'' | '\\'))
        .collect();
    let strict = match job {
        Some(job) => name.contains('/') || release_job(manifest, name, job),
        None => true,
    };
    let mut found = Vec::new();
    let mut start = None;
    for (at, ch) in flat.char_indices().chain([(flat.len(), ' ')]) {
        let inside = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
        match (start, inside) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                start = None;
                let Some(word) = flat.get(from..at) else {
                    continue;
                };
                let key = word.trim_start_matches('-').replace('-', "_");
                let upper = key.to_ascii_uppercase();
                let used = mention(raw, &flat, from, at);
                if upper == RUNNER_PATH {
                    found.push(format!(
                        "{name}:{number} names {RUNNER_PATH}, which puts a directory ahead of \
                         rustup's proxies in every later step; only hosted-rust may"
                    ));
                } else if SELECTING.contains(&upper.as_str())
                    && !matches!(used, Mention::Read | Mention::Empty | Mention::Command)
                {
                    found.push(format!(
                        "{name}:{number} sets {word}, which selects a compiler past \
                         rust-toolchain.toml; only rustup's proxies may"
                    ));
                } else if ((STEERING.contains(&upper.as_str()) && upper != "PATH") || key == "PATH")
                    && strict
                    && !matches!(used, Mention::Read | Mention::Empty)
                    && !allowed(manifest, name, job, &upper)
                {
                    found.push(format!(
                        "{name}:{number} sets {word}, which puts a program ahead of the compiler \
                         a release job builds with; only hosted-rust or a named exception may"
                    ));
                }
            }
            (Some(_), true) | (None, false) => {}
        }
    }
    found
}

/// Each line of the workflow or action `name` that selects a toolchain outside
/// hosted-rust: a `RUSTUP_` variable, a `+<toolchain>` word other than the
/// release or a named exception, or a rustup verb `SELECTING` names. hosted-rust
/// itself owes the line that turns auto-install off.
pub(crate) fn override_problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
    if name == PROOF_REL {
        return Vec::new();
    }
    if name == crate::wrapper::ACTION_REL {
        if text.lines().any(|line| line.trim() == NO_AUTO_INSTALL) {
            return Vec::new();
        }
        return vec![format!(
            "{name} never runs `{NO_AUTO_INSTALL}` on a line of its own, so a `+<toolchain>` \
             or `rustup run` in a later step installs a toolchain the gate never read"
        )];
    }
    let jobs = jobs_by_line(text);
    let mut found = Vec::new();
    for (at, line) in logical_lines(text) {
        if can_owe(&line) {
            let job = jobs.get(at).copied().flatten();
            found.extend(line_problems(
                manifest,
                name,
                job,
                at.saturating_add(1),
                &line,
            ));
        }
    }
    found
}

/// Whether `line` can owe a problem to `line_problems`. Each one it names rests
/// on a word, once quotes and backslashes are gone, that holds `rustc`,
/// `rustdoc`, `path` or `rustup` in any case (a `SELECTING` or `STEERING` name,
/// `GITHUB_PATH`, `PATH`, a `RUSTUP_` variable, the installer, a rustup verb) or
/// on a `+`; a line with none of them owes nothing, and the scan skips it
/// (`a_line_that_cannot_owe_owes_nothing`).
fn can_owe(line: &str) -> bool {
    let mut flat: String = line.split(['"', '\'', '\\']).collect();
    flat.make_ascii_lowercase();
    flat.contains('+')
        || flat.contains("path")
        || ["rustc", "rustdoc", "rustup"]
            .iter()
            .any(|name| flat.contains(name))
}

/// The problems of the shell line `line`, line `number` of `name`, in `job`.
fn line_problems(
    manifest: &Manifest,
    name: &str,
    job: Option<&str>,
    number: usize,
    line: &str,
) -> Vec<String> {
    let mut found = compiler_problems(manifest, name, job, number, line);
    let said = words(line);
    if said
        .iter()
        .any(|word| word.to_ascii_lowercase().contains("rustup_"))
    {
        found.push(format!(
            "{name}:{number} names a RUSTUP_ variable, which selects a toolchain \
             past rust-toolchain.toml; only hosted-rust selects one"
        ));
    }
    let mut previous: Option<&str> = None;
    let mut probing = false;
    let mut verb = Verb::Closed;
    for word in &said {
        if word == BREAK || word == FEED {
            found.extend(hidden_verb(
                manifest,
                name,
                job,
                number,
                (verb, word == FEED),
            ));
            verb = Verb::Closed;
            previous = None;
            probing = false;
            continue;
        }
        let flag = previous.is_some_and(|cmd| PLUS_FLAGS.contains(&cmd));
        if names_toolchain(word) && !flag && !allowed(manifest, name, job, word) {
            found.push(format!(
                "{name}:{number} passes {word:?}, which selects a toolchain past \
                 rust-toolchain.toml; only +{} or a named exception may",
                manifest.release
            ));
        }
        // A flag, a `+` word or a file descriptor (`2>/dev/null`) is no verb.
        let spoken = !word.starts_with(['-', '+']) && !word.chars().all(|ch| ch.is_ascii_digit());
        let (next, refused) = match verb {
            Verb::Due if PRINTS.contains(&word.as_str()) => (Verb::Closed, None),
            Verb::Due if spoken && word == "toolchain" => (Verb::Toolchain, None),
            Verb::Due if spoken => (
                Verb::Closed,
                (!READ_ONLY.contains(&word.as_str())).then(|| format!("rustup {word}")),
            ),
            Verb::Toolchain if spoken => (
                Verb::Closed,
                (word != TOOLCHAIN_READ).then(|| format!("rustup toolchain {word}")),
            ),
            Verb::Probed => (Verb::Closed, None),
            Verb::Due | Verb::Toolchain | Verb::Closed => (verb, None),
        };
        verb = next;
        if let Some(spelled) = refused {
            let head: Vec<&str> = spelled.split(' ').take(2).collect();
            if !allowed(manifest, name, job, &head.join(" ")) {
                found.push(format!(
                    "{name}:{number} runs `{spelled}`, which can install, remove or select a \
                     toolchain or change rustup's settings; only hosted-rust does"
                ));
            }
        }
        let lower = word.to_ascii_lowercase();
        if lower.contains("rustup-init") || lower.contains("sh.rustup.rs") {
            found.push(format!(
                "{name}:{number} runs the rustup installer, which installs a toolchain \
                 past rust-toolchain.toml; only hosted-rust selects one"
            ));
        }
        if command(word) == "rustup" {
            verb = if probing { Verb::Probed } else { Verb::Due };
        }
        probing = PROBES.contains(&command(word))
            || (matches!(word.as_str(), "-v" | "-V") && previous == Some("command"));
        previous = Some(command(word));
    }
    found.extend(hidden_verb(manifest, name, job, number, (verb, false)));
    found
}

#[cfg(test)]
mod tests;
