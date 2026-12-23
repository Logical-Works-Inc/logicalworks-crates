//! The two speeds of `ci.yml` (ADR 0086): a pull request runs the Linux inner
//! loop, and the merge queue runs that plus the jobs a pull request skips.
//!
//! Source: PR 1146, run 45434287873. Every job passed, and the required row
//! failed the 300 s wall at 310 s: the macOS `bot-it-darwin` row ran 278 s and
//! ended last. Gemini's CI review for the Director, 2026-11-24: "Stop running
//! the 17-job cross-OS matrix on every PR push", run it on the queued batch.
//! Requirement proved: the jobs that skip a pull request are exactly the
//! verdict's QUEUE_ONLY list; a pull request passes with them skipped; the
//! queue fails on any of them skipped; and a failed or skipped Linux job fails
//! the row on every event.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn Error>>;

/// The committed workflow.
fn workflow() -> Result<String, Box<dyn Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml");
    Ok(fs::read_to_string(path)?)
}

/// Each job id of `text` with its job-level `if:`, when it has one.
fn job_conditions(text: &str) -> Vec<(&str, Option<&str>)> {
    let mut found: Vec<(&str, Option<&str>)> = Vec::new();
    let mut in_jobs = false;
    for line in text.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_jobs = line == "jobs:";
            continue;
        }
        if !in_jobs {
            continue;
        }
        if let Some(id) = line
            .strip_prefix("  ")
            .filter(|rest| !rest.starts_with([' ', '#']))
            .and_then(|rest| rest.strip_suffix(':'))
        {
            found.push((id, None));
        } else if let Some(condition) = line.strip_prefix("    if: ")
            && let Some(job) = found.last_mut()
        {
            job.1 = Some(condition);
        }
    }
    found
}

/// The jobs the verdict step's `list` env names (QUEUE_ONLY or BOT_ONLY).
fn named<'text>(text: &'text str, list: &str) -> Result<Vec<&'text str>, Box<dyn Error>> {
    let prefix = format!("{list}: ");
    let line = text
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix.as_str()))
        .ok_or_else(|| format!("the verdict names no {list} jobs"))?;
    Ok(line.split_whitespace().collect())
}

/// The jobs whose job-level `if:` holds `condition`, sorted.
fn gated<'text>(text: &'text str, condition: &str) -> Vec<&'text str> {
    let mut jobs: Vec<&str> = job_conditions(text)
        .into_iter()
        .filter(|&(_, held)| held.is_some_and(|held| held.contains(condition)))
        .map(|(id, _)| id)
        .collect();
    jobs.sort_unstable();
    jobs
}

/// The body of step `name`'s `run: |` block, its indent removed. The one
/// reader of a step in a workflow or action text; `ci_image` calls it too.
pub(crate) fn step_body(text: &str, name: &str) -> Result<String, Box<dyn Error>> {
    let wanted = format!("- name: {name}");
    let mut lines = text
        .lines()
        .skip_while(|line| line.trim() != wanted)
        .skip_while(|line| line.trim() != "run: |")
        .skip(1);
    let first = lines.next().ok_or("the step has no run body")?;
    let pad = " ".repeat(first.len().saturating_sub(first.trim_start().len()));
    let mut body = vec![first.trim_start()];
    for line in lines {
        match line.strip_prefix(&pad) {
            Some(rest) => body.push(rest),
            None if line.trim().is_empty() => body.push(""),
            None => break,
        }
    }
    Ok(body.join("\n"))
}

/// A scratch directory whose `bin/jq` answers the two reads the verdict makes
/// of `needs`: its keys, and one job's result, from `results`.
fn scratch(case: &str, results: &[(&str, &str)]) -> Result<PathBuf, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-two-speed-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    let keys: Vec<&str> = results.iter().map(|&(job, _)| job).collect();
    let arms: String = results
        .iter()
        .map(|&(job, result)| format!("  {job}) echo {result} ;;\n"))
        .collect();
    let jq = format!(
        "#!/bin/sh\ncat >/dev/null\nif [ \"$2\" = 'keys[]' ]; then printf '%s\\n' {}; exit 0; fi\ncase \"$4\" in\n{arms}  *) echo null ;;\nesac\n",
        keys.join(" ")
    );
    let path = root.join("bin/jq");
    fs::write(&path, jq)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(root)
}

