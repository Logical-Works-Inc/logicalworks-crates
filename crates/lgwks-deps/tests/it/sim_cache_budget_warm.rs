//! The cache pruner keeps a toolchain warm until its bump lands (#1371).
//!
//! Source: the risk review of #1371. A warm run saves a bump's set from
//! `main`; the pruner cut off at the latest main push alone, so any pull
//! request that landed before the bump deleted that set, and the bump queued
//! cold again, 337 to 372 s against the 330 s wall (#1365). Requirement
//! proved: the pruner, run against a fake `gh`, keeps what a warm run touched
//! until a main push carries its nightly, moves Cargo.lock, or three pushes
//! pass without it; a dispatch whose nightly no job installed never counts;
//! and it prunes as before when no warm run is waiting.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;

type TestResult = Result<(), Box<dyn Error>>;

const STEP: &str = "Delete the entries no current main run uses";
const OLD: &str = "[toolchain]\nchannel = \"nightly-2026-11-12\"\n";
const NEW: &str = "[toolchain]\nchannel = \"nightly-2026-12-14\"\n";

/// A `gh` that answers from files in `FAKE_GH` and records each delete.
const FAKE_GH: &str = r#"set -euo pipefail
d="${FAKE_GH}"
if [ "${2:-}" = "-X" ]; then
  echo "${4##*/}" >> "${d}/deleted"
  exit 0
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
case "${path}" in
  */workflows/ci.yml/runs\?*event=push*) jq -r "${filter}" "${d}/ci-push.json" ;;
  */workflows/ci.yml/runs\?*event=workflow_dispatch*) jq -r "${filter}" "${d}/ci-dispatch.json" ;;
  */workflows/logical_ci.yml/runs\?*) jq -r "${filter}" "${d}/logical-push.json" ;;
  */runs/*/jobs\?*)
    id="${path%/jobs*}"
    jq -r "${filter}" "${d}/jobs-${id##*/}.json" ;;
  */contents/rust-toolchain.toml\?ref=*)
    jq -Rs '{content: @base64}' "${d}/toolchain-${path##*=}" | jq -r "${filter}" ;;
  */contents/Cargo.lock\?ref=*)
    jq -Rs '{sha: .}' "${d}/lock-${path##*=}" | jq -r "${filter}" ;;
  */caches\?*)
    touch "${d}/deleted"
    jq --rawfile gone "${d}/deleted" \
      '.actions_caches |= map(select((.id | tostring) as $i | ($gone | split("\n") | any(.[]; . == $i)) | not))' \
      "${d}/caches.json" | jq -r "${filter}" ;;
  *) echo "fake gh: no answer for ${path}" >&2; exit 2 ;;
esac
"#;

/// One main run: when it started, its commit, how it ended.
fn run(at: &str, sha: &str, end: &str) -> String {
    format!(
        r#"{{"run_started_at":"2026-12-18T{at}Z","head_sha":"{sha}","conclusion":"{end}","display_title":"ci"}}"#
    )
}

/// Dispatched run `id` named `title`, on main at `a`.
fn dispatch(id: u32, at: &str, title: &str, end: &str) -> String {
    format!(
        r#"{{"id":{id},"run_started_at":"2026-12-18T{at}Z","head_sha":"a","conclusion":"{end}","display_title":"{title}"}}"#
    )
}

/// Run `id`'s jobs: `Pin Rust nightly` passed in one when `pinned`.
fn jobs(pinned: bool) -> String {
    let end = if pinned { "success" } else { "failure" };
    format!(
        r#"{{"jobs":[{{"steps":[{{"name":"Pin Rust nightly","conclusion":"{end}"}}]}},{{"steps":[{{"name":"Pin Rust nightly","conclusion":"failure"}}]}},{{"name":"changes"}}]}}"#
    )
}

