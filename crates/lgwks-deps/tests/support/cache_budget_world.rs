//! A runner's world for the cache pruner: a model of the repository's cache served by a `gh`
//! stub, and the committed `cache-budget.yml` step run against it under bash.
//!
//! The stub answers the calls the step makes (the cap read, the runs of each saving workflow, the
//! cache listing, a delete) from files in a scratch directory, and records every call, so a
//! journey reads what the step asked of GitHub and never what its text says.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};
use crate::sim_dependabot_merge::run_script;
use crate::workflow_text::unquote;

/// The workflow under test.
pub(crate) const BUDGET_FILE: &str = ".github/workflows/cache-budget.yml";

/// One GiB.
pub(crate) const GIB: u64 = 1_073_741_824;

/// The Director's number: one GiB under the repository's 30 GB cap.
pub(crate) const BUDGET: u64 = 29 * GIB;

/// `count` GiB in bytes.
pub(crate) fn gib(count: u64) -> u64 {
    count.saturating_mul(GIB)
}

/// The text of a file of the repository.
pub(crate) fn read(rel: &str) -> Result<String, Failure> {
    Ok(fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel),
    )?)
}

/// The value the workflow gives `name` in an `env:` block.
pub(crate) fn env_value(workflow: &str, name: &str) -> Result<String, Failure> {
    let prefix = format!("{name}: ");
    for row in workflow.lines() {
        if let Some(value) = row.trim_start().strip_prefix(&prefix) {
            return Ok(unquote(value));
        }
    }
    refuse(format!("{BUDGET_FILE} gives {name} no value"))
}

/// A second of the month, ordered as the clock orders it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stamp {
    /// Day of December 2026.
    pub(crate) day: u32,
    /// Hour.
    pub(crate) hour: u32,
    /// Minute.
    pub(crate) minute: u32,
    /// Second.
    pub(crate) second: u32,
}

impl Stamp {
    /// The stamp GitHub writes, with a fraction when `fraction`.
    fn text(self, fraction: bool) -> String {
        let tail = if fraction { ".123456Z" } else { "Z" };
        format!(
            "2026-12-{:02}T{:02}:{:02}:{:02}{tail}",
            self.day, self.hour, self.minute, self.second
        )
    }

    /// A whole day's stamp at noon.
    pub(crate) fn noon(day: u32) -> Self {
        Self {
            day,
            hour: 12,
            minute: 0,
            second: 0,
        }
    }

    /// One second earlier than a stamp on a whole hour: the second before it began.
    pub(crate) fn before(self) -> Self {
        Self {
            hour: self.hour.saturating_sub(1),
            minute: 59,
            second: 59,
            ..self
        }
    }
}

/// One cache entry as the API lists it.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// The id a delete names.
    pub(crate) id: u32,
    /// The key the entry was saved under.
    pub(crate) key: String,
    /// The ref that saved it.
    pub(crate) git_ref: String,
    /// Its size.
    pub(crate) size: u64,
    /// When it was made.
    pub(crate) created: Stamp,
    /// When a run last restored it.
    pub(crate) accessed: Stamp,
}

impl Entry {
    /// A main entry a current run touched: accessed on day 16, after any cutoff of day 10 to 14.
    pub(crate) fn main(id: u32, key: &str, size: u64) -> Self {
        Self {
            id,
            key: key.to_owned(),
            git_ref: "refs/heads/main".to_owned(),
            size,
            created: Stamp {
                day: 5,
                hour: 1,
                minute: 1,
                second: id,
            },
            accessed: Stamp::noon(16),
        }
    }

    /// A workspace layer main saved at `minute` of day 8. Its second is its id, so no two tie.
    pub(crate) fn layer(id: u32, key: &str, size: u64, minute: u32) -> Self {
        Self {
            created: Stamp {
                day: 8,
                hour: 3,
                minute,
                second: id,
            },
            ..Self::main(id, key, size)
        }
    }

