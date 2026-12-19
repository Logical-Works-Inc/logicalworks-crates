//! A repository, a runner and the Dependabot warm workflow's two scripts, for the simulations.
//!
//! The repository is described by a [`World`] and kept in files that the fake `gh` of
//! `dependabot_fake_gh.rs` reads and writes; [`Rig::step`] runs one script the way a runner runs
//! it (`bash --noprofile --norc -eo pipefail`, a cleared environment, tripwires for every program
//! that could carry a secret out) and returns what any observer could see. The oracles in the
//! simulations are written from the world, never from the scripts' text.

use std::cell::Cell;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::dependabot_fake_gh::FAKE_GH;
use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};
use crate::workflow_text;

/// The workflow under test.
pub(crate) const FILE: &str = ".github/workflows/dependabot-warm.yml";

/// The nightly a bump asks for.
pub(crate) const NIGHTLY: &str = "nightly-2026-12-19";

/// The nightlies a drawn world's bumps and runs name.
pub(crate) const NIGHTLIES: [&str; 3] = [
    "nightly-2026-12-19",
    "nightly-2026-12-20",
    "nightly-2026-11-30",
];

/// The programs neither script may reach for.
const TRIPWIRES: [&str; 8] = [
    "curl", "wget", "nc", "ssh", "git", "python3", "node", "base64",
];

/// A run's status and conclusion.
pub(crate) type State = (&'static str, &'static str);

/// A finished, failed run.
pub(crate) const FAILED: State = ("completed", "failure");
/// A finished, cancelled run.
pub(crate) const CANCELLED: State = ("completed", "cancelled");
/// A finished run that ran out of time.
pub(crate) const TIMED_OUT: State = ("completed", "timed_out");
/// A finished, green run.
pub(crate) const SUCCESS: State = ("completed", "success");
/// A finished run with nothing to do.
pub(crate) const SKIPPED: State = ("completed", "skipped");
/// A run on a runner.
pub(crate) const RUNNING: State = ("in_progress", "");
/// A run waiting for a runner.
pub(crate) const QUEUED: State = ("queued", "");

/// Every state a run can be listed in, for worlds drawn from a seed.
pub(crate) const STATES: [State; 7] = [
    FAILED, CANCELLED, TIMED_OUT, SUCCESS, SKIPPED, RUNNING, QUEUED,
];

/// The verbs `warm` may use.
pub(crate) const WARM_VERBS: [&str; 3] = ["api", "run list", "workflow run"];
/// The verbs `retest` may use.
pub(crate) const RETEST_VERBS: [&str; 4] = ["pr list", "api", "run list", "run rerun"];

/// One run the fake repository lists; the list holds them newest first.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// The run's id.
    pub(crate) id: u64,
    /// The workflow file it belongs to.
    pub(crate) workflow: &'static str,
    /// The event that started it.
    pub(crate) event: &'static str,
    /// The branch it ran on.
    pub(crate) branch: String,
    /// The commit it ran on.
    pub(crate) sha: String,
    /// The title GitHub shows for it.
    pub(crate) title: String,
    /// Its status and conclusion.
    pub(crate) state: State,
}

/// One pull request the fake repository lists, newest first.
#[derive(Clone, Debug)]
pub(crate) struct Pr {
    /// Its number.
    pub(crate) number: u64,
    /// Its head commit as GitHub reports it.
    pub(crate) head: String,
    /// Who opened it: the login without the `app/` prefix.
    pub(crate) author: &'static str,
    /// OPEN, CLOSED or MERGED.
    pub(crate) state: &'static str,
}

/// Everything the fake repository holds before a step runs.
#[derive(Clone, Debug, Default)]
pub(crate) struct World {
    /// The runs, newest first.
    pub(crate) runs: Vec<Run>,
    /// The pull requests, newest first.
    pub(crate) prs: Vec<Pr>,
    /// `rust-toolchain.toml` by commit.
    pub(crate) tomls: Vec<(String, Vec<u8>)>,
    /// Extra files in the fake's state directory: a refusal, a lag.
    pub(crate) flags: Vec<(String, String)>,
}

/// A commit name no one can mistake: `number` as forty lowercase hex digits.
pub(crate) fn sha(number: u64) -> String {
    format!("{number:040x}")
}

/// A pull request run of the CI workflow for `head`.
pub(crate) fn ci_run(id: u64, head: &str, state: State) -> Run {
    Run {
        id,
        workflow: "ci.yml",
        event: "pull_request",
        branch: "dependabot/cargo/bump".to_owned(),
        sha: head.to_owned(),
        title: "Bump the toolchain".to_owned(),
        state,
    }
}

