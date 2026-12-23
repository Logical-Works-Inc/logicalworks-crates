//! The compiler step's walk over a job's roots, while a daemon prunes them.
//!
//! Source: queue run 51189968472, where kache deleted a temp dir between its listing and its
//! opening and a green pull request left the queue; the step now walks again, whole, and the
//! third failure stands. The stories: a find that dies after printing half a list, a foreign
//! record only the second walk can see, a thousand walks that all lose, a root that is itself
//! deleted, so no second walk can ever open it. Requirement proved (INV-CI-TOOLCHAIN-1): a
//! walk that loses the race at most twice is read in full and judged on what it found alone;
//! the third loss fails the job by saying the walk failed, never by a half list; and no
//! more than three walks are made.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// The action that holds the step.
const ONE: &str = ".github/actions/one-toolchain/action.yml";

/// The step under test.
const STEP: &str = "Refuse a build by another compiler";

/// The hash of the release's compiler, as the probe records it.
const RELEASE: &str = "11111111111111111111";

/// The hash of another compiler.
const OTHER: &str = "22222222222222222222";

/// The build-start mark's instant, 2001-09-09, in seconds past the epoch.
const MARKED: u64 = 1_000_000_000;

/// The walks the step may make: the first and two more.
const WALKS: usize = 3;

/// A `cargo` that builds nothing: it writes the probe's record with the hash in `FAKE_MARK`.
const FAKE_CARGO: &str = r#"#!/usr/bin/env bash
set -eu
dir=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--target-dir" ]; then dir="$2"; fi
  shift
done
mkdir -p "${dir}/debug/.fingerprint/lgwks-rustc-probe-0"
printf '{"rustc":%s,"features":"[]"}' "${FAKE_MARK}" \
  > "${dir}/debug/.fingerprint/lgwks-rustc-probe-0/lib-lgwks_rustc_probe.json"
"#;

/// GNU `find` that loses the race on the job roots `FAKE_LOSSES` times. A lost walk prints
/// `FAKE_PHANTOM` first, as a find that dies mid-list does, and deletes `FAKE_VANISH`, as a
/// daemon that removes a whole root does; it counts each walk of the roots in `FAKE_CALLS`.
const LOSING_FIND: &str = r#"#!/usr/bin/env bash
real="$(PATH="${PATH#*:}" command -v find)"
case " $* " in *"/ws "*) ;; *) exec "${real}" "$@" ;; esac
echo walk >> "${FAKE_CALLS}"
walks=$(( $(wc -l < "${FAKE_CALLS}") ))
if [ "${walks}" -le "${FAKE_LOSSES}" ]; then
  if [ -n "${FAKE_PHANTOM:-}" ]; then printf '%s\0' "${FAKE_PHANTOM}"; fi
  if [ -n "${FAKE_VANISH:-}" ]; then rm -rf "${FAKE_VANISH}"; fi
  echo "find: '.tmpJFWs5y': No such file or directory" >&2
  exit 1
fi
exec "${real}" "$@"
"#;

/// A job's directories under one scratch root, with the build-start mark laid in 2001.
struct Rig {
    /// The scratch root.
    root: PathBuf,
}

/// What a run of the step said.
struct Said {
    /// Whether the step exited 0.
    passed: bool,
    /// What it printed on stdout.
    out: String,
    /// How many times the roots were walked.
    walks: usize,
}

