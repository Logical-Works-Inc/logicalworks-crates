//! A release job builds on the release alone, proved from what cargo recorded,
//! not from the commands a step spelled. Every review round of #1365 found one
//! more spelling that ran a second toolchain past the lexical rules: a value
//! passed from another job, a script that runs a `crates` file, a blob piped to
//! bash. Each one still leaves cargo's record of the unit it built, and that
//! record opens with a hash of the `rustc` that built it.
//!
//! Requirement proved: one-toolchain's compiler step fails a job when a record
//! newer than hosted-rust's build-start mark names another compiler, under the
//! workspace, `HOME`, the temp dirs or a moved target or build dir, in either
//! of cargo's layouts; it passes the release's records and stale ones laid
//! before the mark, and fails closed on a missing mark, a probe that would not
//! build or left no record, and a record that names no compiler.

use std::error::Error;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::ci_two_speed::step_body;

type TestResult = Result<(), Box<dyn Error>>;

const ONE: &str = ".github/actions/one-toolchain/action.yml";
const HOSTED: &str = ".github/actions/hosted-rust/action.yml";
const STEP: &str = "Refuse a build by another compiler";
const MARK_STEP: &str = "- name: Mark where the job's own builds start";
const RELEASE: &str = "11111111111111111111";
const OTHER: &str = "22222222222222222222";
/// The build-start mark's instant, 2001-09-09, in seconds past the epoch.
const MARKED: u64 = 1_000_000_000;
/// A cache's record, laid before the mark.
const STALE: u64 = 900_000_000;

/// A `cargo` that builds nothing: it writes the probe's record with the hash in
/// `FAKE_MARK` under `--target-dir`, or fails, or leaves no record.
const FAKE_CARGO: &str = r#"#!/usr/bin/env bash
set -eu
dir=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--target-dir" ]; then dir="$2"; fi
  shift
done
if [ -n "${FAKE_FAIL:-}" ]; then exit 101; fi
if [ -n "${FAKE_NONE:-}" ]; then exit 0; fi
mkdir -p "${dir}/debug/.fingerprint/lgwks-rustc-probe-0"
printf '{"rustc":%s,"features":"[]"}' "${FAKE_MARK}" \
  > "${dir}/debug/.fingerprint/lgwks-rustc-probe-0/lib-lgwks_rustc_probe.json"
"#;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// A job's directories under one scratch root, with the build-start mark laid at a
/// fixed instant in 2001, so a record the test writes is newer on any clock.
struct Job {
    root: PathBuf,
}

impl Job {
    fn new(case: &str) -> Result<Self, Box<dyn Error>> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-one-toolchain-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        for dir in ["home", "ws", "runner", "tmp", "elsewhere", "bin"] {
            fs::create_dir_all(root.join(dir))?;
        }
        let cargo = root.join("bin/cargo");
        fs::write(&cargo, FAKE_CARGO)?;
        fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755))?;
        let job = Self { root };
        fs::write(job.start(), "")?;
        aged(&job.start(), MARKED)?;
        Ok(job)
    }

    fn start(&self) -> PathBuf {
        self.root.join("runner/lgwks-build-start")
    }

    /// Writes a cargo record at `rel` that opens with `text`, and returns its path.
    fn print(&self, rel: &str, text: &str) -> Result<PathBuf, Box<dyn Error>> {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().ok_or("a record has a directory")?)?;
        fs::write(&path, text)?;
        Ok(path)
    }

    /// Runs the compiler step with the job's directories and `extra`, and returns
    /// whether it exited 0.
    fn run(&self, extra: &[(&str, &str)]) -> Result<bool, Box<dyn Error>> {
        Ok(self.said(extra)?.0)
    }

    /// Runs the compiler step as `run` does, and returns whether it exited 0 and
    /// what it printed on stdout.
    fn said(&self, extra: &[(&str, &str)]) -> Result<(bool, String), Box<dyn Error>> {
        let body = step_body(&read(ONE)?, STEP)?;
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH")?
        );
        let at = |dir: &str| self.root.join(dir).display().to_string();
        let mut shell = Command::new("bash");
        shell
            .arg("-c")
            .arg(body)
            .current_dir(self.root.join("ws"))
            .env_clear()
            .env("PATH", path)
            .env("START", self.start())
            .env("HOME", at("home"))
            .env("GITHUB_WORKSPACE", at("ws"))
            .env("RUNNER_TEMP", at("runner"))
            .env("TMPDIR", at("tmp"))
            .env("FAKE_MARK", RELEASE);
        let out = shell
            .envs(extra.iter().copied())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ))
    }
}

