//! What the consolidated `ci.yml` hands from one job to the next: the JUnit reports the
//! receipt reads, the listings the simulation lane waits for, and the lane steps that
//! replaced two check rows.
//!
//! Source: the change that merged 15 listing archives into 7, the `simulation_evidence` and
//! `debug_e2e` check rows into steps of the jobs that run the lanes, and the Linux rows
//! into two jobs. Each name is copied by hand into the wait loop, the lane's file list, the
//! local gate and the cache glob, and each check row read a report that a step now has to
//! read for itself. Requirement proved (INV-CI-SPEED-1, INV-CI-ROUTE-1): the names agree
//! in every place that reads them, and a lane step passes only on its own lane's pass line
//! with a zero exit.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;
use crate::gh_expr::{Ctx, interpolate, put};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_ci_consolidation::{WORKFLOW, field, linux_rows, read, rows_for, workflow};
use crate::workflow_cond::expand;
use crate::workflow_text::{glob, rows_of};

/// The rest of the first line of `text` that starts, once trimmed, with `key`.
fn first_value<'text>(text: &'text str, key: &str) -> Option<&'text str> {
    text.lines()
        .find_map(|line| line.trim_start().strip_prefix(key))
        .map(str::trim)
}

#[test]
fn the_receipt_reads_every_junit_report_a_linux_row_uploads_and_no_other() -> Result<(), Failure> {
    // Archives are renamed in the merge: the upload name moves, the receipt's glob does not,
    // and the Linux receipt records fewer tests than ran without anything failing.
    let text = workflow()?;
    let lines = rows_of(&text);
    let template = first_value(&text, "name: acceptance-junit-linux-")
        .map(|rest| format!("acceptance-junit-linux-{rest}"))
        .ok_or("no Linux JUnit upload")?;
    let pattern = text
        .split_whitespace()
        .find(|word| word.contains("acceptance-junit-linux-*"))
        .and_then(|word| word.strip_prefix("acceptance-junit/"))
        .and_then(|word| word.strip_suffix("/junit.xml"))
        .ok_or("the receipt names no Linux JUnit glob")?;
    let mut names = BTreeSet::new();
    for id in ["tests_linux", "tests_linux_queue"] {
        for (index, row) in rows_for(&lines, id)?.iter().enumerate() {
            let suite = field(row, "suite");
            if suite == "workspace" || suite == "apps" {
                continue;
            }
            let name = expand(&template, row, index, None);
            if !glob(pattern, &name) {
                return refuse(format!(
                    "{id} uploads {name}, which the receipt's {pattern} skips"
                ));
            }
            if !names.insert(name.clone()) {
                return refuse(format!("two rows upload {name}"));
            }
        }
    }
    if names.len() < 6 {
        return refuse(format!("{} JUnit reports are read: {names:?}", names.len()));
    }
    if glob(pattern, "acceptance-junit-windows") {
        return refuse("the Linux receipt would record the Windows report");
    }
    Ok(())
}

/// The words of `list`.
fn words(list: &str) -> BTreeSet<String> {
    list.split_whitespace().map(str::to_owned).collect()
}

/// The archives a `SIMULATION_LISTINGS` value names, from
/// `nextest-listing/nextest-listing-<name>-Linux/listing.json`.
fn listed_archives(value: &str) -> Result<BTreeSet<String>, Failure> {
    let mut found = BTreeSet::new();
    for path in value.split_whitespace() {
        let name = path
            .strip_prefix("nextest-listing/nextest-listing-")
            .and_then(|rest| rest.strip_suffix("-Linux/listing.json"))
            .ok_or_else(|| format!("{path} is no listing path"))?;
        found.insert(name.to_owned());
    }
    Ok(found)
}

/// The text between `${SUITES:-` and its closing brace in `text`.
fn default_suites(text: &str) -> Option<&str> {
    let (_, after) = text.split_once("${SUITES:-")?;
    after.split_once('}').map(|pair| pair.0)
}

#[test]
fn the_simulation_lane_waits_for_exactly_the_listings_the_rows_upload() -> Result<(), Failure> {
    // Seven archives replace fifteen: the wait loop, the lane's file list, the local lane and
    // the cache glob each carry their own copy of the names, and one is not renamed.
    let text = workflow()?;
    let lines = rows_of(&text);
    let routed = first_value(&text, "ROUTED:").ok_or("no ROUTED rule")?;
    let cache = text
        .split_whitespace()
        .find(|word| word.contains("-bot-*-Linux"))
        .and_then(|word| word.strip_prefix("nextest-listing/"))
        .ok_or("no cached listing glob")?;
    let mut uploaded = BTreeSet::new();
    let mut rerun_when_cached: BTreeSet<String> = BTreeSet::new();
    for (job, row) in linux_rows(&lines)? {
        let (suite, partition) = (field(&row, "suite"), field(&row, "partition"));
        let archive = field(&row, "archive");
        let first_slice = partition.is_empty() || partition.starts_with("slice:1/");
        if suite == "saturation" || suite == "apps" || !first_slice {
            continue;
        }
        uploaded.insert(archive.to_owned());
        let mut ctx = Ctx::new();
        put(&mut ctx, "matrix.suite", suite);
        put(&mut ctx, "needs.changes.outputs.bot", "false");
        let rerun = interpolate(routed, &ctx)? == "true";
        if rerun {
            rerun_when_cached.insert(archive.to_owned());
        }
        let restored = glob(cache, &format!("nextest-listing-{archive}-Linux"));
        if restored == rerun {
            return refuse(format!(
                "{job}: {archive} is restored from main's cache exactly when it reruns"
            ));
        }
    }
    let files = first_value(&text, "SIMULATION_LISTINGS:").ok_or("no SIMULATION_LISTINGS")?;
    let wait = first_value(&text, "SUITES: ${{").ok_or("no SUITES rule")?;
    let quoted: Vec<&str> = wait.split('\'').skip(1).step_by(2).collect();
    let (Some(&cached), Some(&every)) = (quoted.get(1), quoted.get(2)) else {
        return refuse(format!("the SUITES rule names {quoted:?}"));
    };
    let local = read("scripts/gate-lanes.toml")?;
    let seen = [
        (
            "SIMULATION_LISTINGS",
            listed_archives(files)?,
            uploaded.clone(),
        ),
        (
            "SUITES while the bot rows are cached",
            words(cached),
            rerun_when_cached,
        ),
        ("SUITES", words(every), uploaded.clone()),
        (
            "the wait loop's default",
            words(default_suites(&text).ok_or("no default list")?),
            uploaded.clone(),
        ),
        (
            "gate-lanes.toml's default",
            words(default_suites(&local).ok_or("no local list")?),
            uploaded,
        ),
    ];
    for (place, named, wanted) in seen {
        if named != wanted {
            return refuse(format!("{place} names {named:?}, the rows run {wanted:?}"));
        }
    }
    Ok(())
}

