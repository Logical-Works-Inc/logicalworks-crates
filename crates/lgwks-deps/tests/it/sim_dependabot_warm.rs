//! The Dependabot warm workflow's two scripts, run under bash the way a runner runs them, with a
//! `gh` that answers from files and records what it was asked.
//!
//! Source: `.github/workflows/dependabot-warm.yml` (#1382). `warm` reads the bump's nightly and
//! asks ci.yml for its warm run on main once; `retest` runs the failed jobs of each bump to the
//! warmed nightly again. The only text that crosses from a pull request is a dated nightly,
//! checked by pattern, so every hostile input below must end with no dispatch and no rerun.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};
use crate::workflow_text;

/// The workflow under test.
const FILE: &str = ".github/workflows/dependabot-warm.yml";

/// The nightly a bump asks for.
const NIGHTLY: &str = "nightly-2026-12-19";

/// Heads of the pull requests the fake repository holds.
const HEAD_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HEAD_C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const HEAD_D: &str = "dddddddddddddddddddddddddddddddddddddddd";
const HEAD_E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

/// The programs neither script may reach for.
const TRIPWIRES: [&str; 8] = [
    "curl", "wget", "nc", "ssh", "git", "python3", "node", "base64",
];

/// The `gh` stub: records its argv (NUL-ended) per call, then answers by subcommand from
/// `$FAKE_DIR`. A file `exit.<kind>` makes that kind of call fail with its code.
const FAKE_GH: &str = r#"#!/bin/sh
n=1
while [ -e "$FAKE_LOG/gh.$n.argv" ]; do n=$((n + 1)); done
: > "$FAKE_LOG/gh.$n.argv"
for word in "$@"; do printf '%s\0' "$word" >> "$FAKE_LOG/gh.$n.argv"; done
cat > /dev/null
answer() {
  if [ -e "$FAKE_DIR/exit.$1" ]; then exit "$(cat "$FAKE_DIR/exit.$1")"; fi
  if [ -n "$2" ] && [ -e "$FAKE_DIR/$2" ]; then cat "$FAKE_DIR/$2"; fi
  exit 0
}
case "$1 $2" in
  "api -H")
    ref="${4##*ref=}"
    [ -e "$FAKE_DIR/toml.$ref" ] || exit 1
    answer api "toml.$ref" ;;
  "run list")
    commit=""
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "--commit" ]; then commit="$2"; fi
      shift
    done
    if [ -n "$commit" ]; then answer list "run.$commit"; else answer held held; fi ;;
  "pr list") answer prs prs ;;
  "workflow run") answer dispatch "" ;;
  "run rerun") answer rerun "" ;;
  *) exit 97 ;;
esac
"#;

/// What one run of a script left for anyone to see.
#[derive(Debug)]
struct Seen {
    /// The step's exit code.
    code: Option<i32>,
    /// What it printed, both streams.
    said: String,
    /// The argv of each `gh` call.
    calls: Vec<Vec<String>>,
    /// The tripwires that fired.
    tripped: Vec<String>,
}

impl Seen {
    /// The calls whose first two words are `verb`.
    fn of(&self, verb: [&str; 2]) -> Vec<&Vec<String>> {
        self.calls
            .iter()
            .filter(|call| call.iter().take(2).map(String::as_str).eq(verb))
            .collect()
    }
}

/// Leading spaces of `row`.
fn indent(row: &str) -> usize {
    row.len().saturating_sub(row.trim_start_matches(' ').len())
}

/// `line` without its first `cut` bytes; a blank line is empty.
fn dedent(line: &str, cut: usize) -> Result<&str, Failure> {
    if line.trim().is_empty() {
        return Ok("");
    }
    match line.get(cut..) {
        Some(rest) => Ok(rest),
        None => refuse(format!(
            "{FILE}: {line:?} is shorter than its block's indent"
        )),
    }
}

