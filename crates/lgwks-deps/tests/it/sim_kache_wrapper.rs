//! The `Set up kache as the compiler wrapper` step of the hosted-rust action,
//! run under bash with the environment a runner gives it.
//!
//! Source: the kache 2.3.1 bump, whose point is that the merge queue writes the
//! shared store (`KACHE_GITHUB_WRITES=merge_group`) while a pull request only
//! reads it (ADR 0103). Under 2.3.0 the queue uploaded "0 B". Requirement
//! proved: in every event and slice the step sets one coherent environment for
//! kache, exactly one writer per build and none for a pull request; the token
//! reaches the environment file and nowhere a log can see it; a job restored
//! from a build kache did not compile turns kache off and touches nothing; and
//! a retried step says the same thing twice.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::kache_world::{action_text, scratch_dir};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// The step under test.
const STEP: &str = "Set up kache as the compiler wrapper";

/// Seeds per sweep.
const SEEDS: u64 = 96;

/// Content the environment file held before the step.
const EARLIER: &str = "EARLIER_STEP=kept\n";

/// What one run of the step needs.
struct Job<'text> {
    /// Scratch directory name.
    label: &'text str,
    /// `GITHUB_EVENT_NAME`.
    event: &'text str,
    /// `RUNNER_OS`.
    os: &'text str,
    /// The matrix partition, when the job has one.
    partition: Option<&'text str>,
    /// `EXACT`, the rust-cache hit output.
    exact: &'text str,
    /// `BASE`, the matched key of the base build.
    base: &'text str,
    /// `GITHUB_ACTOR`.
    actor: &'text str,
    /// The job token.
    token: &'text str,
    /// How many times the runner runs the step.
    runs: u32,
}

/// What the step left behind.
struct Left {
    /// Whether every run exited zero.
    succeeded: bool,
    /// Everything the step printed.
    printed: String,
    /// The environment file afterwards.
    env_file: String,
    /// The kache config, when the step wrote one.
    config: Option<String>,
    /// The runner's temp directory.
    temp: PathBuf,
}