/// A fake `cargo` that prints `FAKE_OUT` and exits `FAKE_CODE`.
const FAKE_LANE: &str =
    "#!/usr/bin/env bash\nprintf '%s' \"${FAKE_OUT:-}\"\nexit \"${FAKE_CODE:-0}\"\n";

/// One lane step of the workflow, the lane it runs, and what an earlier run left in its report.
struct LaneStory<'story> {
    /// The step's name.
    step: &'story str,
    /// The lane's id, which names its report.
    lane: &'story str,
    /// What the fake `cargo` prints.
    printed: &'story str,
    /// What the fake `cargo` exits with.
    code: &'story str,
    /// The report a restored cache left behind, or nothing.
    stale: &'story str,
}

/// Runs the step of `story` with a `cargo` that prints and exits as it says, and returns whether
/// the step passed.
fn lane_step(case: &str, story: &LaneStory<'_>) -> Result<bool, Failure> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-ci-lane-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    fs::create_dir_all(root.join("gate-evidence"))?;
    let cargo = root.join("bin/cargo");
    fs::write(&cargo, FAKE_LANE)?;
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755))?;
    if !story.stale.is_empty() {
        fs::write(
            root.join(format!("gate-evidence/{}.txt", story.lane)),
            story.stale,
        )?;
    }
    let body = step_body(&read(WORKFLOW)?, story.step)?;
    let ran = Command::new("bash")
        .arg("-c")
        .arg(body)
        .current_dir(&root)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("FAKE_OUT", story.printed)
        .env("FAKE_CODE", story.code)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    fs::remove_dir_all(&root)?;
    Ok(ran.success())
}

/// What a lane may print, with whether it is the lane's own pass.
fn prints(lane: &str, rng: &mut Rng) -> Result<(String, bool), Failure> {
    let noise = [
        "   Compiling x v0.1.0",
        "warning: unused",
        "running 3 tests",
        "",
        "ok",
    ];
    let forms = [
        (format!("<== {lane}: pass (3.2 s)"), true),
        (format!("<== {lane}: pass (0.0 s) — nextest_sim=3"), true),
        (format!("<== {lane}: fail (3.2 s)"), false),
        (format!("<== {lane}: skip (0.0 s)"), false),
        (format!("<== {lane}: blocked (0.0 s)"), false),
        (format!("<== {lane}-check: pass (0.0 s)"), false),
        (format!("<== not-{lane}: pass (0.0 s)"), false),
        (format!("  <== {lane}: pass (3.2 s)"), false),
        (format!("{lane}: pass"), false),
        (String::new(), false),
    ];
    let &(ref line, passes) = rng.pick_named("lane lines", &forms)?;
    let mut out = String::new();
    for _ in 0..rng.below(4) {
        out.push_str(rng.pick_named("noise", &noise)?);
        out.push('\n');
    }
    out.push_str(line);
    out.push('\n');
    Ok((out, passes))
}

#[test]
fn sim_a_lane_step_passes_only_on_the_lanes_own_pass_line_and_a_zero_exit() -> Result<(), Failure> {
    // The lane prints `fail` and exits 0, or prints another lane's pass, or a report from an
    // earlier run sits in `gate-evidence/`: the step that replaced the check row must refuse.
    let steps = [
        ("Deterministic simulation evidence", "simulation-evidence"),
        ("Debug doctor end-to-end journey", "debug-e2e"),
    ];
    replay_sweep("lane-step", 96, |rng: &mut Rng, trace: &mut Trace| {
        let &(step, lane) = rng.pick_named("steps", &steps)?;
        let (printed, passes) = prints(lane, rng)?;
        let code = if rng.below(4) == 0 { "1" } else { "0" };
        let stale = if rng.coin() {
            format!("<== {lane}: pass (1.0 s)\n")
        } else {
            String::new()
        };
        let story = LaneStory {
            step,
            lane,
            printed: &printed,
            code,
            stale: &stale,
        };
        let ran = lane_step("run", &story)?;
        let wanted = passes && code == "0";
        trace.record(lane);
        trace.record_number("wanted", u64::from(wanted));
        if ran != wanted {
            return refuse(format!(
                "{step}: printed {printed:?}, exited {code}, stale {stale:?}: ran {ran}, wanted {wanted}"
            ));
        }
        Ok(())
    })
}