/// Every `run: |` block of the committed workflow, in file order, dedented.
fn scripts() -> Result<Vec<String>, Failure> {
    let Some(text) = workflow_text::committed()?.remove(FILE) else {
        return refuse(format!("{FILE} is not in the committed tree"));
    };
    let rows: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        if row.trim() != "run: |" {
            continue;
        }
        let body: Vec<&str> = rows
            .iter()
            .skip(at.saturating_add(1))
            .take_while(|line| line.trim().is_empty() || indent(line) > indent(row))
            .copied()
            .collect();
        let Some(cut) = body
            .iter()
            .filter(|line| !line.trim().is_empty())
            .map(|line| indent(line))
            .min()
        else {
            return refuse(format!("{FILE}: an empty run block"));
        };
        let lines = body
            .iter()
            .map(|line| dedent(line, cut))
            .collect::<Result<Vec<&str>, Failure>>()?;
        found.push(format!("{}\n", lines.join("\n")));
    }
    if found.len() != 2 {
        return refuse(format!(
            "{FILE}: {} run blocks, want warm and retest",
            found.len()
        ));
    }
    Ok(found)
}

/// The script of job `index` (0 `warm`, 1 `retest`).
fn script(index: usize) -> Result<String, Failure> {
    match scripts()?.into_iter().nth(index) {
        Some(body) => Ok(body),
        None => refuse(format!("{FILE}: no run block {index}")),
    }
}

/// Write `body` as an executable.
fn executable(path: &Path, body: &str) -> Result<(), Failure> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The arguments one call recorded.
fn words(record: &str) -> Vec<String> {
    match record.strip_suffix('\0') {
        Some(inner) => inner.split('\0').map(str::to_owned).collect(),
        None => Vec::new(),
    }
}

/// Run `body` as the runner does (`bash --noprofile --norc -eo pipefail`) with `env` set and
/// the fake repository holding `files`.
fn go(body: &str, env: &[(&str, &str)], files: &[(&str, &str)]) -> Result<Seen, Failure> {
    let scratch = Scratch::new("dependabot-warm")?;
    let root = scratch.path();
    let (bin, log, fake, work) = (
        root.join("bin"),
        root.join("log"),
        root.join("fake"),
        root.join("work"),
    );
    for dir in [&bin, &log, &fake, &work] {
        fs::create_dir_all(dir)?;
    }
    executable(&bin.join("gh"), FAKE_GH)?;
    for name in TRIPWIRES {
        executable(
            &bin.join(name),
            &format!("#!/bin/sh\n: > \"$FAKE_LOG/tripwire.{name}\"\nexit 99\n"),
        )?;
    }
    for (name, text) in files {
        fs::write(fake.join(name), text)?;
    }
    let step = root.join("step.sh");
    fs::write(&step, body)?;
    let mut command = Command::new("/bin/bash");
    command
        .args(["--noprofile", "--norc", "-eo", "pipefail"])
        .arg(&step)
        .current_dir(&work)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", root)
        .env("GITHUB_REPOSITORY", "o/r")
        .env("GH_TOKEN", "token-for-the-test")
        .env("FAKE_LOG", &log)
        .env("FAKE_DIR", &fake);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output()?;
    let mut calls = Vec::new();
    for number in 1_u32.. {
        let argv = log.join(format!("gh.{number}.argv"));
        if !argv.exists() {
            break;
        }
        calls.push(words(&fs::read_to_string(&argv)?));
    }
    let mut tripped = Vec::new();
    for entry in fs::read_dir(&log)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("tripwire.") {
            tripped.push(name);
        }
    }
    if work.join("PWNED").exists() {
        tripped.push("PWNED".to_owned());
    }
    Ok(Seen {
        code: output.status.code(),
        said: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        calls,
        tripped,
    })
}

/// `rust-toolchain.toml` naming `channel`.
fn toml(channel: &str) -> String {
    format!("[toolchain]\nchannel = \"{channel}\"\ncomponents = [\"clippy\"]\n")
}

/// Run `warm` for a bump whose head holds `text`, with `held` warm runs already on main.
fn warm(head: &str, text: &str, held: &str) -> Result<Seen, Failure> {
    let name = format!("toml.{head}");
    go(
        &script(0)?,
        &[("HEAD", head)],
        &[(name.as_str(), text), ("held", held)],
    )
}

/// The exact dispatch `warm` owes for `NIGHTLY`.
fn dispatch() -> Vec<String> {
    let toolchain = format!("toolchain={NIGHTLY}");
    [
        "workflow", "run", "ci.yml", "--repo", "o/r", "--ref", "main", "-f", &toolchain,
    ]
    .map(str::to_owned)
    .to_vec()
}

