//! A toolchain bump queues warm. The dependency cache is keyed by the compiler
//! and by `rust-toolchain.toml`, and only `main` saves it, so a bump's merge
//! queue restored nothing and compiled every job cold.
//!
//! Source: #1365, merge-queue runs 50282629924 to 50296485574. With kache at a
//! 96.7% hit rate the run still took 337 to 372 s against the 330 s limit; the
//! docs.rs row took 309 s where a warm one takes 71 s. Requirement proved: a
//! `main` run dispatched with `toolchain` rewrites the channel exactly as the
//! bump does, before any cache key is taken, so it saves the bump's own
//! keys; a value that is not a dated nightly changes nothing; a warm run moves
//! the nightly jobs to the warmed nightly and leaves a release job on stable.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;

type TestResult = Result<(), Box<dyn Error>>;

const WARM: &str = ".github/actions/warm-toolchain/action.yml";
const WARM_STEP: &str = "Take the toolchain a warm run names";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// The text of `rust-toolchain.toml` with its channel set to `channel`, as a
/// Dependabot bump writes it: the quoted value changes and nothing else.
fn bumped(text: &str, channel: &str) -> Result<String, Box<dyn Error>> {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("channel"))
        .ok_or("rust-toolchain.toml names no channel")?;
    Ok(text.replacen(line, &format!("channel = \"{channel}\""), 1))
}

fn scratch(case: &str) -> Result<PathBuf, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-toolchain-warm-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    Ok(root)
}