/// The cache store: 1 main's set at 10:00, 2 the warm set at 11:00, 3 a stale
/// set, 4 a pull request's entry, 5 a later push's set, 6 a still later one.
fn caches() -> String {
    let rows = [
        (1, "refs/heads/main", "10:05:00.5"),
        (2, "refs/heads/main", "11:05:00.5"),
        (3, "refs/heads/main", "09:00:00.5"),
        (4, "refs/pull/1/merge", "11:30:00.5"),
        (5, "refs/heads/main", "12:05:00.5"),
        (6, "refs/heads/main", "14:05:00.5"),
    ];
    let entries: Vec<String> = rows
        .iter()
        .map(|&(id, git_ref, at)| {
            format!(
                r#"{{"id":{id},"size_in_bytes":1000,"ref":"{git_ref}","key":"k{id}","last_accessed_at":"2026-12-18T{at}Z"}}"#
            )
        })
        .collect();
    format!(r#"{{"actions_caches":[{}]}}"#, entries.join(","))
}

/// What one prune did.
struct Pruned {
    ok: bool,
    said: String,
    deleted: BTreeSet<u32>,
}

/// The run history the pruner meets: ci.yml's main pushes, newest first,
/// logical_ci.yml's, ci.yml's dispatched runs, and the dispatches whose
/// nightly some job installed.
struct World<'a> {
    ci: &'a [String],
    logical: &'a [String],
    dispatches: &'a [String],
    pinned: &'a [u32],
}

/// rust-toolchain.toml and Cargo.lock at each commit the runs name: `e` is a
/// push that moved the lockfile.
const FILES: [(&str, &str, &str); 5] = [
    ("a", OLD, "lock-1"),
    ("b", OLD, "lock-1"),
    ("c", NEW, "lock-1"),
    ("d", OLD, "lock-1"),
    ("e", OLD, "lock-2"),
];
/// Each entry is 1000 bytes, so a step left with two or more fails unless a
/// warm set waits.
const BUDGET: &str = "1500";
const KEEPS: &str = "keeping the nightly-2026-12-14 warm set";

fn scratch(case: &str) -> Result<PathBuf, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cache-budget-warm-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    fs::create_dir_all(root.join("tmp"))?;
    Ok(root)
}

