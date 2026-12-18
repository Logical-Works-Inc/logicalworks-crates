//! A cache store, a run history and a fake `gh`, and the pruner's step run against them.
//!
//! The pruner (`cache-budget.yml`, "Delete the entries no current main run uses") is run
//! as written, under bash, with `gh` answered from files. The model of who is deleted is
//! written here in words and never read back from the workflow.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::sim::Rng;
use crate::warm_world::read;

/// The workflow that holds the step.
pub(crate) const BUDGET_WORKFLOW: &str = ".github/workflows/cache-budget.yml";
/// The step's name.
pub(crate) const STEP: &str = "Delete the entries no current main run uses";
/// A nightly main's file names.
pub(crate) const OLD: &str = "nightly-2026-11-12";
/// The nightly a warm run names.
pub(crate) const PIN: &str = "nightly-2026-12-14";
/// What a warm run of `PIN` is titled.
pub(crate) const WARM_TITLE: &str = "warm nightly-2026-12-14";
/// A main cache entry's ref.
pub(crate) const MAIN: &str = "refs/heads/main";
/// A pull request's cache entry's ref.
pub(crate) const PULL: &str = "refs/pull/7/merge";
/// Seconds in an hour.
pub(crate) const HOUR: u32 = 3600;

/// A `gh` that answers from files in `FAKE_GH`, records every call, and can be told
/// to fail a read, refuse a delete, evict an entry as it is deleted, or read stdin.
const FAKE_GH: &str = r#"set -uo pipefail
d="${FAKE_GH}"
if [ -e "${d}/chatty" ]; then cat > /dev/null; fi
if [ "${2:-}" = "-X" ]; then
  id="${4##*/}"
  echo "DELETE ${id}" >> "${d}/calls"
  if [ -e "${d}/refuse-${id}" ]; then echo "HTTP 500" >&2; exit 1; fi
  if mkdir "${d}/gone-${id}" 2>/dev/null; then
    if [ -e "${d}/evict-${id}" ]; then echo "HTTP 404 Not Found" >&2; exit 1; fi
    exit 0
  fi
  echo "HTTP 404 Not Found" >&2
  exit 1
fi
shift
path="" filter="."
while [ "$#" -gt 0 ]; do
  case "$1" in
    --jq) filter="$2"; shift ;;
    --paginate|--silent) ;;
    *) path="$1" ;;
  esac
  shift
done
echo "GET ${path}" >> "${d}/calls"
fail() { if [ -e "${d}/fail-$1" ]; then echo "HTTP 502 Bad Gateway" >&2; exit 1; fi; }
need() { if [ ! -f "$1" ]; then echo "HTTP 404 Not Found" >&2; exit 1; fi; }
case "${path}" in
  */cache/storage-limit) exit 1 ;;
  */workflows/ci.yml/runs\?*event=push*) fail push; jq -r "${filter}" "${d}/ci-push.json" ;;
  */workflows/ci.yml/runs\?*event=workflow_dispatch*) fail dispatch; jq -r "${filter}" "${d}/ci-dispatch.json" ;;
  */workflows/logical_ci.yml/runs\?*) fail logical; jq -r "${filter}" "${d}/logical-push.json" ;;
  */runs/*/jobs\?*)
    fail jobs
    id="${path%/jobs*}"
    need "${d}/jobs-${id##*/}.json"
    jq -r "${filter}" "${d}/jobs-${id##*/}.json" ;;
  */contents/rust-toolchain.toml\?ref=*)
    fail toolchain
    need "${d}/toolchain-${path##*=}"
    jq -Rs '{content: @base64}' "${d}/toolchain-${path##*=}" | jq -r "${filter}" ;;
  */contents/Cargo.lock\?ref=*)
    fail lock
    need "${d}/lock-${path##*=}"
    jq -Rs '{sha: .}' "${d}/lock-${path##*=}" | jq -r "${filter}" ;;
  */caches\?*)
    fail caches
    gone="$(cd "${d}" && for g in gone-*; do if [ -e "${g}" ]; then echo "${g#gone-}"; fi; done | jq -R . | jq -s .)"
    jq --argjson gone "${gone}" \
      '.actions_caches |= map(select(([(.id | tostring)] | inside($gone)) | not))' \
      "${d}/caches.json" | jq -r "${filter}" ;;
  *) echo "fake gh: no answer for ${path}" >&2; exit 2 ;;
esac
"#;

/// A main run of a saving workflow.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// Seconds into the day it started.
    pub(crate) at: u32,
    /// Its commit.
    pub(crate) sha: String,
    /// How it ended.
    pub(crate) end: &'static str,
}