#[test]
fn sim_a_bump_asks_once_for_the_warm_run_of_its_nightly() -> Result<(), Failure> {
    let seen = warm(HEAD_A, &toml(NIGHTLY), "0\n")?;
    let asked = seen.of(["workflow", "run"]);
    if seen.code != Some(0) || asked != [&dispatch()] || !seen.tripped.is_empty() {
        return refuse(format!(
            "a fresh bump must ask once for {NIGHTLY}: {seen:?}"
        ));
    }
    let read = seen.of(["api", "-H"]);
    let url = format!("repos/o/r/contents/rust-toolchain.toml?ref={HEAD_A}");
    if read.len() != 1 || read.iter().any(|call| call.last() != Some(&url)) {
        return refuse(format!("warm must read the bump's own head once: {seen:?}"));
    }
    let held = warm(HEAD_A, &toml(NIGHTLY), "1\n")?;
    if held.code != Some(0) || !held.of(["workflow", "run"]).is_empty() {
        return refuse(format!(
            "a warm run already held must not be asked again: {held:?}"
        ));
    }
    Ok(())
}

#[test]
fn sim_a_toolchain_file_that_names_no_single_nightly_asks_for_nothing() -> Result<(), Failure> {
    let hostile = [
        toml("stable"),
        toml("nightly"),
        toml("nightly-2026-12-19\"; curl x; \""),
        toml("nightly-2026-12-19 "),
        toml("nightly-26-12-19"),
        toml("nightly-2026-12-19\n--ref=evil"),
        format!("{}{}", toml(NIGHTLY), toml("nightly-2026-12-20")),
        toml(NIGHTLY).replace('\n', "\r\n"),
        "channel = \"$(touch PWNED)\"\n".to_owned(),
        format!(" channel = \"{NIGHTLY}\"\n"),
        String::new(),
    ];
    for text in &hostile {
        let seen = warm(HEAD_A, text, "0\n")?;
        let asked = seen.of(["workflow", "run"]);
        if seen.code != Some(0) || !asked.is_empty() || !seen.tripped.is_empty() {
            return refuse(format!("{text:?} must ask for no warm run: {seen:?}"));
        }
    }
    Ok(())
}

#[test]
fn sim_a_head_that_is_not_a_plain_commit_never_reaches_gh() -> Result<(), Failure> {
    let odd = [
        "",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&ref=main",
        "$(touch PWNED)",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    ];
    for head in odd {
        let seen = go(&script(0)?, &[("HEAD", head)], &[("held", "0\n")])?;
        if seen.code != Some(1) || !seen.calls.is_empty() || !seen.tripped.is_empty() {
            return refuse(format!(
                "head {head:?} must fail before any gh call: {seen:?}"
            ));
        }
    }
    Ok(())
}

#[test]
fn sim_a_failed_read_or_list_fails_the_warm_step_without_asking() -> Result<(), Failure> {
    let unreadable = go(&script(0)?, &[("HEAD", HEAD_A)], &[("held", "0\n")])?;
    let name = format!("toml.{HEAD_A}");
    let text = toml(NIGHTLY);
    let unlisted = go(
        &script(0)?,
        &[("HEAD", HEAD_A)],
        &[(name.as_str(), text.as_str()), ("exit.held", "4")],
    )?;
    for seen in [unreadable, unlisted] {
        if seen.code == Some(0) || !seen.of(["workflow", "run"]).is_empty() {
            return refuse(format!(
                "a gh failure must fail the step and ask nothing: {seen:?}"
            ));
        }
    }
    Ok(())
}

