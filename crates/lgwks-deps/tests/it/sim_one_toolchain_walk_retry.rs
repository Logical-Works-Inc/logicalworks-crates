//! The one-toolchain walk of a job's cargo records, when a daemon deletes a directory under it.
//!
//! Source: queue run 51189968472. Kache deleted a temp dir between its listing and its opening,
//! `find` failed with `-ignore_readdir_race` given, and a green pull request left the queue. The
//! step now walks again, whole, over the roots that are still there, and the third failure stands.
//! Requirement proved: a walk that loses a root is walked again over what is left, reads each
//! record once however many walks it took, stops after three walks, and a record by another
//! compiler is named on the walk that finally succeeds.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::ci_two_speed::step_body;

/// What a journey returns.
type TestResult = Result<(), Box<dyn Error>>;

/// The release's compiler hash, and another's.
const RELEASE: &str = "11111111111111111111";
/// A foreign compiler's hash.
const OTHER: &str = "22222222222222222222";

/// A `cargo` that builds nothing: it writes the probe's record under `--target-dir`.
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

/// GNU `find` that fails the job roots' walk `FAKE_LOSSES` times, as a daemon that deleted a
/// directory between its listing and its opening makes it, after the records listed before the
/// loss are already printed. The first loss also removes `FAKE_RM`, so the next walk finds that
/// root gone. Every walk of the roots is counted.
const LOSING_FIND: &str = r#"#!/usr/bin/env bash
real="$(PATH="${PATH#*:}" command -v find)"
case " $* " in *"/ws "*) ;; *) exec "${real}" "$@" ;; esac
printf 'walk\n' >> "${STATE}/walks"
lost="$(cat "${STATE}/lost" 2>/dev/null || echo 0)"
if [ "${lost}" -lt "${FAKE_LOSSES}" ]; then
  echo "$((lost + 1))" > "${STATE}/lost"
  "${real}" "$@" 2>/dev/null
  if [ -n "${FAKE_RM:-}" ]; then rm -rf "${FAKE_RM}"; fi
  echo "find: '.tmpJFWs5y': No such file or directory" >&2
  exit 1
fi
exec "${real}" "$@"
"#;

/// The repository root.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A job's directories under one scratch root, with the build-start mark laid in 2001.
struct Job {
    /// The root.
    root: PathBuf,
}

/// What one run of the step did.
struct Walked {
    /// Whether it exited 0.
    passed: bool,
    /// What it printed.
    said: String,
    /// How many times the job roots were walked.
    walks: usize,
}

impl Job {
    /// A fresh job named for the case.
    fn new(case: &str) -> Result<Self, Box<dyn Error>> {
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-toolchain-walk-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        for dir in ["home", "ws", "runner", "tmp", "bin", "state"] {
            fs::create_dir_all(root.join(dir))?;
        }
        for (name, body) in [("cargo", FAKE_CARGO), ("find", LOSING_FIND)] {
            let path = root.join("bin").join(name);
            fs::write(&path, body)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        let start = root.join("runner/lgwks-build-start");
        fs::write(&start, "")?;
        let marked = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(1_000_000_000))
            .ok_or("a fixed instant fits the clock")?;
        fs::File::options()
            .write(true)
            .open(&start)?
            .set_modified(marked)?;
        Ok(Self { root })
    }

    /// Lays a cargo record that opens with the compiler hash `hash`.
    fn record(&self, rel: &str, hash: &str) -> TestResult {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().ok_or("a record has a directory")?)?;
        fs::write(
            path,
            format!(r#"{{"rustc":{hash},"features":"[]","target":1}}"#),
        )?;
        Ok(())
    }

    /// Runs the compiler step, its walk losing `losses` times and removing `remove` on the first.
    fn run(&self, losses: usize, remove: &str) -> Result<Walked, Box<dyn Error>> {
        let body = step_body(
            &fs::read_to_string(repo().join(".github/actions/one-toolchain/action.yml"))?,
            "Refuse a build by another compiler",
        )?;
        let at = |dir: &str| self.root.join(dir).display().to_string();
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH")?
        );
        let rm = if remove.is_empty() {
            String::new()
        } else {
            at(remove)
        };
        fs::write(self.root.join("state/walks"), "")?;
        fs::write(self.root.join("state/lost"), "0")?;
        let out = Command::new("bash")
            .arg("-c")
            .arg(body)
            .current_dir(self.root.join("ws"))
            .env_clear()
            .env("PATH", path)
            .env("START", self.root.join("runner/lgwks-build-start"))
            .env("HOME", at("home"))
            .env("GITHUB_WORKSPACE", at("ws"))
            .env("RUNNER_TEMP", at("runner"))
            .env("TMPDIR", at("tmp"))
            .env("FAKE_MARK", RELEASE)
            .env("STATE", at("state"))
            .env("FAKE_LOSSES", losses.to_string())
            .env("FAKE_RM", rm)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        Ok(Walked {
            passed: out.status.success(),
            said: String::from_utf8_lossy(&out.stdout).into_owned(),
            walks: fs::read_to_string(self.root.join("state/walks"))?
                .lines()
                .count(),
        })
    }
}