/// Sets `path`'s modified time to `seconds` past the epoch, a fixed instant long
/// before any file the test writes, so no clock is read.
fn aged(path: &Path, seconds: u64) -> TestResult {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(instant(seconds)?)?;
    Ok(())
}

fn instant(seconds: u64) -> Result<SystemTime, Box<dyn Error>> {
    Ok(SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or("a fixed instant fits the clock")?)
}

fn record(hash: &str) -> String {
    format!(r#"{{"rustc":{hash},"features":"[]","target":1}}"#)
}

#[test]
fn records_by_the_release_pass_and_one_by_another_compiler_fails() -> TestResult {
    let job = Job::new("release-and-other")?;
    job.print(
        "ws/target/release/.fingerprint/a-1/lib-a.json",
        &record(RELEASE),
    )?;
    job.print(
        "ws/target/release/.fingerprint/b-2/bin-b.json",
        &record(RELEASE),
    )?;
    assert!(job.run(&[])?, "records by the release must pass");
    job.print(
        "ws/target/release/.fingerprint/c-3/lib-c.json",
        &record(OTHER),
    )?;
    assert!(
        !job.run(&[])?,
        "a record by another compiler must fail the job"
    );
    Ok(())
}

#[test]
fn a_foreign_record_laid_before_the_mark_is_not_the_jobs_build() -> TestResult {
    let job = Job::new("stale")?;
    let stale = job.print(
        "ws/target/debug/.fingerprint/old-1/lib-old.json",
        &record(OTHER),
    )?;
    aged(&stale, STALE)?;
    assert!(
        job.run(&[])?,
        "a record older than the mark came from a cache"
    );
    Ok(())
}

#[test]
fn every_root_and_both_layouts_are_read() -> TestResult {
    let cases = [
        (
            "home",
            "home/scratch/target/debug/.fingerprint/x-1/lib-x.json",
        ),
        (
            "temp",
            "runner/side/target/debug/.fingerprint/x-1/lib-x.json",
        ),
        (
            "tmpdir",
            "tmp/cargo-build/debug/.fingerprint/x-1/lib-x.json",
        ),
        (
            "new-layout",
            "ws/target/debug/build/x/0123abcd/fingerprint/lib-x.json",
        ),
        (
            "build-script",
            "ws/target/debug/.fingerprint/x-1/run-build-script-build-script-build.json",
        ),
    ];
    for (case, rel) in cases {
        let job = Job::new(&format!("root-{case}"))?;
        job.print(rel, &record(OTHER))?;
        assert!(
            !job.run(&[])?,
            "a foreign record at {rel} must fail the job"
        );
    }
    Ok(())
}

#[test]
fn a_moved_target_or_build_dir_is_read() -> TestResult {
    let job = Job::new("moved")?;
    let elsewhere = job.root.join("elsewhere").display().to_string();
    job.print(
        "elsewhere/release/.fingerprint/x-1/lib-x.json",
        &record(OTHER),
    )?;
    assert!(
        job.run(&[])?,
        "the dir lies outside every root until a variable names it (#1377 lists the gap)"
    );
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
        assert!(
            !job.run(&[(name, &elsewhere)])?,
            "{name} moved the build: it must be read"
        );
    }
    let templated = format!("{elsewhere}/{{workspace-path-hash}}");
    assert!(
        !job.run(&[("CARGO_BUILD_BUILD_DIR", &templated)])?,
        "a build dir is read up to its first template"
    );
    Ok(())
}