/// A dispatched run of ci.yml, and what its jobs did.
#[derive(Clone, Debug)]
pub(crate) struct Dispatch {
    /// Its id.
    pub(crate) id: u32,
    /// Seconds into the day it started.
    pub(crate) at: u32,
    /// Its commit.
    pub(crate) sha: String,
    /// Its title.
    pub(crate) title: String,
    /// How it ended.
    pub(crate) end: &'static str,
    /// Some job's `Pin Rust nightly` step passed.
    pub(crate) pinned: bool,
    /// The run's jobs can be read; an expired run's cannot.
    pub(crate) jobs: bool,
}

/// One entry of the Actions cache.
#[derive(Clone, Debug)]
pub(crate) struct Cache {
    /// Its id.
    pub(crate) id: u32,
    /// Its key.
    pub(crate) key: String,
    /// Its bytes.
    pub(crate) size: u64,
    /// The ref that saved it.
    pub(crate) git_ref: &'static str,
    /// Seconds into the day it was saved.
    pub(crate) created: u32,
    /// Seconds into the day it was last used.
    pub(crate) accessed: u32,
}

/// Everything the pruner can meet.
#[derive(Clone, Debug, Default)]
pub(crate) struct World {
    /// ci.yml's main pushes, newest first.
    pub(crate) ci: Vec<Run>,
    /// logical_ci.yml's main pushes, newest first.
    pub(crate) logical: Vec<Run>,
    /// ci.yml's dispatched runs, newest first.
    pub(crate) dispatches: Vec<Dispatch>,
    /// rust-toolchain.toml at a commit.
    pub(crate) toolchain: BTreeMap<String, String>,
    /// Cargo.lock at a commit.
    pub(crate) lock: BTreeMap<String, String>,
    /// The store.
    pub(crate) caches: Vec<Cache>,
    /// The budget in bytes.
    pub(crate) budget: u64,
    /// The reads that fail with a 502.
    pub(crate) fail: Vec<&'static str>,
    /// The deletes that fail and leave the entry.
    pub(crate) refuse: Vec<u32>,
    /// The deletes that fail because the entry was evicted first.
    pub(crate) evict: Vec<u32>,
    /// A `gh` that reads its stdin.
    pub(crate) chatty: bool,
}

/// What the step did to the store.
#[derive(Debug)]
pub(crate) struct Seen {
    /// The step exited zero.
    pub(crate) ok: bool,
    /// What it printed.
    pub(crate) said: String,
    /// The entries no longer in the store.
    pub(crate) gone: BTreeSet<u32>,
    /// Every call `gh` was handed, in order.
    pub(crate) calls: Vec<String>,
}

/// The time `sec` seconds into the day, as GitHub spells it.
pub(crate) fn clock(sec: u32, fraction: bool) -> String {
    let hour = sec.div_euclid(HOUR);
    let minute = sec.rem_euclid(HOUR).div_euclid(60);
    let second = sec.rem_euclid(60);
    let tail = if fraction { ".5" } else { "" };
    format!("2026-12-18T{hour:02}:{minute:02}:{second:02}{tail}Z")
}

/// Seconds into the day at `hour:minute`.
pub(crate) fn at(hour: u32, minute: u32) -> u32 {
    hour.saturating_mul(HOUR)
        .saturating_add(minute.saturating_mul(60))
}

/// A rust-toolchain.toml of `channel`.
pub(crate) fn toolchain_text(channel: &str) -> String {
    format!("[toolchain]\nchannel = \"{channel}\"\ncomponents = [\"clippy\"]\n")
}

/// A cache entry of 1000 bytes touched at `at`.
pub(crate) fn cache(id: u32, key: &str, git_ref: &'static str, at: u32) -> Cache {
    Cache {
        id,
        key: key.to_owned(),
        size: 1000,
        git_ref,
        created: at,
        accessed: at,
    }
}

/// A successful main run.
pub(crate) fn push(at: u32, sha: &str) -> Run {
    Run {
        at,
        sha: sha.to_owned(),
        end: "success",
    }
}

fn run_json(run: &Run) -> String {
    format!(
        r#"{{"run_started_at":"{}","head_sha":"{}","conclusion":"{}","display_title":"ci"}}"#,
        clock(run.at, false),
        run.sha,
        run.end
    )
}

fn dispatch_json(run: &Dispatch) -> String {
    let title = run.title.replace('\n', "\\n");
    format!(
        r#"{{"id":{},"run_started_at":"{}","head_sha":"{}","conclusion":"{}","display_title":"{title}"}}"#,
        run.id,
        clock(run.at, false),
        run.sha,
        run.end
    )
}