/// Runs the verdict step for `event` over `results`, with the changes job's
/// `bot` route; true when it passes.
fn verdict(
    case: &str,
    event: &str,
    bot: &str,
    results: &[(&str, &str)],
) -> Result<bool, Box<dyn Error>> {
    let text = workflow()?;
    let root = scratch(case, results)?;
    let queue = named(&text, "QUEUE_ONLY")?.join(" ");
    let bot_only = named(&text, "BOT_ONLY")?.join(" ");
    let ran = Command::new("/bin/bash")
        .arg("-c")
        .arg(step_body(&text, "Every workspace test job passed")?)
        .current_dir(&root)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("NEEDS", "{}")
        .env("QUEUE_ONLY", queue)
        .env("BOT_ONLY", bot_only)
        .env("BOT", bot)
        .env("GITHUB_EVENT_NAME", event)
        .output()?;
    fs::remove_dir_all(&root)?;
    Ok(ran.status.success())
}

#[test]
fn the_queue_runs_what_a_pull_request_skips() -> TestResult {
    let text = workflow()?;
    assert!(
        text.contains("\n  merge_group:\n"),
        "the merge queue runs ci.yml"
    );
    let queue = named(&text, "QUEUE_ONLY")?;
    let mut sorted_queue = queue.clone();
    sorted_queue.sort_unstable();
    assert_eq!(
        sorted_queue,
        gated(&text, "github.event_name != 'pull_request'"),
        "QUEUE_ONLY is exactly the jobs that skip a pull request"
    );
    let mut bot_only = named(&text, "BOT_ONLY")?;
    bot_only.sort_unstable();
    assert_eq!(
        bot_only,
        gated(&text, "needs.changes.outputs.bot != 'false'"),
        "BOT_ONLY is exactly the jobs the bot route skips (ADR 0086)"
    );
    for linux in ["gate", "clippy", "tests_linux", "tests_std_full"] {
        assert!(
            !queue.contains(&linux),
            "{linux} runs on every pull request"
        );
    }
    let passed = [
        ("changes", "success"),
        ("tests_linux", "success"),
        ("tests_macos", "skipped"),
        ("process-windows", "skipped"),
    ];
    assert!(verdict("pr-pass", "pull_request", "true", &passed)?);
    assert!(
        !verdict("queue-skipped", "merge_group", "true", &passed)?,
        "the queue fails a skipped macOS row"
    );
    let all = [("tests_linux", "success"), ("tests_macos", "success")];
    assert!(verdict("queue-pass", "merge_group", "true", &all)?);
    let linux_skipped = [("tests_linux", "skipped"), ("tests_macos", "skipped")];
    assert!(
        !verdict("pr-linux-skipped", "pull_request", "false", &linux_skipped)?,
        "a pull request never skips a Linux suite"
    );
    let failed = [("tests_linux", "success"), ("tests_macos", "failure")];
    assert!(!verdict("queue-failed", "merge_group", "true", &failed)?);
    assert!(
        !verdict("pr-failed", "pull_request", "true", &failed)?,
        "a queue job that ran and failed fails a pull request too"
    );
    let routed = [("tests_linux", "success"), ("tests_nodefault", "skipped")];
    assert!(
        verdict("pr-routed", "pull_request", "false", &routed)?,
        "a pull request the bot route skips passes without the bot jobs"
    );
    assert!(
        verdict("pr-unowned", "pull_request", "true", &routed)?,
        "a pull request that leaves lgwks-runtime alone skips the no-default suite (ADR 0127)"
    );
    assert!(
        !verdict("queue-routed", "merge_group", "false", &routed)?,
        "the queue runs every bot job"
    );
    Ok(())
}

/// Source: ADR 0127, the 71 pull request runs of 2026-12-12 to 2026-12-15. The workspace slices,
/// bot-rest, bot-it-g3 and bot-it-g4 failed pull requests (22, 10, 3 and 1 times); the rows marked
/// `queue` failed none. Requirement proved: every row that caught a defect runs on every pull
/// request, a `queue` row names a crate of the tree, and a pull request runs it when it changes
/// that crate.
#[test]
fn a_row_that_caught_a_defect_runs_on_every_pull_request() -> TestResult {
    let text = workflow()?;
    let rows = crate::sim_pr_routing::linux_rows(&text);
    assert!(rows.len() > 20, "the matrix rows are read: {}", rows.len());
    for row in &rows {
        let (archive, queue) = (row.archive, row.queue);
        if ["workspace", "bot-rest", "bot-it-g3", "bot-it-g4"].contains(&archive) {
            assert_eq!(queue, None, "{archive} caught defects on pull requests");
        }
        if let Some(owner) = queue {
            let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(owner);
            assert!(crate_dir.is_dir(), "{archive} names {owner}, no crate");
        }
    }
    assert!(
        text.contains("contains(needs.changes.outputs.own, format(' {0} ', matrix.queue))"),
        "a queue row runs on a pull request that changes its crate"
    );
    assert!(
        text.contains("      own: ${{ steps.classify.outputs.own }}\n"),
        "the changes job hands the touched crates to its dependents"
    );
    Ok(())
}