    /// The entry as the API's JSON.
    fn json(&self) -> String {
        format!(
            "{{\"id\":{},\"key\":{},\"ref\":{},\"size_in_bytes\":{},\"created_at\":\"{}\",\"last_accessed_at\":\"{}\"}}",
            self.id,
            json_text(&self.key),
            json_text(&self.git_ref),
            self.size,
            self.created.text(self.id.is_multiple_of(2)),
            self.accessed.text(self.id.is_multiple_of(3))
        )
    }
}

/// `text` as a JSON string.
fn json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other if u32::from(other) < 0x20 => {
                out.extend(format!("\\u{:04x}", u32::from(other)).chars());
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// One completed run of a saving workflow.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// `success`, `failure` or `cancelled`.
    pub(crate) conclusion: &'static str,
    /// When it started.
    pub(crate) started: Stamp,
    /// The commit it ran.
    pub(crate) sha: String,
}

impl Run {
    /// A run that ran its jobs on `sha`.
    pub(crate) fn ran(sha: &str, started: Stamp) -> Self {
        Self {
            conclusion: "success",
            started,
            sha: sha.to_owned(),
        }
    }

    /// The run with another end.
    pub(crate) fn ended(self, conclusion: &'static str) -> Self {
        Self { conclusion, ..self }
    }

    /// The run as the API's JSON.
    fn json(&self) -> String {
        format!(
            "{{\"conclusion\":\"{}\",\"run_started_at\":\"{}\",\"head_sha\":\"{}\"}}",
            self.conclusion,
            self.started.text(false),
            self.sha
        )
    }
}

/// A story: the cache, the latest runs and what the cap read gives.
#[derive(Clone, Debug)]
pub(crate) struct Scene {
    /// Every entry the repository holds, in the API's order.
    pub(crate) entries: Vec<Entry>,
    /// `ci.yml`'s completed main runs, newest first.
    pub(crate) ci: Vec<Run>,
    /// `logical_ci.yml`'s, newest first.
    pub(crate) logical: Vec<Run>,
    /// What the cap read prints; `None` is a refused read.
    pub(crate) cap: Option<String>,
    /// Ids GitHub refuses to delete because it evicted them first.
    pub(crate) gone: Vec<u32>,
    /// The token the runner holds.
    pub(crate) token: String,
}

impl Scene {
    /// Two saving workflows that last ran on one commit, on day 10 and day 12.
    pub(crate) fn calm(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            ci: vec![Run::ran("abc", Stamp::noon(12))],
            logical: vec![Run::ran("abc", Stamp::noon(10))],
            cap: None,
            gone: Vec::new(),
            token: "ghs_0123456789abcdefSECRET".to_owned(),
        }
    }

    /// The scene with the cap read printing `text`.
    pub(crate) fn capped(mut self, text: &str) -> Self {
        self.cap = Some(text.to_owned());
        self
    }
}

/// What one run of the pruner left for anyone to see.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    /// The step's exit code.
    pub(crate) code: Option<i32>,
    /// What it printed.
    pub(crate) stdout: String,
    /// What it wrote to the error stream.
    pub(crate) stderr: String,
    /// Ids a delete succeeded for, in order.
    pub(crate) deleted: Vec<u32>,
    /// Every id a delete was asked for, as written.
    pub(crate) asked: Vec<String>,
    /// Every call, as `METHOD endpoint`.
    pub(crate) calls: Vec<String>,
    /// Whether the work directory is as the step found it.
    pub(crate) clean: bool,
}