fn cache_json(cache: &Cache) -> String {
    format!(
        r#"{{"id":{},"size_in_bytes":{},"ref":"{}","key":"{}","created_at":"{}","last_accessed_at":"{}"}}"#,
        cache.id,
        cache.size,
        cache.git_ref,
        cache.key,
        clock(cache.created, true),
        clock(cache.accessed, true)
    )
}

fn runs_json(list: &[String]) -> String {
    format!(r#"{{"workflow_runs":[{}]}}"#, list.join(","))
}

/// The value of a one-line `env` key of the workflow.
pub(crate) fn env_of(key: &str) -> Result<String, Failure> {
    let text = read(BUDGET_WORKFLOW)?;
    let prefix = format!("{key}:");
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix(&prefix) {
            return Ok(rest.trim().trim_matches('"').to_owned());
        }
    }
    refuse(format!("{BUDGET_WORKFLOW} sets no {key}"))
}

/// How many main pushes a warm set outlives, as the workflow says.
pub(crate) fn warm_pushes() -> Result<usize, Failure> {
    Ok(env_of("WARM_PUSHES")?.parse()?)
}

fn put(root: &Path, name: &str, text: impl AsRef<[u8]>) -> Result<(), Failure> {
    fs::write(root.join(name), text)?;
    Ok(())
}

/// A fresh store directory for `case`, with the fake `gh` in its `bin`.
pub(crate) fn scratch(case: &str) -> Result<PathBuf, Failure> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("warm-adv-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    let gh = root.join("bin/gh");
    fs::write(&gh, FAKE_GH)?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    Ok(root)
}

/// Lays the world's files and markers in `root`.
pub(crate) fn lay(root: &Path, world: &World) -> Result<(), Failure> {
    let ci: Vec<String> = world.ci.iter().map(run_json).collect();
    let logical: Vec<String> = world.logical.iter().map(run_json).collect();
    let dispatches: Vec<String> = world.dispatches.iter().map(dispatch_json).collect();
    put(root, "ci-push.json", runs_json(&ci))?;
    put(root, "logical-push.json", runs_json(&logical))?;
    put(root, "ci-dispatch.json", runs_json(&dispatches))?;
    let caches: Vec<String> = world.caches.iter().map(cache_json).collect();
    let store = format!(r#"{{"actions_caches":[{}]}}"#, caches.join(","));
    put(root, "caches.json", store)?;
    for (sha, text) in &world.toolchain {
        put(root, &format!("toolchain-{sha}"), text)?;
    }
    for (sha, text) in &world.lock {
        put(root, &format!("lock-{sha}"), text)?;
    }
    for run in world.dispatches.iter().filter(|run| run.jobs) {
        let end = if run.pinned { "success" } else { "failure" };
        let jobs = format!(
            r#"{{"jobs":[{{"steps":[{{"name":"Pin Rust nightly","conclusion":"{end}"}}]}},{{"steps":[{{"name":"Pin Rust nightly","conclusion":"failure"}}]}},{{"name":"changes"}}]}}"#
        );
        put(root, &format!("jobs-{}.json", run.id), jobs)?;
    }
    for kind in &world.fail {
        put(root, &format!("fail-{kind}"), "")?;
    }
    for id in &world.refuse {
        put(root, &format!("refuse-{id}"), "")?;
    }
    for id in &world.evict {
        put(root, &format!("evict-{id}"), "")?;
    }
    if world.chatty {
        put(root, "chatty", "")?;
    }
    Ok(())
}

/// One run of the step in `root`, with its own runner temp named `tag`.
pub(crate) fn exec(root: &Path, tag: &str, budget: u64) -> Result<(bool, String), Failure> {
    let tmp = root.join(format!("tmp-{tag}"));
    fs::create_dir_all(&tmp)?;
    let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH")?);
    let body = step_body(&read(BUDGET_WORKFLOW)?, STEP)?;
    let output = Command::new("bash")
        .arg("-c")
        .arg(body)
        .current_dir(root)
        .env_clear()
        .env("PATH", path)
        .env("FAKE_GH", root)
        .env("GITHUB_REPOSITORY", "owner/repo")
        .env("RUNNER_TEMP", &tmp)
        .env("BUDGET_BYTES", budget.to_string())
        .env("SAVING_WORKFLOWS", env_of("SAVING_WORKFLOWS")?)
        .env("WARM_PUSHES", env_of("WARM_PUSHES")?)
        .stdin(Stdio::null())
        .output()?;
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((output.status.success(), said))
}

/// What the store and the call log hold now.
pub(crate) fn look(root: &Path, ok: bool, said: String) -> Result<Seen, Failure> {
    let mut gone = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_prefix("gone-") {
            gone.insert(id.parse::<u32>()?);
        }
    }
    let calls = match fs::read_to_string(root.join("calls")) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(_) => Vec::new(),
    };
    Ok(Seen {
        ok,
        said,
        gone,
        calls,
    })
}