fn runs(list: &[String]) -> String {
    format!(r#"{{"workflow_runs":[{}]}}"#, list.join(","))
}

/// Runs the pruner's step in `world` and reads what it deleted.
fn prune(case: &str, world: &World<'_>) -> Result<Pruned, Box<dyn Error>> {
    let root = scratch(case)?;
    let gh = root.join("bin/gh");
    fs::write(&gh, FAKE_GH)?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    fs::write(root.join("ci-push.json"), runs(world.ci))?;
    fs::write(root.join("logical-push.json"), runs(world.logical))?;
    fs::write(root.join("ci-dispatch.json"), runs(world.dispatches))?;
    fs::write(root.join("caches.json"), caches())?;
    for &(sha, text, lock) in &FILES {
        fs::write(root.join(format!("toolchain-{sha}")), text)?;
        fs::write(root.join(format!("lock-{sha}")), lock)?;
    }
    for id in 1..=3 {
        let pinned = world.pinned.contains(&id);
        fs::write(root.join(format!("jobs-{id}.json")), jobs(pinned))?;
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let body = step_body(
        &fs::read_to_string(repo.join(".github/workflows/cache-budget.yml"))?,
        STEP,
    )?;
    let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH")?);
    let output = Command::new("bash")
        .arg("-c")
        .arg(&body)
        .current_dir(&root)
        .env_clear()
        .env("PATH", path)
        .env("FAKE_GH", &root)
        .env("GITHUB_REPOSITORY", "owner/repo")
        .env("RUNNER_TEMP", root.join("tmp"))
        .env("BUDGET_BYTES", BUDGET)
        .env("SAVING_WORKFLOWS", "ci.yml logical_ci.yml")
        .env("WARM_PUSHES", "3")
        .stdin(Stdio::null())
        .output()?;
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    let gone = fs::read_to_string(root.join("deleted"))?;
    let mut deleted = BTreeSet::new();
    for line in gone.lines() {
        deleted.insert(line.parse::<u32>()?);
    }
    Ok(Pruned {
        ok: output.status.success(),
        said,
        deleted,
    })
}

/// The warm run of #1371: dispatched at 11:00, red on the parity tests it
/// cannot pass before the bump, its saves made all the same.
fn warm() -> [String; 1] {
    [dispatch(
        1,
        "11:00:00",
        "warm nightly-2026-12-14",
        "failure",
    )]
}

/// ci.yml pushed at 12:00 on `b`, after the warm; logical_ci.yml too.
fn after() -> ([String; 2], [String; 1]) {
    (
        [
            run("12:00:00", "b", "success"),
            run("10:00:00", "a", "success"),
        ],
        [run("12:00:00", "b", "success")],
    )
}

/// Prunes `world` and checks what went, whether the step passed and whether
/// it kept the warm set.
fn expect(case: &str, world: &World<'_>, gone: &[u32], ok: bool, keeps: bool) -> TestResult {
    let pruned = prune(case, world)?;
    let said = &pruned.said;
    assert_eq!(
        pruned.deleted,
        gone.iter().copied().collect::<BTreeSet<u32>>(),
        "{case}: {said}"
    );
    assert_eq!(pruned.ok, ok, "{case}: {said}");
    assert_eq!(said.contains(KEEPS), keeps, "{case}: {said}");
    Ok(())
}

/// The finding: a pull request lands before the bump. Main's old set (1) and
/// the stale one (3) go; the warm set (2) stays, and the budget waits.
#[test]
fn a_push_before_the_bump_keeps_the_warm_set() -> TestResult {
    let (ci, logical) = after();
    let world = World {
        ci: &ci,
        logical: &logical,
        dispatches: &warm(),
        pinned: &[1],
    };
    expect("push-lands-first", &world, &[1, 3, 4], true, true)
}

/// No push since the warm: the cutoff stays at main's own run.
#[test]
fn a_warm_with_no_push_since_keeps_main_and_warm() -> TestResult {
    let ci = [run("10:00:00", "a", "success")];
    let world = World {
        ci: &ci,
        logical: &ci,
        dispatches: &warm(),
        pinned: &[1],
    };
    expect("no-push-since", &world, &[3, 4], true, true)
}

/// The bump lands (`c`): its push carries the nightly, so the warm set is
/// just main's set, pruned and budgeted as any other. A push that moved
/// Cargo.lock (`e`) moved every dependency key, so the bump can restore none
/// of the warm set: it goes at once too.
#[test]
fn the_bump_or_a_moved_lockfile_releases_the_warm_set() -> TestResult {
    for (case, sha) in [("bump-landed", "c"), ("lock-moved", "e")] {
        let ci = [
            run("12:00:00", sha, "success"),
            run("10:00:00", "a", "success"),
        ];
        let logical = [run("12:00:00", sha, "success")];
        let world = World {
            ci: &ci,
            logical: &logical,
            dispatches: &warm(),
            pinned: &[1],
        };
        expect(case, &world, &[1, 2, 3, 4], false, false)?;
    }
    Ok(())
}

/// A bump that never lands: three pushes without it free the budget.
#[test]
fn three_pushes_without_the_bump_expire_the_warm_set() -> TestResult {
    let ci = [
        run("14:00:00", "d", "failure"),
        run("13:00:00", "b", "success"),
        run("12:00:00", "b", "success"),
        run("10:00:00", "a", "success"),
    ];
    let logical = [run("14:00:00", "d", "failure")];
    let world = World {
        ci: &ci,
        logical: &logical,
        dispatches: &warm(),
        pinned: &[1],
    };
    expect("three-pushes", &world, &[1, 2, 3, 4, 5], true, false)
}

/// Only a finished warm whose nightly some job installed holds the cutoff: a
/// bare dispatch, a cancelled warm, a refused nightly (every `Pin Rust
/// nightly` red, nothing saved) and no dispatch at all prune as before.
#[test]
fn only_a_finished_warm_run_holds_the_cutoff() -> TestResult {
    let (ci, logical) = after();
    let bare = [dispatch(1, "11:00:00", "ci", "success")];
    let cancelled = [dispatch(
        1,
        "11:00:00",
        "warm nightly-2026-12-14",
        "cancelled",
    )];
    let refused = [dispatch(
        2,
        "11:00:00",
        "warm nightly-2026-13-01",
        "failure",
    )];
    for (case, dispatches) in [
        ("bare-dispatch", &bare[..]),
        ("cancelled-warm", &cancelled),
        ("refused-warm", &refused),
        ("no-dispatch", &[]),
    ] {
        let world = World {
            ci: &ci,
            logical: &logical,
            dispatches,
            pinned: &[1],
        };
        expect(case, &world, &[1, 2, 3, 4], false, false)?;
    }
    Ok(())
}

/// A refused dispatch after a real warm neither moves the cutoff past the
/// warm set nor stands in for it: the warm before it still holds.
#[test]
fn a_refused_dispatch_after_a_warm_keeps_the_warm() -> TestResult {
    let (ci, logical) = after();
    let dispatches = [
        dispatch(2, "11:30:00", "warm nightly-2026-13-01", "failure"),
        dispatch(1, "11:00:00", "warm nightly-2026-12-14", "failure"),
    ];
    let world = World {
        ci: &ci,
        logical: &logical,
        dispatches: &dispatches,
        pinned: &[1],
    };
    expect("refused-after-warm", &world, &[1, 3, 4], true, true)
}