/// The no-default suite's job `if`; `nodefault_runs` reads it for a pull request.
const NODEFAULT: &str = "needs.changes.outputs.code == 'true' && needs.changes.outputs.bot != 'false' && (github.event_name != 'pull_request' || contains(needs.changes.outputs.own, ' all ') || contains(needs.changes.outputs.own, ' lgwks-runtime '))";

/// Whether `NODEFAULT` holds on a pull request with the `changes` outputs `written`.
fn nodefault_runs(
    written: &std::collections::BTreeMap<String, String>,
) -> Result<bool, Box<dyn Error>> {
    let read = |key: &str| written.get(key).map(String::as_str);
    let own = read("own").ok_or("the step wrote no `own`")?;
    Ok(read("code") == Some("true")
        && read("bot") != Some("false")
        && (own.contains(" all ") || own.contains(" lgwks-runtime ")))
}

/// Source: the risk review of PR 1335 (ci.yml, `tests_nodefault`): the test held only the
/// `lgwks-runtime` arm, so a change that dropped the ` all ` arm passed. Requirement proved: the job's
/// `if` is `NODEFAULT`, and driven by the `changes` step's real outputs it runs on a pull request
/// that changes `lgwks_runtime`, a workspace build input or has no listing, and skips one that leaves
/// the bot suite's inputs alone.
#[test]
fn the_no_default_suite_runs_when_the_bot_suite_or_the_workspace_changes() -> TestResult {
    let text = workflow()?;
    let held = job_conditions(&text)
        .into_iter()
        .find_map(|(id, held)| (id == "tests_nodefault").then_some(held))
        .flatten()
        .ok_or("tests_nodefault has no `if`")?;
    assert_eq!(held, NODEFAULT);
    let fixture = crate::ci_changes::Fixture::new("nodefault", &[("Cargo.toml", "[workspace]\n")])?;
    let cases = [
        ("failed-listing", "", 1, true),
        ("bot-source", "crates/lgwks-runtime/src/lib.rs", 0, true),
        ("std-source", "crates/lgwks-std/src/fs.rs", 0, true),
        ("lock", "Cargo.lock", 0, true),
        ("std-test", "crates/lgwks-std/tests/fs.rs", 0, false),
        ("auth", "crates/lgwks-auth/src/kem.rs", 0, false),
        ("reader-page", "docs/guide.md", 0, false),
    ];
    for (case, listing, exit, runs) in cases {
        let (_, written) = fixture.classify(listing, exit)?;
        assert_eq!(nodefault_runs(&written)?, runs, "{case}: {written:?}");
    }
    fixture.finish()
}