/// Lays `world` in a fresh store and runs the step once.
pub(crate) fn prune(case: &str, world: &World) -> Result<Seen, Failure> {
    let root = scratch(case)?;
    lay(&root, world)?;
    let (ok, said) = exec(&root, "one", world.budget)?;
    look(&root, ok, said)
}

/// The ids of the deletes in `calls`, in order.
pub(crate) fn deletes<'a>(calls: impl IntoIterator<Item = &'a String>) -> Vec<u32> {
    calls
        .into_iter()
        .filter_map(|call| call.strip_prefix("DELETE ")?.parse().ok())
        .collect()
}

/// A set of ids.
pub(crate) fn ids(list: &[u32]) -> BTreeSet<u32> {
    list.iter().copied().collect()
}

/// The world of the finding: main pushed `a` at 10:00; a warm run titled `WARM_TITLE` was
/// dispatched at 11:00 on `a`; `after` pushes landed since, `s1` at 12:00 and so on, an hour
/// apart. No push carries the warm nightly and the lockfile never moved.
pub(crate) fn base(after: u32) -> World {
    let mut ci = vec![push(at(10, 0), "a")];
    let mut toolchain = BTreeMap::new();
    let mut lock = BTreeMap::new();
    toolchain.insert("a".to_owned(), toolchain_text(OLD));
    lock.insert("a".to_owned(), "lock-1".to_owned());
    for step in 1..=after {
        let sha = format!("s{step}");
        ci.insert(0, push(at(11u32.saturating_add(step), 0), &sha));
        toolchain.insert(sha.clone(), toolchain_text(OLD));
        lock.insert(sha, "lock-1".to_owned());
    }
    World {
        logical: ci.iter().take(1).cloned().collect(),
        ci,
        dispatches: vec![Dispatch {
            id: 1,
            at: at(11, 0),
            sha: "a".to_owned(),
            title: WARM_TITLE.to_owned(),
            end: "failure",
            pinned: true,
            jobs: true,
        }],
        toolchain,
        lock,
        caches: vec![
            cache(1, "k1", MAIN, at(10, 5)),
            cache(2, "k2", MAIN, at(11, 5)),
            cache(3, "k3", MAIN, at(9, 0)),
            cache(4, "k4", PULL, at(11, 30)),
            cache(5, "k5", MAIN, at(12, 5)),
        ],
        budget: 1_000_000,
        ..World::default()
    }
}

/// The latest run that ran its jobs.
fn ran(runs: &[Run]) -> Option<&Run> {
    runs.iter()
        .find(|run| run.end == "success" || run.end == "failure")
}

/// The latest runs of both saving workflows, when both have one.
pub(crate) fn latest(world: &World) -> Option<(&Run, &Run)> {
    Some((ran(&world.ci)?, ran(&world.logical)?))
}

/// Who is deleted, whether the step is green, and whether a warm set is held, in plain
/// words: a pull request's entry always goes; a main entry goes when it was last used
/// before the earliest of the two workflows' latest runs, or of the warm run's start while
/// that warm is held; a warm is held while fewer than `limit` pushes have landed since it,
/// no latest push carries its nightly and the lockfile has not moved; the run is red when
/// the two workflows last ran on one commit, no warm is held and the rest is over budget.
pub(crate) fn model(world: &World, limit: usize) -> (BTreeSet<u32>, bool, bool) {
    let Some((ci, logical)) = latest(world) else {
        let gone = world
            .caches
            .iter()
            .filter(|cache| cache.git_ref != MAIN)
            .map(|cache| cache.id)
            .collect();
        return (gone, true, false);
    };
    let mut cutoff = ci.at.min(logical.at);
    let warm = world.dispatches.iter().find(|run| {
        run.title.starts_with("warm nightly-")
            && (run.end == "success" || run.end == "failure")
            && run.pinned
            && run.jobs
    });
    let mut held = false;
    if let Some((warm, pin)) = warm.and_then(|run| Some((run, run.title.rsplit(' ').next()?))) {
        let since = world
            .ci
            .iter()
            .filter(|run| (run.end == "success" || run.end == "failure") && run.at > warm.at)
            .count();
        let carries = world
            .toolchain
            .get(&ci.sha)
            .is_some_and(|text| text.contains(pin));
        let moved = world.lock.get(&warm.sha) != world.lock.get(&ci.sha);
        held = since < limit && !carries && !moved;
        if held {
            cutoff = cutoff.min(warm.at);
        }
    }
    let gone: BTreeSet<u32> = world
        .caches
        .iter()
        .filter(|cache| cache.git_ref != MAIN || cache.accessed < cutoff)
        .map(|cache| cache.id)
        .collect();
    let left: u64 = world
        .caches
        .iter()
        .filter(|cache| !gone.contains(&cache.id))
        .map(|cache| cache.size)
        .sum();
    let ok = ci.sha != logical.sha || held || left <= world.budget;
    (gone, ok, held)
}