/// A dispatch of the CI workflow on `main` that carries `title`.
pub(crate) fn dispatch_run(id: u64, title: &str, state: State) -> Run {
    Run {
        id,
        workflow: "ci.yml",
        event: "workflow_dispatch",
        branch: "main".to_owned(),
        sha: sha(1),
        title: title.to_owned(),
        state,
    }
}

/// A bot's open pull request.
pub(crate) fn bot_pr(number: u64, head: &str) -> Pr {
    Pr {
        number,
        head: head.to_owned(),
        author: "dependabot",
        state: "OPEN",
    }
}

/// `rust-toolchain.toml` naming `channel`.
pub(crate) fn toml(channel: &str) -> Vec<u8> {
    format!("[toolchain]\nchannel = \"{channel}\"\ncomponents = [\"clippy\"]\n").into_bytes()
}

/// Whether `text` is forty lowercase hex digits and nothing else.
pub(crate) fn plain_head(text: &str) -> bool {
    text.len() == 40 && text.chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f'))
}

/// Whether `text` is `nightly-YYYY-MM-DD` in ASCII digits and nothing else.
pub(crate) fn dated(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("nightly-") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    parts.len() == 3
        && parts
            .iter()
            .zip([4_usize, 2, 2])
            .all(|(part, width)| part.len() == width && part.chars().all(|ch| ch.is_ascii_digit()))
}

/// The dispatch `warm` owes for a nightly, as the fake records it.
pub(crate) fn owed_dispatch(channel: &str) -> String {
    format!("warm {channel}|main")
}

/// `text` as a JSON string.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other if u32::from(other) < 0x20 => {
                out.extend(format!("\\u{:04x}", u32::from(other)).chars());
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

impl Run {
    /// The run as the fake stores it.
    fn json(&self) -> String {
        format!(
            "{{\"databaseId\":{},\"status\":{},\"conclusion\":{},\"displayTitle\":{},\"event\":{},\"headBranch\":{},\"headSha\":{},\"workflow\":{},\"lag\":0}}",
            self.id,
            quoted(self.state.0),
            quoted(self.state.1),
            quoted(&self.title),
            quoted(self.event),
            quoted(&self.branch),
            quoted(&self.sha),
            quoted(self.workflow)
        )
    }
}

impl Pr {
    /// The pull request as the fake stores it.
    fn json(&self) -> String {
        format!(
            "{{\"number\":{},\"headRefOid\":{},\"author\":{},\"state\":{}}}",
            self.number,
            quoted(&self.head),
            quoted(self.author),
            quoted(self.state)
        )
    }
}

/// What one run of a script left for anyone to see.
#[derive(Debug)]
pub(crate) struct Seen {
    /// The step's exit code.
    pub(crate) code: Option<i32>,
    /// What it printed, both streams.
    pub(crate) said: String,
    /// The argv of each `gh` call.
    pub(crate) calls: Vec<Vec<String>>,
    /// The tripwires that fired.
    pub(crate) tripped: Vec<String>,
    /// What the step left in its working directory.
    pub(crate) left: Vec<String>,
}

impl Seen {
    /// The kinds of call made, in order: `api`, `run list`, `pr list` and so on.
    pub(crate) fn verbs(&self) -> Vec<String> {
        let word = |call: &Vec<String>, at: usize| {
            call.get(at)
                .map(String::as_str)
                .into_iter()
                .collect::<String>()
        };
        self.calls
            .iter()
            .map(|call| {
                let first = word(call, 0);
                if matches!(first.as_str(), "run" | "pr" | "workflow") {
                    format!("{first} {}", word(call, 1))
                } else {
                    first
                }
            })
            .collect()
    }

    /// The word after `flag` in every call of kind `verb` that has it.
    pub(crate) fn after(&self, verb: &str, flag: &str) -> Vec<String> {
        let mut found = Vec::new();
        for (call, kind) in self.calls.iter().zip(self.verbs()) {
            if kind != verb {
                continue;
            }
            if let Some(at) = call.iter().position(|word| word == flag)
                && let Some(value) = call.get(at.saturating_add(1))
            {
                found.push(value.clone());
            }
        }
        found
    }

    /// The commits the step read `rust-toolchain.toml` at, in order.
    pub(crate) fn read_at(&self) -> Vec<String> {
        let mut found = Vec::new();
        for (call, kind) in self.calls.iter().zip(self.verbs()) {
            if kind == "api"
                && let Some(last) = call.last()
                && let Some((_, head)) = last.rsplit_once("ref=")
            {
                found.push(head.to_owned());
            }
        }
        found
    }