/// Runs the step `job.runs` times in one runner.
fn run_step(job: &Job<'_>) -> Result<Left, Failure> {
    let action = action_text()?;
    let scratch = scratch_dir(&format!("wrapper-{}", job.label));
    if scratch.exists() {
        fs::remove_dir_all(&scratch)?;
    }
    let temp = scratch.join("temp");
    fs::create_dir_all(temp.join("kache"))?;
    let env_path = scratch.join("github_env");
    fs::write(&env_path, EARLIER)?;
    let body = step_body(&action, STEP)?;
    let mut printed = String::new();
    let mut succeeded = true;
    for _ in 0..job.runs {
        let mut command = Command::new("/bin/bash");
        command
            .arg("-c")
            .arg(&body)
            .current_dir(&scratch)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TOKEN", job.token)
            .env("EXACT", job.exact)
            .env("BASE", job.base)
            .env("RUNNER_OS", job.os)
            .env("RUNNER_TEMP", &temp)
            .env("GITHUB_ACTOR", job.actor)
            .env("GITHUB_ENV", &env_path)
            .env("GITHUB_EVENT_NAME", job.event);
        if let Some(partition) = job.partition {
            command.env("PARTITION", partition);
        }
        let output = command.output()?;
        succeeded &= output.status.success();
        printed.push_str(&String::from_utf8_lossy(&output.stdout));
        printed.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    let written = temp.join("kache/config.toml");
    let config = if written.exists() {
        Some(fs::read_to_string(written)?)
    } else {
        None
    };
    Ok(Left {
        succeeded,
        printed,
        env_file: fs::read_to_string(&env_path)?,
        config,
        temp,
    })
}

/// A job that is a plain build of `event` with no restored base.
fn plain<'text>(label: &'text str, event: &'text str) -> Job<'text> {
    Job {
        label,
        event,
        os: "Linux",
        partition: None,
        exact: "false",
        base: "",
        actor: "octocat",
        token: "ghs_tokenvalue",
        runs: 1,
    }
}

/// The index of a nextest partition `scheme:K/N`, when it has that shape.
fn partition_index(partition: &str) -> Option<u32> {
    let (_, rest) = partition.split_once(':')?;
    rest.split('/').next()?.parse::<u32>().ok()
}

/// Whether the build may write the shared store: the oracle, from ADR 0103 and
/// the one-writer rule, never from the action's text.
fn may_write(event: &str, partition: Option<&str>) -> bool {
    let first = match partition {
        None => true,
        Some(text) => partition_index(text) == Some(1),
    };
    event != "pull_request" && first
}

/// The lines the step appended to the environment file.
fn appended(left: &Left) -> Result<Vec<String>, Failure> {
    let Some(rest) = left.env_file.strip_prefix(EARLIER) else {
        return refuse(format!(
            "the earlier steps' variables were lost: {:?}",
            left.env_file
        ));
    };
    Ok(rest.lines().map(str::to_owned).collect())
}

/// The value of `key` in `lines`, when set exactly once.
fn value_of(lines: &[String], key: &str) -> Result<Option<String>, Failure> {
    let prefix = format!("{key}=");
    let found: Vec<&String> = lines
        .iter()
        .filter(|line| line.starts_with(&prefix))
        .collect();
    match (found.first(), found.len()) {
        (None, _) => Ok(None),
        (Some(line), 1) => Ok(line.strip_prefix(&prefix).map(str::to_owned)),
        (Some(_), times) => refuse(format!("{key} is set {times} times: {found:?}")),
    }
}

/// Requires the environment of a job that compiles through kache.
fn require_wrapped(job: &Job<'_>, left: &Left, writes: bool) -> Result<(), Failure> {
    let lines = appended(left)?;
    let dir = format!("{}/kache", left.temp.display());
    let exe = if job.os == "Windows" { ".exe" } else { "" };
    let wanted: [(&str, String); 7] = [
        ("RUSTC_WRAPPER", format!("{dir}/bin/kache{exe}")),
        ("KACHE_CONFIG", format!("{dir}/config.toml")),
        ("KACHE_CACHE_DIR", format!("{dir}/store")),
        ("KACHE_OCI_USERNAME", job.actor.to_owned()),
        ("KACHE_OCI_PASSWORD", job.token.to_owned()),
        ("KACHE_GITHUB_WRITES", "merge_group".to_owned()),
        ("CARGO_INCREMENTAL", "0".to_owned()),
    ];
    for (key, value) in wanted {
        if value_of(&lines, key)? != Some(value.clone()) {
            return refuse(format!("{key} is not {value:?} in {lines:?}"));
        }
    }
    let readonly = value_of(&lines, "KACHE_REMOTE_READONLY")?;
    let concurrency = value_of(&lines, "KACHE_S3_CONCURRENCY")?;
    let (want_readonly, want_concurrency) = if writes {
        (None, Some("4".to_owned()))
    } else {
        (Some("1".to_owned()), None)
    };
    if readonly != want_readonly || concurrency != want_concurrency {
        return refuse(format!(
            "{} {:?} {:?}: readonly {readonly:?} concurrency {concurrency:?}",
            job.event, job.partition, writes
        ));
    }
    let known = [
        "RUSTC_WRAPPER",
        "KACHE_CONFIG",
        "KACHE_CACHE_DIR",
        "KACHE_MAX_SIZE",
        "KACHE_OCI_USERNAME",
        "KACHE_OCI_PASSWORD",
        "KACHE_GITHUB_WRITES",
        "KACHE_SCHEDULER",
        "KACHE_REMOTE_READONLY",
        "KACHE_S3_CONCURRENCY",
        "CARGO_INCREMENTAL",
    ];
    for line in &lines {
        let Some((key, _)) = line.split_once('=') else {
            return refuse(format!("the step wrote a line that sets nothing: {line:?}"));
        };
        if !known.contains(&key) {
            return refuse(format!(
                "the step set a variable no one asked for: {line:?}"
            ));
        }
    }
    if !left.succeeded || left.printed.contains(job.token) {
        return refuse(format!(
            "exit ok={} and printed {:?}",
            left.succeeded, left.printed
        ));
    }
    let Some(config) = left.config.as_ref() else {
        return refuse("no kache config was written");
    };
    if config.contains(job.token) || !config.contains("ghcr.io/logical-works-inc/kache-cache") {
        return refuse(format!("the kache config is {config:?}"));
    }
    Ok(())
}

/// Tokens and actors a runner could hand the step.
const TOKENS: [&str; 5] = [
    "ghs_plainvalue",
    "ghs_a=b=c",
    "ghs_$(touch PWNED)",
    "ghs_with space",
    "ghs_`touch PWNED`",
];

#[test]
fn sim_the_merge_queue_writes_and_a_pull_request_never_does() -> Result<(), Failure> {
    // Story: the same step on four events, three operating systems, five
    // slices of a matrix, and a token full of shell words. Only the first
    // slice of a build that is not a pull request may upload, the token only
    // reaches the environment file, and a Windows job's wrapper ends in .exe.
    let events = ["pull_request", "push", "merge_group", "workflow_dispatch"];
    let systems = ["Linux", "macOS", "Windows"];
    let partitions = [
        "slice:1/6",
        "slice:2/6",
        "slice:6/6",
        "slice:1/1",
        "slice:3/3",
    ];
    replay_sweep("wrapped", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let mut job = plain("wrapped", rng.pick_named("events", &events)?);
        job.os = rng.pick_named("systems", &systems)?;
        job.token = rng.pick_named("tokens", &TOKENS)?;
        job.exact = if rng.coin() { "true" } else { "false" };
        job.partition = if rng.coin() {
            Some(rng.pick_named("partitions", &partitions)?)
        } else {
            None
        };
        let shown = format!("{} {} {:?} {}", job.event, job.os, job.partition, job.token);
        trace.record(&shown);
        let left = run_step(&job)?;
        require_wrapped(&job, &left, may_write(job.event, job.partition))
            .map_err(|cause| format!("{shown}: {cause}"))?;
        trace.record(
            &left
                .env_file
                .replace(&left.temp.display().to_string(), "TEMP"),
        );
        Ok(())
    })
}