/// The `gh` stub: serves the model in `$FAKE_STATE` and records every call.
pub(crate) const FAKE_GH: &str = r#"#!/bin/bash
state="$FAKE_STATE"
jqx=""; endpoint=""; method=GET
while [ "$#" -gt 0 ]; do
  case "$1" in
    --jq) shift; jqx="${1-}";;
    -X) shift; method="${1-}";;
    repos/*) endpoint="$1";;
  esac
  shift
done
printf '%s %s\n' "$method" "$endpoint" >> "$state/calls.log"
case "$method $endpoint" in
  "DELETE "*/actions/caches/*)
    id="${endpoint##*/}"
    printf '%s\n' "$id" >> "$state/asked.log"
    if grep -qx -- "$id" "$state/gone.txt"; then echo "gh: HTTP 404" >&2; exit 1; fi
    jq --argjson id "$id" 'map(select(.id != $id))' "$state/caches.json" > "$state/caches.next" || exit 1
    mv "$state/caches.next" "$state/caches.json"
    printf '%s\n' "$id" >> "$state/deleted.log"
    exit 0;;
  *"/cache/storage-limit")
    if [ -e "$state/limit" ]; then cat "$state/limit"; exit 0; fi
    echo "gh: HTTP 403: Resource not accessible by integration" >&2
    exit 1;;
  *"/cache/usage")
    jq -r "$jqx" "$state/usage.json";;
  *"/actions/caches?"*)
    jq -c '{actions_caches: .}' "$state/caches.json" | jq -r "$jqx";;
  *"event=workflow_dispatch"*)
    echo '{"workflow_runs":[]}' | jq -r "$jqx";;
  *"/actions/workflows/"*"/runs?"*)
    name="${endpoint#*workflows/}"; name="${name%%/*}"
    if [ -e "$state/runs_$name.json" ]; then
      jq -c '{workflow_runs: .}' "$state/runs_$name.json" | jq -r "$jqx"
    else
      echo '{"workflow_runs":[]}' | jq -r "$jqx"
    fi;;
  *)
    echo "gh: the stub does not serve $method $endpoint" >&2
    exit 1;;
esac
"#;

/// The directory of the system holding the tool `name`.
pub(crate) fn tool_dir(name: &str) -> Result<PathBuf, Failure> {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        if Path::new(dir).join(name).is_file() {
            return Ok(PathBuf::from(dir));
        }
    }
    refuse(format!("no {name} on the system paths"))
}

/// Write the stub `gh` into `bin`.
pub(crate) fn stage_gh(bin: &Path) -> Result<(), Failure> {
    fs::create_dir_all(bin)?;
    let gh = bin.join("gh");
    fs::write(&gh, FAKE_GH)?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The lines of a log; empty when the file was never written.
fn lines_of(path: &Path) -> Vec<String> {
    match fs::read_to_string(path) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(_) => Vec::new(),
    }
}

/// Write `scene` as the files the stub serves.
fn stage_state(state: &Path, scene: &Scene) -> Result<(), Failure> {
    fs::create_dir_all(state)?;
    let entries: Vec<String> = scene.entries.iter().map(Entry::json).collect();
    fs::write(
        state.join("caches.json"),
        format!("[{}]", entries.join(",")),
    )?;
    for (workflow, runs) in [("ci.yml", &scene.ci), ("logical_ci.yml", &scene.logical)] {
        if !runs.is_empty() {
            let rows: Vec<String> = runs.iter().map(Run::json).collect();
            fs::write(
                state.join(format!("runs_{workflow}.json")),
                format!("[{}]", rows.join(",")),
            )?;
        }
    }
    let gone: Vec<String> = scene.gone.iter().map(u32::to_string).collect();
    fs::write(state.join("gone.txt"), gone.join("\n"))?;
    if let Some(cap) = scene.cap.as_ref() {
        fs::write(state.join("limit"), format!("{cap}\n"))?;
    }
    Ok(())
}