    /// Whether the step fired nothing it must not: a tripwire, a write through `api`, a file.
    pub(crate) fn clean(&self) -> bool {
        self.tripped.is_empty() && self.left.is_empty()
    }
}

/// Fail with `story` and the sighting unless `ok`.
pub(crate) fn expect(ok: bool, story: &str, seen: &Seen) -> Result<(), Failure> {
    if ok {
        Ok(())
    } else {
        refuse(format!("{story}: {seen:?}"))
    }
}

/// Fail unless every call of `seen` is one of `allowed` and the step fired no tripwire.
pub(crate) fn only_verbs(seen: &Seen, allowed: &[&str], story: &str) -> Result<(), Failure> {
    let strangers: Vec<String> = seen
        .verbs()
        .into_iter()
        .filter(|verb| !allowed.contains(&verb.as_str()))
        .collect();
    if strangers.is_empty() && seen.clean() {
        Ok(())
    } else {
        refuse(format!("{story}: strangers {strangers:?}: {seen:?}"))
    }
}

/// Leading spaces of `row`.
pub(crate) fn indent(row: &str) -> usize {
    row.len().saturating_sub(row.trim_start_matches(' ').len())
}

/// The committed text of workflow file `file`.
///
/// For mutation testing the warm workflow's text may be broken in memory, once: when
/// `WARM_MUTANT_OLD` and `WARM_MUTANT_NEW` are set, the first `OLD` becomes `NEW` (and an `OLD`
/// that is not in the file is a refusal, so a mistyped mutant cannot pass for a survivor).
pub(crate) fn committed(file: &str) -> Result<String, Failure> {
    let Some(text) = workflow_text::committed()?.remove(file) else {
        return refuse(format!("{file} is not in the committed tree"));
    };
    if file != FILE {
        return Ok(text);
    }
    match (env::var("WARM_MUTANT_OLD"), env::var("WARM_MUTANT_NEW")) {
        (Ok(old), Ok(new)) if text.contains(&old) => Ok(text.replacen(&old, &new, 1)),
        (Ok(old), Ok(_)) => refuse(format!("the mutant's text {old:?} is not in {file}")),
        _ => Ok(text),
    }
}

/// Every `run: |` block of the committed workflow, in file order, dedented: warm, then retest.
pub(crate) fn scripts() -> Result<Vec<String>, Failure> {
    let text = committed(FILE)?;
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
        let mut lines = Vec::new();
        for line in &body {
            lines.push(if line.trim().is_empty() {
                ""
            } else {
                line.get(cut..).ok_or("a short line")?
            });
        }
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

/// Where the system's `jq` is.
fn jq_path() -> Result<PathBuf, Failure> {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        let path = Path::new(dir).join("jq");
        if path.is_file() {
            return Ok(path);
        }
    }
    refuse("no jq on the system paths")
}

/// Write `body` as an executable.
pub(crate) fn executable(path: &Path, body: &str) -> Result<(), Failure> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The arguments one call recorded.
pub(crate) fn words(record: &str) -> Vec<String> {
    match record.strip_suffix('\0') {
        Some(inner) => inner.split('\0').map(str::to_owned).collect(),
        None => Vec::new(),
    }
}

/// A repository and the programs around it, kept across the steps run against it.
pub(crate) struct Rig {
    /// The directory everything lives in.
    scratch: Scratch,
    /// The real `jq`.
    jq: PathBuf,
    /// Steps run so far, for naming each one's log.
    count: Cell<u32>,
}

impl Rig {
    /// The repository `world` describes.
    pub(crate) fn new(label: &str, world: &World) -> Result<Self, Failure> {
        let scratch = Scratch::new(label)?;
        let root = scratch.path();
        for dir in ["bin", "state/tomls"] {
            fs::create_dir_all(root.join(dir))?;
        }
        executable(&root.join("bin/gh"), FAKE_GH)?;
        for name in TRIPWIRES {
            let body = format!("#!/bin/sh\n: > \"$FAKE_LOG/tripwire.{name}\"\nexit 99\n");
            executable(&root.join("bin").join(name), &body)?;
        }
        let list = |items: Vec<String>| format!("[{}]", items.join(","));
        let state = root.join("state");
        fs::write(
            state.join("runs.json"),
            list(world.runs.iter().map(Run::json).collect()),
        )?;
        fs::write(
            state.join("prs.json"),
            list(world.prs.iter().map(Pr::json).collect()),
        )?;
        fs::write(state.join("nextid"), "9000\n")?;
        for entry in &world.tomls {
            fs::write(state.join("tomls").join(&entry.0), &entry.1)?;
        }
        for entry in &world.flags {
            fs::write(state.join(&entry.0), &entry.1)?;
        }
        Ok(Self {
            scratch,
            jq: jq_path()?,
            count: Cell::new(0),
        })
    }