#[test]
fn sim_a_job_restored_from_a_build_kache_did_not_compile_changes_nothing() -> Result<(), Failure> {
    // Story: a pull request restores main's cache from before kache, or from a
    // key someone typed `xkache`. Every such job must print why kache is off,
    // exit zero, write no variable and no config; the exact hits, a fresh
    // runner with no base and a base kache compiled turn it on.
    let cases: [(&str, &str, bool); 10] = [
        ("true", "", true),
        ("false", "", true),
        ("", "", true),
        ("false", "v0-rust-kache-linux-1", true),
        ("false", "v0-rust-x86-kache-abc", true),
        ("false", "v0-rust-linux-abc", false),
        ("true", "v0-rust-linux-abc", true),
        ("false", "v0-rust-xkache-1", false),
        ("false", "v0-rust-kache", false),
        ("False", "v0-rust-linux-abc", false),
    ];
    for (at, (exact, base, on)) in cases.into_iter().enumerate() {
        let label = format!("off-{at}");
        let mut job = plain(&label, "push");
        job.exact = exact;
        job.base = base;
        let left = run_step(&job)?;
        let shown = format!("exact {exact:?} base {base:?}");
        if !left.succeeded {
            return refuse(format!("{shown}: the step failed: {:?}", left.printed));
        }
        if on {
            require_wrapped(&job, &left, true).map_err(|cause| format!("{shown}: {cause}"))?;
        } else if left.env_file != EARLIER
            || left.config.is_some()
            || !left.printed.contains("kache: off for this job")
            || !left.printed.contains(base)
        {
            return refuse(format!(
                "{shown}: off job left {:?} {:?} and said {:?}",
                left.env_file, left.config, left.printed
            ));
        }
    }
    Ok(())
}

#[test]
fn sim_a_retried_step_says_the_same_thing_twice() -> Result<(), Failure> {
    // Story: the runner restarts the step after a lost connection, or an agent
    // reruns the failed job; the second run appends beside the first. Both
    // blocks must be the same lines, so whichever the runner reads last agrees
    // with the first, and the earlier steps' variables stay put.
    for event in ["pull_request", "push", "merge_group"] {
        let mut job = plain("retried", event);
        job.runs = 2;
        let left = run_step(&job)?;
        let lines = appended(&left)?;
        let half = lines.len().div_euclid(2);
        let (first, second) = lines.split_at(half);
        if !left.succeeded || lines.len() % 2 != 0 || first != second || first.is_empty() {
            return refuse(format!(
                "{event}: ok={} blocks {first:?} then {second:?}",
                left.succeeded
            ));
        }
    }
    Ok(())
}

#[test]
fn sim_exactly_one_slice_of_any_partition_scheme_is_the_writer() -> Result<(), Failure> {
    // Story: nextest takes `slice:`, `count:` and `hash:` partitions; a matrix
    // that moves to `count:K/N` must still have one writer per build, not the
    // zero that leaves every upload to nobody (the ADR 0103 one-writer rule).
    for scheme in ["slice", "count", "hash"] {
        for total in 2..=4_u32 {
            let mut writers = 0_u32;
            for index in 1..=total {
                let partition = format!("{scheme}:{index}/{total}");
                let mut job = plain("scheme", "merge_group");
                job.partition = Some(&partition);
                let left = run_step(&job)?;
                if value_of(&appended(&left)?, "KACHE_REMOTE_READONLY")?.is_none() {
                    writers = writers.saturating_add(1);
                }
            }
            if writers != 1 {
                return refuse(format!("{scheme} of {total}: {writers} writers, not one"));
            }
        }
    }
    Ok(())
}