/// Run `script` under bash in a world built from `scene`, with the workflow's own environment.
pub(crate) fn run_in(label: &str, script: &str, scene: &Scene) -> Result<Seen, Failure> {
    let dir = Scratch::new(label)?;
    let (bin, work, state, runner) = (
        dir.path().join("bin"),
        dir.path().join("work"),
        dir.path().join("state"),
        dir.path().join("runner"),
    );
    for made in [&work, &runner] {
        fs::create_dir_all(made)?;
    }
    stage_gh(&bin)?;
    stage_state(&state, scene)?;
    let file = dir.path().join("step.sh");
    fs::write(&file, script)?;
    let path = format!(
        "{}:{}:{}",
        bin.display(),
        tool_dir("jq")?.display(),
        tool_dir("sort")?.display()
    );
    let workflow = read(BUDGET_FILE)?;
    let output = Command::new(tool_dir("bash")?.join("bash"))
        .arg("-e")
        .arg(&file)
        .current_dir(&work)
        .env_clear()
        .env("PATH", path)
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .env("RUNNER_TEMP", &runner)
        .env("GITHUB_REPOSITORY", "o/r")
        .env("GH_TOKEN", &scene.token)
        .env("FAKE_STATE", &state)
        .env("BUDGET_BYTES", env_value(&workflow, "BUDGET_BYTES")?)
        .env(
            "SAVING_WORKFLOWS",
            env_value(&workflow, "SAVING_WORKFLOWS")?,
        )
        .env("WARM_PUSHES", env_value(&workflow, "WARM_PUSHES")?)
        .output()?;
    let deleted = lines_of(&state.join("deleted.log"))
        .iter()
        .filter_map(|line| line.parse().ok())
        .collect();
    Ok(Seen {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        deleted,
        asked: lines_of(&state.join("asked.log")),
        calls: lines_of(&state.join("calls.log")),
        clean: fs::read_dir(&work)?.next().is_none(),
    })
}

/// Run the committed pruner over `scene`.
pub(crate) fn prune(label: &str, scene: &Scene) -> Result<Seen, Failure> {
    let (_, script) = run_script(&read(BUDGET_FILE)?)?;
    run_in(label, &script, scene)
}

/// The budget the log says the run held, from its `cache:` line.
pub(crate) fn budget_said(seen: &Seen) -> Option<u64> {
    seen.stdout
        .lines()
        .find(|line| line.starts_with("cache: "))
        .and_then(|line| line.rsplit_once("budget "))
        .and_then(|(_, number)| number.trim().parse().ok())
}

/// Fail unless `seen` ended with `code`.
pub(crate) fn ensure_code(seen: &Seen, code: i32, story: &str) -> Result<(), Failure> {
    if seen.code == Some(code) {
        Ok(())
    } else {
        refuse(format!(
            "{story}: exit {:?}, the promise is {code}:\n{}\n{}",
            seen.code, seen.stdout, seen.stderr
        ))
    }
}

/// Fail unless the log holds `needle`.
pub(crate) fn ensure_said(seen: &Seen, needle: &str, story: &str) -> Result<(), Failure> {
    if seen.stdout.contains(needle) {
        Ok(())
    } else {
        refuse(format!(
            "{story}: the log lacks {needle:?}:\n{}",
            seen.stdout
        ))
    }
}

/// Fail unless nothing was deleted or even asked for.
pub(crate) fn ensure_untouched(seen: &Seen, story: &str) -> Result<(), Failure> {
    if seen.deleted.is_empty()
        && seen.asked.is_empty()
        && seen.calls.iter().all(|call| call.starts_with("GET "))
    {
        Ok(())
    } else {
        refuse(format!(
            "{story}: the pruner changed the cache: {:?} {:?}",
            seen.asked, seen.calls
        ))
    }
}

/// Five entries adding up to `gib_total` GiB plus `extra` bytes: three builds main touched
/// and the older layer of one family and the only layer of another.
pub(crate) fn set_of(gib_total: u64, extra: u64) -> Vec<Entry> {
    let each = gib(gib_total.saturating_sub(2)).div_euclid(3);
    let rest = gib(gib_total)
        .saturating_add(extra)
        .saturating_sub(each.saturating_mul(2))
        .saturating_sub(gib(2));
    vec![
        Entry::main(1, "v0-deps-linux-aaaa", each),
        Entry::main(2, "v0-deps-arm-bbbb", each),
        Entry::main(3, "v0-deps-doc-cccc", rest),
        Entry::layer(4, "v0-ws-linux-sha1", GIB, 10),
        Entry::layer(5, "v0-ws-arm-sha2", GIB, 20),
    ]
}