#[test]
fn a_record_that_names_no_compiler_or_points_away_fails_closed() -> TestResult {
    let texts = [
        "",
        "{}",
        r#"{"features":"[]","rustc":1}"#,
        r#"{"rustc":"1"}"#,
        r#"{"rustc":}"#,
    ];
    for (n, text) in texts.iter().enumerate() {
        let job = Job::new(&format!("no-compiler-{n}"))?;
        job.print("ws/target/debug/.fingerprint/x-1/lib-x.json", text)?;
        assert!(
            !job.run(&[])?,
            "a record opening {text:?} must fail the job"
        );
    }
    let job = Job::new("link")?;
    let foreign = job.print("elsewhere/lib-x.json", &record(OTHER))?;
    let link = job.root.join("ws/target/debug/.fingerprint/x-1/lib-x.json");
    fs::create_dir_all(link.parent().ok_or("a record has a directory")?)?;
    symlink(&foreign, &link)?;
    assert!(
        !job.run(&[])?,
        "a record linked to a foreign one must fail the job"
    );
    let job = Job::new("dangling")?;
    let link = job.root.join("ws/target/debug/.fingerprint/x-1/lib-x.json");
    fs::create_dir_all(link.parent().ok_or("a record has a directory")?)?;
    symlink(job.root.join("gone.json"), &link)?;
    assert!(
        !job.run(&[])?,
        "a record that cannot be read must fail the job"
    );
    Ok(())
}

#[test]
fn the_step_fails_closed_without_its_mark_or_probe() -> TestResult {
    let job = Job::new("no-start")?;
    fs::remove_file(job.start())?;
    assert!(!job.run(&[])?, "no build-start mark must fail the job");
    let job = Job::new("probe-fails")?;
    assert!(
        !job.run(&[("FAKE_FAIL", "1")])?,
        "a probe cargo could not build must fail"
    );
    let job = Job::new("probe-silent")?;
    assert!(
        !job.run(&[("FAKE_NONE", "1")])?,
        "a probe with no record must fail"
    );
    let job = Job::new("probe-blank")?;
    assert!(
        !job.run(&[("FAKE_MARK", "")])?,
        "a probe record with no hash must fail"
    );
    Ok(())
}

#[test]
fn a_json_outside_cargos_layouts_is_not_a_record() -> TestResult {
    let job = Job::new("not-cargo")?;
    job.print("home/app/fingerprint/user.json", "not a cargo record")?;
    job.print("ws/docs/fingerprint/lib-x.json", &record(OTHER))?;
    assert!(job.run(&[])?, "only cargo's two record layouts are read");
    Ok(())
}

#[test]
fn a_root_that_is_a_symlink_is_walked() -> TestResult {
    let job = Job::new("linked-root")?;
    job.print(
        "elsewhere/cargo-build/debug/.fingerprint/x-1/lib-x.json",
        &record(OTHER),
    )?;
    let linked = job.root.join("linked-tmp");
    symlink(job.root.join("elsewhere"), &linked)?;
    let tmpdir = linked.display().to_string();
    assert!(
        !job.run(&[("TMPDIR", &tmpdir)])?,
        "a TMPDIR that links to another dir must be walked"
    );
    Ok(())
}

/// GNU `find` over a tree a daemon prunes as it walks: an entry gone before find
/// reads it fails the walk unless `-ignore_readdir_race` is given (`FAKE_RACE`),
/// or the walk fails for a cause no option forgives (`FAKE_BROKEN`).
const RACING_FIND: &str = r#"#!/usr/bin/env bash
real="$(PATH="${PATH#*:}" command -v find)"
forgiven=""
for arg in "$@"; do
  if [ "${arg}" = "-ignore_readdir_race" ]; then forgiven=1; fi
done
"${real}" "$@" || exit "$?"
if [ -n "${FAKE_RACE:-}" ] && [ -z "${forgiven}" ]; then
  echo "find: '.tmpzZgBuM': No such file or directory" >&2
  exit 1
fi
if [ -n "${FAKE_BROKEN:-}" ]; then exit 1; fi
"#;

#[test]
fn a_temp_dir_a_daemon_deletes_mid_walk_does_not_fail_the_job() -> TestResult {
    let job = Job::new("racing-walk")?;
    let find = job.root.join("bin/find");
    fs::write(&find, RACING_FIND)?;
    fs::set_permissions(&find, fs::Permissions::from_mode(0o755))?;
    job.print(
        "ws/target/release/.fingerprint/a-1/lib-a.json",
        &record(RELEASE),
    )?;
    assert!(
        job.run(&[("FAKE_RACE", "1")])?,
        "an entry kache deleted during the walk is not a failed walk"
    );
    let (passed, said) = job.said(&[("FAKE_BROKEN", "1")])?;
    assert!(!passed, "a walk that fails must fail the job");
    assert!(
        said.contains("::error::cannot walk"),
        "a failed walk must say so, not exit silently: {said}"
    );
    Ok(())
}

/// GNU `find` that loses the race on the job roots `FAKE_LOSSES` times: a dir listed
/// and deleted before it is opened fails the walk whatever option is given.
const LOSING_FIND: &str = r#"#!/usr/bin/env bash
real="$(PATH="${PATH#*:}" command -v find)"
case " $* " in *"/ws "*) ;; *) exec "${real}" "$@" ;; esac
lost="$(cat "${TMPDIR}/lost" 2>/dev/null || echo 0)"
if [ "${lost}" -lt "${FAKE_LOSSES}" ]; then
  echo "$((lost + 1))" > "${TMPDIR}/lost"
  echo "find: '.tmpJFWs5y': No such file or directory" >&2
  exit 1