/// A history the repository could have: reds and cancels, several warms of several
/// nightlies, expired jobs, moved lockfiles, two workflows on two commits, and entries
/// touched at the very second a run began.
pub(crate) fn draw_world(rng: &mut Rng) -> Result<World, Failure> {
    let mut world = World::default();
    let mut shas = Vec::new();
    let mut time = at(21, 0).saturating_add(rng.below(HOUR));
    for index in 0..rng.between(0, 6) {
        let end = *rng.pick_named("push ends", &["success", "failure", "success", "cancelled"])?;
        let sha = format!("p{index}");
        shas.push(sha.clone());
        world.ci.push(Run { at: time, sha, end });
        time = time.saturating_sub(rng.between(1200, 5400));
    }
    let mut time = at(21, 0).saturating_add(rng.below(HOUR));
    for _ in 0..rng.between(1, 3) {
        let end = *rng.pick_named("logical ends", &["success", "failure", "cancelled"])?;
        let sha = match shas.first() {
            Some(first) if rng.chance(700) => first.clone(),
            _ => "q".to_owned(),
        };
        world.logical.push(Run { at: time, sha, end });
        time = time.saturating_sub(rng.between(1200, 5400));
    }
    let mut starts: Vec<u32> = world.ci.iter().map(|run| run.at).collect();
    starts.push(at(15, 0));
    let mut when = Vec::new();
    for _ in 0..rng.between(0, 3) {
        let near = *rng.pick_named("near", &starts)?;
        when.push(
            near.saturating_add(rng.between(0, 7200))
                .saturating_sub(3600),
        );
    }
    when.sort_unstable_by(|left, right| right.cmp(left));
    let titles = [
        WARM_TITLE,
        WARM_TITLE,
        "warm nightly-2026-12-13",
        "ci",
        "warm nightly-2026-13-01",
    ];
    for (index, time) in when.into_iter().enumerate() {
        let title = *rng.pick_named("titles", &titles)?;
        let end = *rng.pick_named("dispatch ends", &["success", "failure", "cancelled"])?;
        let sha = if shas.is_empty() || rng.chance(300) {
            "w".to_owned()
        } else {
            rng.pick_named("shas", &shas)?.clone()
        };
        world.dispatches.push(Dispatch {
            id: u32::try_from(index)?.saturating_add(1),
            at: time,
            sha,
            title: title.to_owned(),
            end,
            pinned: rng.chance(700),
            jobs: true,
        });
    }
    shas.push("w".to_owned());
    shas.push("q".to_owned());
    for sha in shas {
        let channel = *rng.pick_named("channels", &[OLD, OLD, PIN, "nightly-2026-12-13"])?;
        world.toolchain.insert(sha.clone(), toolchain_text(channel));
        let lock = if rng.chance(900) { "lock-1" } else { "lock-2" };
        world.lock.insert(sha, lock.to_owned());
    }
    let edges: Vec<u32> = world
        .ci
        .iter()
        .chain(&world.logical)
        .map(|run| run.at)
        .collect();
    for id in 1..=rng.between(4, 10) {
        let git_ref = if rng.chance(700) { MAIN } else { PULL };
        let accessed = if edges.is_empty() || !rng.chance(150) {
            rng.between(at(8, 0), at(23, 59))
        } else {
            *rng.pick_named("edges", &edges)?
        };
        world.caches.push(Cache {
            id,
            key: format!("k{id}"),
            size: u64::from(rng.between(100, 1000)),
            git_ref,
            created: accessed.saturating_sub(60),
            accessed,
        });
    }
    let total: u64 = world.caches.iter().map(|cache| cache.size).sum();
    world.budget = total
        .saturating_mul(u64::from(rng.between(8, 130)))
        .div_euclid(100);
    Ok(world)
}