/// Each step of job `id`, its lines joined.
fn job_steps(text: &str, id: &str) -> Vec<String> {
    let header = format!("  {id}:");
    let mut inside = false;
    let mut steps: Vec<String> = Vec::new();
    for line in text.lines() {
        if line == header {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        let next_job = line.starts_with("  ") && !line.starts_with("   ");
        if next_job || (!line.is_empty() && !line.starts_with(' ')) {
            break;
        }
        if line.starts_with("      - ") {
            steps.push(String::new());
        }
        if let Some(step) = steps.last_mut() {
            step.push_str(line);
            step.push('\n');
        }
    }
    steps
}

/// Source: the risk review of PR 1335 (ci.yml, the workspace and app run steps): a step of
/// `tests_linux` that does not read `ROUTED` runs on a row a pull request routed off. Requirement
/// proved: every step after the checkout reads `env.ROUTED == 'true'` first, except the last, the
/// kache drain, which runs `always()` (INV-CI-KACHE-1).
#[test]
fn every_linux_row_step_after_the_checkout_reads_routed() -> TestResult {
    let text = workflow()?;
    let steps = job_steps(&text, "tests_linux");
    let checkout = steps
        .iter()
        .position(|step| step.starts_with("      - uses: actions/checkout@"))
        .ok_or("tests_linux has no checkout")?;
    let after = steps
        .get(checkout.saturating_add(1)..)
        .ok_or("no step follows the checkout")?;
    let (drain, routed) = after.split_last().ok_or("no step follows the checkout")?;
    assert!(
        routed.len() >= 7,
        "the row's steps are read: {}",
        routed.len()
    );
    assert!(
        drain.contains(
            "        if: ${{ always() }}\n        uses: ./.github/actions/kache-report\n"
        ),
        "the last step drains kache: {drain}"
    );
    for step in routed {
        assert!(
            step.contains("\n        if: env.ROUTED == 'true'"),
            "a step runs on a routed-off row: {step}"
        );
    }
    Ok(())
}

/// Source: ci run 48202729372 (main, 2026-12-08): a broken rustdoc link merged because no pull
/// request ran the `docs` rows. Requirement proved: the `docs` job runs on a pull request exactly
/// when the changes job's `docs` output says a rustdoc input changed, on every other event
/// whenever code changed, and a pull request that skips it still passes the verdict.
#[test]
fn the_docs_rows_run_on_a_pull_request_that_changes_rustdoc_input() -> TestResult {
    let text = workflow()?;
    let conditions = job_conditions(&text);
    let docs = conditions
        .iter()
        .find_map(|&(id, held)| (id == "docs").then_some(held))
        .flatten()
        .ok_or("the docs job has no `if`")?;
    assert_eq!(
        docs,
        "needs.changes.outputs.code == 'true' && (github.event_name != 'pull_request' || needs.changes.outputs.docs == 'true')"
    );
    assert!(
        text.contains("      docs: ${{ steps.classify.outputs.docs }}\n"),
        "the changes job hands the docs flag to its dependents"
    );
    assert!(
        named(&text, "QUEUE_ONLY")?.contains(&"docs"),
        "a pull request that changed no rustdoc input may skip the rows"
    );
    let skipped = [("tests_linux", "success"), ("docs", "skipped")];
    assert!(verdict(
        "docs-skipped-pr",
        "pull_request",
        "true",
        &skipped
    )?);
    assert!(!verdict(
        "docs-skipped-queue",
        "merge_group",
        "true",
        &skipped
    )?);
    let failed = [("tests_linux", "success"), ("docs", "failure")];
    assert!(
        !verdict("docs-failed-pr", "pull_request", "true", &failed)?,
        "a docs row that ran and failed fails the pull request"
    );
    Ok(())
}

/// Each way the failure receipt of a failed row is lost, or `None`.
fn receipt_problem(text: &str) -> Option<&'static str> {
    let required: [(&str, &str); 4] = [
        (
            "--bin ci-receipt",
            "the evidence job does not build the receipt binary",
        ),
        (
            "cp target/debug/acceptance-receipts target/debug/ci-receipt receipts-tool/",
            "the receipt binary is not handed to the required row",
        ),
        (
            "      pull-requests: write\n",
            "the required row cannot comment the receipt",
        ),
        (
            "name: ci-failure-receipt",
            "the receipt is not kept as an artifact",
        ),
    ];
    if let Some(&(_, problem)) = required.iter().find(|&&(needle, _)| !text.contains(needle)) {
        return Some(problem);
    }
    let Ok(write) = step_body(text, "Write the failure receipt") else {
        return Some("ci.yml writes no failure receipt");
    };
    let guard = text
        .split("- name: Write the failure receipt\n")
        .nth(1)
        .and_then(|rest| rest.lines().next());
    if !guard.is_some_and(|line| line.contains("if: failure()")) {
        return Some("the receipt is written on a run that passed");
    }
    for needle in [
        "ci-receipt --logs failed-logs",
        "GITHUB_STEP_SUMMARY",
        "gh pr comment",
    ] {
        if !write.contains(needle) {
            return Some("the receipt step leaves out its log, summary or comment");
        }
    }
    // A job log holds colour codes, and `gh api` refuses to write them without
    // the flag: the step exited 1 and no receipt was written (run 45462381296).
    if !write.contains("gh api --allow-escape-sequences \"repos/${GITHUB_REPOSITORY}/actions/jobs/")
    {
        return Some("the receipt step cannot fetch a log that holds escape codes");
    }
    None
}

/// Source: Gemini's CI review for the Director, 2026-11-24, item 5: an agent
/// that reads a raw log spends its context on noise; a failed run hands it the
/// failing job, file and line, diagnostic code, seed and repro. Requirement
/// proved: a failed required row writes the receipt to its summary, an
/// artifact and the pull request, and each way of losing it is refused.
#[test]
fn a_failed_row_writes_one_failure_receipt() -> TestResult {
    let text = workflow()?;
    assert_eq!(receipt_problem(&text), None, "the committed workflow");
    let cases = [
        ("--bin ci-receipt", "", "does not build"),
        ("      pull-requests: write\n", "", "cannot comment"),
        ("name: ci-failure-receipt", "name: other", "artifact"),
        (
            "      - name: Write the failure receipt\n        if: failure() &&",
            "      - name: Write the failure receipt\n        if: always() &&",
            "a run that passed",
        ),
        ("gh pr comment", "true", "its log, summary or comment"),
        (
            "gh api --allow-escape-sequences \"repos",
            "gh api \"repos",
            "escape codes",
        ),
        (
            "- name: Write the failure receipt\n",
            "- name: Write it\n",
            "no failure receipt",
        ),
    ];
    for (from, to, named) in cases {
        assert!(text.contains(from), "the control edits a real line: {from}");
        let broken = text.replacen(from, to, 1);
        let found =
            receipt_problem(&broken).ok_or_else(|| format!("{from} -> {to}: not refused"))?;
        assert!(found.contains(named), "{from} -> {to}: {found}");
    }
    Ok(())
}
