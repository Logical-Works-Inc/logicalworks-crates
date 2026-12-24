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

use std::collections::BTreeSet;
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

/// Runs the verdict step for `event` over `results`; true when it passes.
fn verdict(case: &str, event: &str, results: &[(&str, &str)]) -> Result<bool, Box<dyn Error>> {
    let text = workflow()?;
    let root = scratch(case, results)?;
    let queue = named(&text, "QUEUE_ONLY")?.join(" ");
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
    for linux in ["gate", "clippy", "tests_linux", "workspace_tail"] {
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
    assert!(verdict("pr-pass", "pull_request", &passed)?);
    assert!(
        !verdict("queue-skipped", "merge_group", &passed)?,
        "the queue fails a skipped macOS row"
    );
    let all = [("tests_linux", "success"), ("tests_macos", "success")];
    assert!(verdict("queue-pass", "merge_group", &all)?);
    let linux_skipped = [("tests_linux", "skipped"), ("tests_macos", "skipped")];
    assert!(
        !verdict("pr-linux-skipped", "pull_request", &linux_skipped)?,
        "a pull request never skips a Linux suite"
    );
    let failed = [("tests_linux", "success"), ("tests_macos", "failure")];
    assert!(!verdict("queue-failed", "merge_group", &failed)?);
    assert!(
        !verdict("pr-failed", "pull_request", &failed)?,
        "a queue job that ran and failed fails a pull request too"
    );
    let routed = [("tests_linux", "success"), ("lints", "skipped")];
    assert!(
        verdict("pr-routed", "pull_request", &routed)?,
        "a pull request passes without the no-default suite, which the queue runs"
    );
    assert!(
        !verdict("queue-routed", "merge_group", &routed)?,
        "the queue runs every bot job"
    );
    Ok(())
}

/// A `gh` that answers the one call the budget step makes: `FAKE_JOBS` names, or
/// the failure of a page after them. Any other call exits 9.
const FAKE_JOBS_GH: &str = r#"#!/bin/bash
[ "$1 $2" = "api repos/o/r/actions/runs/7/attempts/2/jobs?per_page=100" ] || exit 9
[ "$3 $4 $5" = '--paginate --jq .jobs[] | select(.conclusion != "skipped") | .name' ] || exit 9
for n in $(seq "${FAKE_JOBS}"); do echo "Tests on Linux (row ${n}, slice:1/3)"; done
exit "${FAKE_EXIT}"
"#;

/// Whether the budget step passes a run that started `jobs`, with `budget` allowed.
fn in_budget(jobs: u32, exit: u32, budget: &str) -> Result<bool, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ci-job-budget-{jobs}-{exit}-{budget}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    let gh = root.join("bin/gh");
    fs::write(&gh, FAKE_JOBS_GH)?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    let ran = Command::new("/bin/bash")
        .args(["-e", "-o", "pipefail", "-c"])
        .arg(step_body(
            &workflow()?,
            "A run starts at most its budget of jobs",
        )?)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("GITHUB_REPOSITORY", "o/r")
        .env("GITHUB_RUN_ID", "7")
        .env("GITHUB_RUN_ATTEMPT", "2")
        .env("BUDGET", budget)
        .env("FAKE_JOBS", jobs.to_string())
        .env("FAKE_EXIT", exit.to_string())
        .output()?;
    fs::remove_dir_all(&root)?;
    Ok(ran.status.success())
}

/// Source: queue run 51161778286 started 89 jobs; the Director, 2026-12-22: "12+15".
/// Three reviews of #1416 each found a matrix a count of the workflow's text missed.
/// Requirement proved (INV-CI-SPEED-1): the required row fails a run whose attempt
/// started more jobs than its event's budget, 12 on a pull request, and fails when
/// the API answers with nothing or loses a page.
#[test]
fn a_run_past_its_job_budget_fails() -> TestResult {
    let text = workflow()?;
    let budget = text
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("BUDGET: ${{ github.event_name == 'pull_request' && 12 || ")
        })
        .and_then(|rest| rest.strip_suffix(" }}"))
        .ok_or("the budget step names no budget for a pull request and the queue")?;
    let queue: u32 = budget.parse()?;
    for (jobs, exit, allowed, passes) in [
        (1, 0, "12", true),
        (12, 0, "12", true),
        (13, 0, "12", false),
        (queue, 0, budget, true),
        (queue.saturating_add(1), 0, budget, false),
        (250, 0, budget, false),
        (0, 0, budget, false),
        (0, 1, budget, false),
        (12, 1, "12", false),
    ] {
        assert_eq!(
            in_budget(jobs, exit, allowed)?,
            passes,
            "{jobs} jobs, gh exit {exit}, budget {allowed}"
        );
    }
    Ok(())
}