/// Runs `body` under bash in `root` with `env` and the test's `PATH` alone.
fn bash(root: &Path, body: &str, env: &[(&str, &str)]) -> Result<bool, Box<dyn Error>> {
    let mut shell = Command::new("bash");
    shell.arg("-c").arg(body).current_dir(root).env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        shell.env("PATH", path);
    }
    Ok(shell
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

/// Runs the warm step on the committed `rust-toolchain.toml` with `asked`, and
/// returns whether it exited 0, the file it left and the outputs it wrote.
fn warm(case: &str, asked: &str) -> Result<(bool, String, String), Box<dyn Error>> {
    let root = scratch(case)?;
    fs::write(
        root.join("rust-toolchain.toml"),
        read("rust-toolchain.toml")?,
    )?;
    let out = root.join("out");
    fs::write(&out, "")?;
    let out_path = out.display().to_string();
    let body = step_body(&read(WARM)?, WARM_STEP)?;
    let ok = bash(
        &root,
        &body,
        &[("WARM", asked), ("GITHUB_OUTPUT", &out_path)],
    )?;
    Ok((
        ok,
        fs::read_to_string(root.join("rust-toolchain.toml"))?,
        fs::read_to_string(&out)?,
    ))
}

#[test]
fn a_warm_run_rewrites_the_channel_to_the_bump_byte_for_byte() -> TestResult {
    let committed = read("rust-toolchain.toml")?;
    for channel in [
        "nightly-2026-12-14",
        "nightly-2027-01-31",
        "nightly-2099-12-31",
    ] {
        let (ok, left, outputs) = warm(channel, channel)?;
        assert!(ok, "{channel}: the warm step exits 0");
        assert_eq!(
            left,
            bumped(&committed, channel)?,
            "{channel}: the file is the bump's, byte for byte"
        );
        assert_eq!(
            outputs,
            format!("toolchain={channel}\n"),
            "{channel}: hosted-rust learns the nightly it warms"
        );
    }
    Ok(())
}

#[test]
fn a_run_that_names_no_toolchain_leaves_the_file_alone() -> TestResult {
    let (ok, left, outputs) = warm("empty", "")?;
    assert!(ok, "a run with no toolchain passes");
    assert_eq!(left, read("rust-toolchain.toml")?);
    assert_eq!(outputs, "", "a run that warms nothing names no toolchain");
    Ok(())
}

#[test]
fn a_value_that_is_not_a_dated_nightly_changes_nothing_and_fails() -> TestResult {
    let committed = read("rust-toolchain.toml")?;
    let hostile = [
        "stable",
        "nightly",
        "beta-2026-12-14",
        "1.100.1",
        "nightly-2026-1-14",
        "nightly-2026-12-1",
        "nightly-26-12-14",
        "nightly-2026-12-14 ",
        " nightly-2026-12-14",
        "nightly-2026-12-14\n[toolchain]\nchannel = \"stable\"",
        "nightly-2026-12-14\"\ncomponents = []",
        "nightly-2026-12-14/../../x",
        "nightly-$(touch pwned)",
        "nightly-2026-12-14;touch pwned",
        "nightly-2026-12-14&touch pwned",
        "nightly-2026-12-14\\",
        "nightly-2026-12-14|x",
        "NIGHTLY-2026-12-14",
        "nightly-2026-12-14-x",
        "nightly-２０２６-12-14",
    ];
    for (case, asked) in hostile.iter().enumerate() {
        let (ok, left, outputs) = warm(&format!("hostile-{case}"), asked)?;
        assert!(!ok, "{asked:?}: the warm step refuses it");
        assert_eq!(left, committed, "{asked:?}: the file is untouched");
        assert_eq!(outputs, "", "{asked:?}: no toolchain reaches hosted-rust");
        let ran_in = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ci-toolchain-warm-hostile-{case}"));
        assert!(
            !ran_in.join("pwned").exists() && !repo().join("pwned").exists(),
            "{asked:?}: nothing in the value ran"
        );
    }
    Ok(())
}

/// The warm step reads its value from the dispatch input alone, and only on a
/// manual run, so no push, pull request or queue run ever rewrites the file.
#[test]
fn only_a_dispatched_run_can_warm() -> TestResult {
    let action = read(WARM)?;
    assert!(
        action.contains(
            "if: github.event_name == 'workflow_dispatch' && github.event.inputs.toolchain != '' \
             && github.ref == 'refs/heads/main'"
        ),
        "the step runs on a dispatch on main that names a toolchain alone"
    );
    assert!(action.contains("WARM: ${{ github.event.inputs.toolchain }}"));
    let ci = read(".github/workflows/ci.yml")?;
    let dispatch = ci
        .split("  workflow_dispatch:")
        .nth(1)
        .ok_or("ci.yml has no workflow_dispatch trigger")?;
    assert!(
        dispatch
            .lines()
            .take(12)
            .any(|line| line.trim() == "toolchain:"),
        "ci.yml's dispatch takes a `toolchain` input"
    );
    Ok(())
}

/// Every key a job restores by is taken after the warm step: it is the first
/// step of `hosted-rust`. The image tag is the Dockerfile's hash, which a warm
/// leaves alone, so the `changes` job never warms.
#[test]
fn the_warm_step_runs_before_every_key() -> TestResult {
    let uses = "uses: ./.github/actions/warm-toolchain";
    let action = read(".github/actions/hosted-rust/action.yml")?;
    let steps = action
        .split("  steps:")
        .nth(1)
        .ok_or("hosted-rust has no steps")?;
    let first = steps
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("- "))
        .ok_or("hosted-rust has no first step")?;
    let after = steps
        .split(first)
        .nth(1)
        .ok_or("the first step has no body")?;
    let first_body: String = after
        .lines()
        .take_while(|line| !line.trim().starts_with("- "))
        .collect();
    assert!(
        first.contains(uses) || first_body.contains(uses),
        "the warm step is hosted-rust's first: {first}"
    );
    let ci = read(".github/workflows/ci.yml")?;
    assert_eq!(
        ci.matches(uses).count(),
        0,
        "ci.yml warms only through hosted-rust"
    );
    Ok(())
}