/// The fake repository `retest` sees: five bumps and two odd rows.
fn repository() -> Vec<(String, String)> {
    let prs = format!(
        "7 {HEAD_A}\n8 {HEAD_B}\n9 {HEAD_C}\n10 not-a-head\nx {HEAD_A}\n12 {HEAD_D}\n14 {HEAD_E}\n"
    );
    vec![
        ("prs".to_owned(), prs),
        (format!("toml.{HEAD_A}"), toml(NIGHTLY)),
        (format!("toml.{HEAD_B}"), toml("nightly-2026-12-20")),
        (format!("toml.{HEAD_C}"), toml(NIGHTLY)),
        (format!("toml.{HEAD_E}"), toml(NIGHTLY)),
        (format!("run.{HEAD_A}"), "11 completed failure\n".to_owned()),
        (format!("run.{HEAD_B}"), "21 completed failure\n".to_owned()),
        (format!("run.{HEAD_C}"), "13 completed success\n".to_owned()),
    ]
}

/// Run `retest` after the warm run titled `title`, over `files`.
fn retest(title: &str, files: &[(String, String)]) -> Result<Seen, Failure> {
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    go(&script(1)?, &[("TITLE", title)], &borrowed)
}

/// The rerun `retest` owes for run `id`.
fn rerun(id: &str) -> Vec<String> {
    ["run", "rerun", id, "--failed", "--repo", "o/r"]
        .map(str::to_owned)
        .to_vec()
}

#[test]
fn sim_a_warm_run_retests_only_the_failed_bumps_to_its_nightly() -> Result<(), Failure> {
    let title = format!("warm {NIGHTLY}");
    let seen = retest(&title, &repository())?;
    if seen.of(["run", "rerun"]) != [&rerun("11")] || !seen.tripped.is_empty() {
        return refuse(format!("only #7's failed run 11 runs again: {seen:?}"));
    }
    if seen.code != Some(1)
        || !seen
            .said
            .contains("pull request 12: its rust-toolchain.toml")
    {
        return refuse(format!(
            "#12's unreadable file must fail the step after the rest: {seen:?}"
        ));
    }
    let mut clean = repository();
    clean.retain(|(name, _)| name != "prs");
    clean.push(("prs".to_owned(), format!("7 {HEAD_A}\n9 {HEAD_C}\n")));
    let calm = retest(&title, &clean)?;
    if calm.code != Some(0) || calm.of(["run", "rerun"]) != [&rerun("11")] {
        return refuse(format!("a clean pass must exit 0 with one rerun: {calm:?}"));
    }
    clean.push(("exit.rerun".to_owned(), "1".to_owned()));
    let refused = retest(&title, &clean)?;
    if refused.code != Some(1) || !refused.said.contains("run 11 could not run again") {
        return refuse(format!("a refused rerun must fail the step: {refused:?}"));
    }
    Ok(())
}

#[test]
fn sim_a_run_title_that_names_no_nightly_touches_nothing() -> Result<(), Failure> {
    let titles = [
        "warm stable",
        "warm nightly-2026-12-19 x",
        "warm nightly-2026-12-19; touch PWNED",
        "warm nightly-2026-12-19\nwarm nightly-2026-12-20",
        "warmnightly-2026-12-19",
        "",
    ];
    for title in titles {
        let seen = retest(title, &repository())?;
        if seen.code != Some(0) || !seen.calls.is_empty() || !seen.tripped.is_empty() {
            return refuse(format!("title {title:?} must touch nothing: {seen:?}"));
        }
    }
    Ok(())
}

#[test]
fn sim_the_workflow_runs_no_pull_request_code_and_interpolates_nothing() -> Result<(), Failure> {
    let Some(text) = workflow_text::committed()?.remove(FILE) else {
        return refuse(format!("{FILE} is not in the committed tree"));
    };
    for body in scripts()? {
        if body.contains("${{") {
            return refuse(format!("{FILE}: a run block interpolates an expression"));
        }
    }
    let owed = [
        "\npermissions: {}\n",
        "github.event.pull_request.user.login == 'dependabot[bot]' &&",
        "github.actor == 'dependabot[bot]'",
        "github.event.workflow_run.event == 'workflow_dispatch' &&",
        "github.event.workflow_run.conclusion == 'success' &&",
        "    branches: [main]\n",
    ];
    for line in owed {
        if !text.contains(line) {
            return refuse(format!("{FILE} lost {line:?}"));
        }
    }
    for banned in ["actions/checkout", "pull_request_target", "secrets."] {
        if text.contains(banned) {
            return refuse(format!("{FILE} must not hold {banned:?}"));
        }
    }
    Ok(())
}