fi
exec "${real}" "$@"
"#;

/// Source: queue run 51189968472. Kache deleted a temp dir between its listing and
/// its opening, find failed with `-ignore_readdir_race` given, and a green pull request
/// left the queue. Requirement proved: a walk that loses the race twice is walked
/// again and still reads every record, so another compiler is named; the third loss
/// fails the job.
#[test]
fn a_walk_that_loses_the_race_is_walked_again_and_reads_every_record() -> TestResult {
    for (losses, hash, refused) in [
        ("0", RELEASE, None),
        ("2", RELEASE, None),
        ("2", OTHER, Some("another compiler built it")),
        ("3", RELEASE, Some("::error::cannot walk the job's roots")),
    ] {
        let job = Job::new(&format!("lost-walk-{losses}-{hash}"))?;
        let find = job.root.join("bin/find");
        fs::write(&find, LOSING_FIND)?;
        fs::set_permissions(&find, fs::Permissions::from_mode(0o755))?;
        job.print(
            "ws/target/release/.fingerprint/a-1/lib-a.json",
            &record(hash),
        )?;
        let (passed, said) = job.said(&[("FAKE_LOSSES", losses)])?;
        assert_eq!(passed, refused.is_none(), "{losses} losses, {hash}: {said}");
        if let Some(cause) = refused {
            assert!(said.contains(cause), "{losses} losses, {hash}: {said}");
        }
    }
    Ok(())
}

/// Runs hosted-rust's mark step with `RUNNER_TEMP` at `runner`.
fn mark(runner: &Path) -> Result<bool, Box<dyn Error>> {
    let hosted = read(HOSTED)?;
    let name = MARK_STEP.trim_start_matches("- name: ");
    Ok(Command::new("bash")
        .arg("-c")
        .arg(step_body(&hosted, name)?)
        .env_clear()
        .env("PATH", std::env::var("PATH")?)
        .env("RUNNER_TEMP", runner)
        .stdin(Stdio::null())
        .status()?
        .success())
}

#[test]
fn hosted_rust_marks_the_start_last_and_keeps_the_first_mark() -> TestResult {
    let hosted = read(HOSTED)?;
    let last = hosted
        .lines()
        .rfind(|line| line.trim_start().starts_with("- name:"))
        .ok_or("hosted-rust has no step")?;
    assert_eq!(
        last.trim(),
        MARK_STEP,
        "the mark must follow every restore and lay"
    );
    let tail = hosted
        .split(MARK_STEP)
        .nth(1)
        .ok_or("hosted-rust has no mark step")?;
    assert!(!tail.contains("if:"), "the mark must run in every job");
    assert!(read(ONE)?.contains("START: ${{ runner.temp }}/lgwks-build-start"));
    let job = Job::new("mark")?;
    fs::remove_file(job.start())?;
    let runner = job.root.join("runner");
    assert!(mark(&runner)?, "the mark step must pass");
    assert!(job.start().is_file(), "the mark step must lay the mark");
    aged(&job.start(), MARKED)?;
    assert!(mark(&runner)?, "a second mark step must pass");
    assert_eq!(
        fs::metadata(job.start())?.modified()?,
        instant(MARKED)?,
        "a second hosted-rust must keep the first mark, or a build between them hides"
    );
    Ok(())
}