    /// The state directory.
    fn state(&self) -> PathBuf {
        self.scratch.path().join("state")
    }

    /// Run script `which` (0 warm, 1 retest) as a runner does, with `env` set.
    pub(crate) fn step(&self, which: usize, env: &[(&str, &str)]) -> Result<Seen, Failure> {
        let number = self.count.get();
        self.count.set(number.saturating_add(1));
        let root = self.scratch.path();
        let log = root.join(format!("log{number}"));
        let work = root.join(format!("work{number}"));
        fs::create_dir_all(&log)?;
        fs::create_dir_all(&work)?;
        let body = scripts()?
            .into_iter()
            .nth(which)
            .ok_or("the workflow has no such run block")?;
        let file = root.join(format!("step{number}.sh"));
        fs::write(&file, body)?;
        let mut command = Command::new("/bin/bash");
        command
            .args(["--noprofile", "--norc", "-eo", "pipefail"])
            .arg(&file)
            .current_dir(&work)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("bin").display()),
            )
            .env("HOME", root)
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GH_TOKEN", "token-for-the-test")
            .env("FAKE_LOG", &log)
            .env("FAKE_DIR", self.state())
            .env("FAKE_REPO", "o/r")
            .env("JQ", &self.jq);
        for pair in env {
            command.env(pair.0, pair.1);
        }
        let output = command.output()?;
        let mut calls = Vec::new();
        for index in 1_u32.. {
            let argv = log.join(format!("gh.{index}.argv"));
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
        let mut left = Vec::new();
        for entry in fs::read_dir(&work)? {
            left.push(entry?.file_name().to_string_lossy().into_owned());
        }
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(Seen {
            code: output.status.code(),
            said,
            calls,
            tripped,
            left,
        })
    }

    /// Run `warm` for a bump at `head`.
    pub(crate) fn warm(&self, head: &str, env: &[(&str, &str)]) -> Result<Seen, Failure> {
        let mut all = vec![("HEAD", head)];
        all.extend_from_slice(env);
        self.step(0, &all)
    }

    /// Run `retest` after a warm run titled `title`.
    pub(crate) fn retest(&self, title: &str, env: &[(&str, &str)]) -> Result<Seen, Failure> {
        let mut all = vec![("TITLE", title)];
        all.extend_from_slice(env);
        self.step(1, &all)
    }

    /// The lines of a state file, or none when it was never written.
    pub(crate) fn lines(&self, name: &str) -> Result<Vec<String>, Failure> {
        let path = self.state().join(name);
        if !path.exists() {
            return Ok(Vec::new());
        }
        Ok(fs::read_to_string(path)?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// The reruns asked for, as `id failed`.
    pub(crate) fn reruns(&self) -> Result<Vec<String>, Failure> {
        self.lines("reruns")
    }

    /// The dispatches made, as `title|branch`.
    pub(crate) fn dispatched(&self) -> Result<Vec<String>, Failure> {
        self.lines("dispatched")
    }

    /// Run the real `jq` over the runs file, rewriting it when `write`.
    fn jq_runs(&self, filter: &str, write: bool) -> Result<String, Failure> {
        let path = self.state().join("runs.json");
        let flag = if write { "-c" } else { "-r" };
        let output = Command::new(&self.jq)
            .args([flag, filter])
            .arg(&path)
            .output()?;
        if !output.status.success() {
            return refuse(format!("jq refused {filter}"));
        }
        if write {
            fs::write(&path, &output.stdout)?;
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Every run as `id status conclusion`, newest first.
    pub(crate) fn listing(&self) -> Result<Vec<String>, Failure> {
        let text = self.jq_runs(
            ".[] | \"\\(.databaseId) \\(.status) \\(.conclusion)\"",
            false,
        )?;
        Ok(text.lines().map(str::to_owned).collect())
    }

    /// Finish every queued dispatch as green, the way the warm run ends.
    pub(crate) fn finish_dispatches(&self) -> Result<(), Failure> {
        let filter = "map(if .event == \"workflow_dispatch\" and .status == \"queued\" then .status = \"completed\" | .conclusion = \"success\" else . end)";
        self.jq_runs(filter, true)?;
        Ok(())
    }

    /// Finish run `id` as `state`, the way a rerun ends.
    pub(crate) fn settle(&self, id: u64, state: State) -> Result<(), Failure> {
        let filter = format!(
            "map(if .databaseId == {id} then .status = {} | .conclusion = {} else . end)",
            quoted(state.0),
            quoted(state.1)
        );
        self.jq_runs(&filter, true)?;
        Ok(())
    }
}