/// Source: ADR 0127, the 71 pull request runs of 2026-12-12 to 2026-12-15. The workspace slices,
/// bot-rest, and the groups g3 and g4 failed pull requests (22, 10, 3 and 1 times); the rows marked
/// `queue` failed none. Requirement proved: every row that caught a defect is a row of
/// `tests_linux`, which a pull request runs, and the queue's row is the one that caught none.
#[test]
fn a_row_that_caught_a_defect_runs_on_every_pull_request() -> TestResult {
    let text = workflow()?;
    let rows = crate::sim_pr_routing::linux_rows(&text);
    let named = |queue: bool| -> BTreeSet<&str> {
        rows.iter()
            .filter(|row| row.queue == queue)
            .map(|row| row.archive)
            .collect()
    };
    let (every, queued) = (named(false), named(true));
    assert_eq!(
        every,
        BTreeSet::from([
            "bot-it-g3-g5",
            "bot-it-g7-g8",
            "bot-it-refusals-g1-g2-g6",
            "bot-rest",
            "workspace"
        ]),
        "the rows that caught defects on pull requests, and the runtime groups beside them"
    );
    assert_eq!(queued, BTreeSet::from(["bot-it-scale-surface"]));
    Ok(())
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
        routed.len() >= 6,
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
    assert!(verdict("docs-skipped-pr", "pull_request", &skipped)?);
    assert!(!verdict("docs-skipped-queue", "merge_group", &skipped)?);
    let failed = [("tests_linux", "success"), ("docs", "failure")];
    assert!(
        !verdict("docs-failed-pr", "pull_request", &failed)?,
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

/// The jobs of `text` the required row does not wait on, itself left out.
fn unawaited(text: &str) -> Vec<&str> {
    let awaited: BTreeSet<&str> = text
        .split_once("\n  build_verdict:\n")
        .and_then(|(_, job)| job.split_once("    needs: ["))
        .and_then(|(_, rest)| rest.split_once(']'))
        .into_iter()
        .flat_map(|(list, _)| list.split(", "))
        .collect();
    job_conditions(text)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| *id != "build_verdict" && !awaited.contains(id))
        .collect()
}

/// Source: issue #1411, where 89 jobs became 27 in three changes, each rewriting the list of
/// jobs the required row waits on by hand. GitHub merges on that row alone. Requirement
/// proved: a job left off the list is named, whichever one it is, so none can fail unseen.
#[test]
fn the_required_row_waits_on_every_job() -> TestResult {
    let text = workflow()?;
    assert_eq!(unawaited(&text), Vec::<&str>::new());
    let mut dropped = 0_u32;
    for (id, _) in job_conditions(&text) {
        let (head, verdict) = text
            .split_once("\n  build_verdict:\n")
            .ok_or("ci.yml has no required row")?;
        let kept = verdict.replacen(&format!(", {id},"), ",", 1);
        if kept == verdict {
            continue;
        }
        let broken = format!("{head}\n  build_verdict:\n{kept}");
        assert_eq!(unawaited(&broken), [id]);
        dropped = dropped.saturating_add(1);
    }
    assert!(dropped > 10, "the list is read: {dropped} jobs dropped");
    Ok(())
}

/// Source: the risk review of PR 1418, which merged 14 rows into 4 with nothing holding their
/// union to the suite. Requirement proved: each group of lgwks_runtime's `it` modules is
/// built by exactly one Linux row, so a group a merge drops or doubles is refused.
#[test]
fn every_group_of_the_runtime_suite_runs_in_one_linux_row() -> TestResult {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lgwks-runtime/tests/it/main.rs");
    let suite = fs::read_to_string(path)?;
    let declared: BTreeSet<&str> = suite
        .split("lwc_it_group = \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    let text = workflow()?;
    let mut run: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("suite: bot-full, archive: bot-it-"))
        .filter_map(|line| line.split_once("it_group: \"")?.1.split('"').next())
        .flat_map(|groups| groups.split(','))
        .collect();
    run.sort_unstable();
    assert_eq!(run, declared.into_iter().collect::<Vec<_>>());
    Ok(())
}

/// Source: ADR 0127. Three queue lanes would pass the budget in a job of their own: AppCUI on
/// Linux, 101 s, the package smoke, 45 s, and the doc tests, 81 s (runs 51265442985 and
/// 51288813464). The last two sit in jobs a pull request also runs; AppCUI left
/// `workspace_tail` for a queue job, whose own condition holds it (run 51614417183).
/// Requirement proved: none spends a pull request's time.
#[test]
fn a_queue_lane_in_a_pull_request_job_waits_for_the_queue() -> TestResult {
    const LANES: [(&str, &str); 2] = [
        ("docs", "name: Run package smoke test\n"),
        ("gate", "name: Doc tests\n"),
    ];
    const QUEUE: &str = "\n        if: github.event_name != 'pull_request'\n";
    let spends = |text: &str| -> Result<Vec<&str>, Box<dyn Error>> {
        let mut found = Vec::new();
        for (job, lane) in LANES {
            let step = job_steps(text, job)
                .into_iter()
                .find(|step| step.contains(lane))
                .ok_or_else(|| format!("{job} runs no {lane}"))?;
            if !step.contains(QUEUE) {
                found.push(job);
            }
        }
        Ok(found)
    };
    let text = workflow()?;
    assert_eq!(spends(&text)?, Vec::<&str>::new());
    assert_eq!(spends(&text.replace(QUEUE, "\n"))?, ["docs", "gate"]);
    let appcui = |text: &str| -> bool {
        crate::ci_compile_cache::jobs(text).into_iter().any(|(id, job)| {
            id == "storefront-matrix"
                && job.contains("- { part: consumers-2,")
                && job.contains("name: AppCUI native storefront\n        if: matrix.part == 'consumers-2'\n")
                && job.contains("\n    if: needs.changes.outputs.code == 'true' && github.event_name != 'pull_request'\n")
        })
    };
    assert!(appcui(&text));
    let open = text.replace(" && github.event_name != 'pull_request'\n", "\n");
    assert!(
        !appcui(&open),
        "a storefront job open to pull requests is seen"
    );
    let renamed = text.replace("- { part: consumers-2,", "- { part: second,");
    assert!(!appcui(&renamed), "a condition that names no row is seen");
    Ok(())
}