/// The text of the record cargo writes for a unit built by compiler `hash`.
fn record(hash: &str) -> String {
    format!(r#"{{"rustc":{hash},"features":"[]","target":1}}"#)
}

impl Rig {
    /// A fresh rig named `case`, with a fake `cargo` and `find` and the mark.
    fn new(case: &str) -> Result<Self, Failure> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("walk-races-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        for dir in ["home", "ws", "runner", "tmp", "bin"] {
            fs::create_dir_all(root.join(dir))?;
        }
        for (name, text) in [("cargo", FAKE_CARGO), ("find", LOSING_FIND)] {
            let path = root.join("bin").join(name);
            fs::write(&path, text)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        let mark = root.join("runner/lgwks-build-start");
        fs::write(&mark, "")?;
        let marked = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(MARKED))
            .ok_or("the mark's instant fits the clock")?;
        fs::File::options()
            .write(true)
            .open(&mark)?
            .set_modified(marked)?;
        Ok(Self { root })
    }

    /// Writes the record of a unit built by `hash` under the workspace.
    fn lay(&self, unit: &str, hash: &str) -> Result<(), Failure> {
        let path = self.root.join(format!(
            "ws/target/release/.fingerprint/{unit}/lib-{unit}.json"
        ));
        fs::create_dir_all(path.parent().ok_or("a record has a directory")?)?;
        fs::write(path, record(hash))?;
        Ok(())
    }

    /// Runs the step with `losses` walks lost and the extra environment `extra`.
    fn run(&self, losses: usize, extra: &[(&str, &str)]) -> Result<Said, Failure> {
        let body = step_body(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(ONE),
            )?,
            STEP,
        )?;
        let at = |dir: &str| self.root.join(dir).display().to_string();
        let calls = self.root.join("calls");
        let out = Command::new("bash")
            .arg("-c")
            .arg(body)
            .current_dir(self.root.join("ws"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", at("bin")))
            .env("START", self.root.join("runner/lgwks-build-start"))
            .env("HOME", at("home"))
            .env("GITHUB_WORKSPACE", at("ws"))
            .env("RUNNER_TEMP", at("runner"))
            .env("TMPDIR", at("tmp"))
            .env("FAKE_MARK", RELEASE)
            .env("FAKE_CALLS", &calls)
            .env("FAKE_LOSSES", losses.to_string())
            .envs(extra.iter().copied())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        let walks = match fs::read_to_string(&calls) {
            Ok(text) => text.lines().count(),
            Err(_) => 0,
        };
        Ok(Said {
            passed: out.status.success(),
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            walks,
        })
    }
}

#[test]
fn sim_a_walk_that_loses_the_race_is_judged_by_the_walk_that_finishes() -> Result<(), Failure> {
    // kache removes a dir mid-walk; the find dies after printing half a list; a foreign
    // record is visible only to the walk that finishes: the answer is that walk's alone.
    replay_sweep("walk-races", 72, |rng: &mut Rng, trace: &mut Trace| {
        let losses = usize::try_from(rng.below(6))?;
        let foreign = rng.coin();
        let phantom = rng.coin();
        let rig = Rig::new("family")?;
        rig.lay("a-1", RELEASE)?;
        if foreign {
            rig.lay("b-2", OTHER)?;
        }
        let ghost = rig
            .root
            .join("ws/target/debug/.fingerprint/ghost-0/lib-ghost.json");
        let ghost = ghost.display().to_string();
        let extra: Vec<(&str, &str)> = if phantom {
            vec![("FAKE_PHANTOM", ghost.as_str())]
        } else {
            Vec::new()
        };
        let said = rig.run(losses, &extra)?;
        fs::remove_dir_all(&rig.root)?;
        let walked = losses.saturating_add(1).min(WALKS);
        let outcome = (losses < WALKS, foreign);
        trace.record_number("losses", losses);
        trace.record_number("walks", said.walks);
        trace.record_number("passed", u64::from(said.passed));
        if said.walks != walked {
            return refuse(format!(
                "{losses} lost walks: the roots were walked {} times, not {walked}",
                said.walks
            ));
        }
        let (expected, cause) = match outcome {
            (true, false) => (true, ""),
            (true, true) => (false, "another compiler built it"),
            (false, _) => (false, "::error::cannot walk the job's roots"),
        };
        if said.passed != expected || !said.out.contains(cause) {
            return refuse(format!(
                "{losses} lost walks, foreign {foreign}, phantom {phantom}: passed {}, said {:?}",
                said.passed, said.out
            ));
        }
        Ok(())
    })
}

#[test]
fn a_root_a_daemon_removes_whole_is_not_a_failed_walk() -> Result<(), Failure> {
    // The temp root is deleted between the roots being listed and the first walk opening
    // them: the records in it went with it, so a second walk that skips it must pass.
    let rig = Rig::new("vanished-root")?;
    rig.lay("a-1", RELEASE)?;
    let vanish = rig.root.join("tmp").display().to_string();
    let said = rig.run(1, &[("FAKE_VANISH", vanish.as_str())])?;
    fs::remove_dir_all(&rig.root)?;
    if !said.passed || said.walks > WALKS {
        return refuse(format!(
            "after {} walks the step {}: {:?}",
            said.walks,
            if said.passed { "passed" } else { "failed" },
            said.out
        ));
    }
    Ok(())
}