/// The count the step prints: `... names the release's rustc N: M checked`.
fn checked(said: &str) -> Result<usize, Box<dyn Error>> {
    let line = said
        .lines()
        .find(|row| row.starts_with("every cargo record since hosted-rust"))
        .ok_or_else(|| format!("the step did not finish its walk: {said}"))?;
    let (_, tail) = line.rsplit_once(": ").ok_or("no count on the line")?;
    let (count, _) = tail.split_once(' ').ok_or("no count word")?;
    Ok(count.parse()?)
}

/// Story: kache deletes the temp dir while the step walks it. The walk is repeated, and the
/// records it reads are the same ones however many walks it took (a walk that appended to the
/// last one's list would count each twice), minus the records of a root that is gone. The
/// third loss fails the job after exactly three walks, and says why.
#[test]
fn sim_a_repeated_walk_reads_each_record_once_and_stops_after_three() -> TestResult {
    let job = Job::new("count")?;
    job.record("ws/target/release/.fingerprint/a-1/lib-a.json", RELEASE)?;
    job.record(
        "ws/target/release/build/b/0123abcd/fingerprint/lib-b.json",
        RELEASE,
    )?;
    job.record(
        "home/scratch/target/debug/.fingerprint/x-1/lib-x.json",
        RELEASE,
    )?;
    job.record("tmp/cargo-build/debug/.fingerprint/y-1/lib-y.json", RELEASE)?;
    let steady = job.run(0, "")?;
    assert!(steady.passed, "{}", steady.said);
    assert_eq!(steady.walks, 1, "a walk that loses nothing is not repeated");
    let baseline = checked(&steady.said)?;
    assert!(
        baseline >= 4,
        "the four records and the probe's are read: {baseline}"
    );
    for losses in 1..=2 {
        let again = job.run(losses, "")?;
        assert!(again.passed, "{losses} losses: {}", again.said);
        assert_eq!(
            again.walks,
            losses.saturating_add(1),
            "{losses} losses are walked once more than they are lost"
        );
        assert_eq!(
            checked(&again.said)?,
            baseline,
            "{losses} losses: each record is read once, not once a walk"
        );
    }
    let gone = job.run(1, "tmp")?;
    assert!(
        gone.passed,
        "a root deleted mid-walk is not a failed job: {}",
        gone.said
    );
    assert_eq!(gone.walks, 2, "one loss is one more walk");
    assert_eq!(
        checked(&gone.said)?,
        baseline.saturating_sub(1),
        "the walk after it reads every record of the roots that are left, and none of the root that is gone"
    );
    for losses in [3, 9] {
        let dead = job.run(losses, "")?;
        assert!(!dead.passed, "{losses} losses: {}", dead.said);
        assert_eq!(
            dead.walks, 3,
            "{losses} losses: the third failure stands, with no fourth walk"
        );
        assert!(
            dead.said
                .contains("::error::cannot walk the job's roots for cargo records"),
            "the refusal says what failed: {}",
            dead.said
        );
        assert!(
            !dead.said.contains("every cargo record since hosted-rust"),
            "a failed walk is never reported as a pass: {}",
            dead.said
        );
    }
    fs::remove_dir_all(&job.root)?;
    Ok(())
}

/// Story: the walk that finally succeeds is the one that matters. A record by another compiler,
/// laid in each root, is named after one, two and no lost walk, and after a root vanished.
#[test]
fn sim_a_record_by_another_compiler_is_named_on_the_walk_that_succeeds() -> TestResult {
    for (losses, remove) in [(0, ""), (1, ""), (2, ""), (1, "tmp")] {
        for foreign in [
            "ws/target/debug/.fingerprint/c-3/lib-c.json",
            "home/scratch/target/debug/.fingerprint/c-3/lib-c.json",
            "runner/side/target/debug/.fingerprint/c-3/lib-c.json",
        ] {
            let job = Job::new("foreign")?;
            job.record("ws/target/release/.fingerprint/a-1/lib-a.json", RELEASE)?;
            job.record(foreign, OTHER)?;
            let walked = job.run(losses, remove)?;
            assert!(
                !walked.passed,
                "{losses} losses, {foreign}: another compiler passed: {}",
                walked.said
            );
            assert!(
                walked.said.contains("another compiler built it"),
                "{losses} losses, {foreign}: refused for the wrong reason: {}",
                walked.said
            );
            assert_eq!(
                walked.walks,
                losses.saturating_add(1),
                "{losses} losses, {foreign}"
            );
            fs::remove_dir_all(&job.root)?;
        }
    }
    Ok(())
}