/// A warm run moves every nightly job to the nightly it warms, so the job
/// installs and keys by the bump's compiler; a release job keeps its stable,
/// and a run that warms nothing keeps what the job asked for.
#[test]
fn a_warm_run_moves_the_nightly_jobs_and_leaves_the_release_on_stable() -> TestResult {
    let body = step_body(
        &read(".github/actions/hosted-rust/action.yml")?,
        "Resolve the toolchain",
    )?;
    let cases = [
        (
            "nightly-2026-11-12",
            "nightly-2026-12-14",
            "nightly-2026-12-14",
        ),
        ("nightly-2026-11-12", "", "nightly-2026-11-12"),
        ("1.100.1", "nightly-2026-12-14", "1.100.1"),
        ("1.100.1", "", "1.100.1"),
        ("stable", "nightly-2026-12-14", "stable"),
    ];
    for (case, &(asked, warmed, want)) in cases.iter().enumerate() {
        let root = scratch(&format!("pin-{case}"))?;
        let out = root.join("out");
        let out_path = out.display().to_string();
        let ok = bash(
            &root,
            &body,
            &[
                ("ASKED", asked),
                ("WARM", warmed),
                ("GITHUB_OUTPUT", &out_path),
            ],
        )?;
        assert!(ok, "{asked} warmed by {warmed:?}: the step exits 0");
        assert_eq!(
            fs::read_to_string(&out)?,
            format!("toolchain={want}\n"),
            "{asked} warmed by {warmed:?}"
        );
    }
    Ok(())
}

/// A warm run whose nightly fails to build the unbumped tree (a deny lint that
/// fires under it, a moved API) has compiled part of the dependency build. Saved,
/// that part is an exact hit for the bump's own key, so the bump never falls back
/// to main's whole build and rust-cache never saves over it until Cargo.lock
/// moves. So a warm run saves only a build that passed, or one ci-local vouches
/// for (`cache_grant`); any other run keeps saving its partial build, which the
/// next main push replaces.
#[test]
fn a_warm_run_that_fails_saves_no_dependency_build() -> TestResult {
    let action = read(".github/actions/hosted-rust/action.yml")?;
    let step: Vec<&str> = action
        .lines()
        .skip_while(|line| line.trim() != "- name: Cache the registry and the dependency build")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with("- "))
        .collect();
    let saves: Vec<&str> = step
        .iter()
        .map(|line| line.trim())
        .filter(|line| line.starts_with("cache-on-failure:"))
        .collect();
    assert_eq!(
        saves,
        ["cache-on-failure: ${{ steps.warm.outputs.toolchain == '' }}"],
        "the rust-cache step saves a failed build only when the run warms nothing"
    );
    Ok(())
}

/// cache-budget.yml keeps a warm set by its run's title, `warm <nightly>`;
/// a run that names no toolchain gets an empty name, so GitHub keeps its own.
#[test]
fn a_warm_run_carries_the_name_the_pruner_reads() -> TestResult {
    let ci = read(".github/workflows/ci.yml")?;
    assert!(
        ci.contains(
            "\nrun-name: ${{ inputs.toolchain && format('warm {0}', inputs.toolchain) || '' }}\n"
        ),
        "ci.yml names a warm run `warm <nightly>`"
    );
    let budget = read(".github/workflows/cache-budget.yml")?;
    assert!(
        budget.contains(
            r#"select(.display_title | test("\\Awarm nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}\\z"))"#
        ),
        "cache-budget.yml finds the warm run by that name"
    );
    // The pruner counts a warm as installed by a step named `Pin Rust nightly`
    // that passed; a rename would stop every warm set from being kept.
    assert!(
        budget.contains(r#"select(.name == "Pin Rust nightly" and .conclusion == "success")"#)
            && ci.contains(
                "\n      - name: Pin Rust nightly\n        uses: ./.github/actions/hosted-rust\n"
            ),
        "the pruner reads the name ci.yml gives its hosted-rust step"
    );
    Ok(())
}
