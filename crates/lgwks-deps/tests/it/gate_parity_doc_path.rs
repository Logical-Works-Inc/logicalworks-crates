//! The shipped `check-gate-parity` binary keeps the doc tests off the one
//! critical path, driven on a scratch copy of the workflow tree.
//!
//! Source: #1095. As a step of the evidence job the doc tests ran after the
//! journey, about 200 s, and the run walled at 313 s with every test green
//! (run 45086616792). Under the shared `workspace` cache key another job's
//! `dev` build owned the entry, so every run compiled 249 crates again (run
//! 45056931513). Requirement proved (INV-CI-DOC-PATH-1): the committed tree
//! passes, and each way back onto the path is refused by name.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

type TestResult = Result<(), Box<dyn Error>>;

/// Every file the binary may read, relative to the repository root, as the one
/// shared copy lists them, so a file the binary learns to read is never missing.
fn reads() -> Result<Vec<String>, Box<dyn Error>> {
    Ok(crate::merge_box::tree()?.into_keys().collect())
}

/// The workflow the cases change.
const WORKFLOW: &str = ".github/workflows/ci.yml";

/// Copies the tree into `case` with the workflow's first `from` replaced by
/// `to`, runs the binary on it, and returns its exit code and stderr.
fn judge(case: &str, from: &str, to: &str) -> Result<(Option<i32>, String), Box<dyn Error>> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(case);
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    for rel in reads()? {
        let target = root.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = fs::read_to_string(repo.join(&rel))?;
        if rel == WORKFLOW {
            assert!(
                text.contains(from),
                "{case}: the text it changes must exist: {from:?}"
            );
            fs::write(&target, text.replacen(from, to, 1))?;
        } else {
            fs::write(&target, text)?;
        }
    }
    let output = Command::new(env!("CARGO_BIN_EXE_check-gate-parity"))
        .arg(&root)
        .output()?;
    fs::remove_dir_all(&root)?;
    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// The step a job runs the doc tests in.
const STEP: &str = "      - name: Doc tests\n";

/// The committed workflow, the job that runs its doc tests and that job's cache key.
fn doc_job() -> Result<(String, String, String), Box<dyn Error>> {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(WORKFLOW),
    )?;
    let (home, body) = crate::ci_compile_cache::jobs(&text)
        .into_iter()
        .find(|job| job.1.contains(STEP))
        .ok_or("no job runs the doc tests")?;
    let key = body
        .lines()
        .find_map(|line| line.trim().strip_prefix("cache-key: "))
        .ok_or("the doc-test job names no cache key")?
        .to_owned();
    let home = home.to_owned();
    Ok((text, home, key))
}

#[test]
fn the_doc_tests_hold_no_job_but_the_verdict() -> TestResult {
    let (text, home, key) = doc_job()?;
    let (other, theirs) = crate::ci_compile_cache::jobs(&text)
        .into_iter()
        .filter(|job| job.0 != home)
        .find_map(|(id, body)| {
            let key = body
                .lines()
                .find_map(|line| line.trim().strip_prefix("cache-key: "))?;
            (!key.contains('$')).then(|| (id.to_owned(), key.to_owned()))
        })
        .ok_or("another job names a cache key")?;
    let shared = format!("          cache-key: {theirs}\n");
    let (code, stderr) = judge("doc-path-committed", "", "")?;
    assert_eq!(code, Some(0), "the committed tree passes: {stderr}");
    let held = format!("          cache-key: {key}\n");
    let cases = [
        (
            "doc-path-shared-key",
            held.as_str(),
            shared.as_str(),
            format!(
                "{home}'s cache key {theirs} is also {other}'s: the first saver owns the entry (#1095)"
            ),
        ),
        (
            "doc-path-no-key",
            held.as_str(),
            "",
            format!("{home} restores no dependency build (#1095)"),
        ),
        (
            "doc-path-no-step",
            STEP,
            "      - name: Doc test run\n",
            "ci.yml runs no `Doc tests` step".to_owned(),
        ),
    ];
    for (case, from, to, named) in cases {
        let (code, stderr) = judge(case, from, to)?;
        assert_eq!(code, Some(1), "{case}: {stderr}");
        assert!(stderr.contains(&named), "{case}: {named}: {stderr}");
    }
    Ok(())
}

/// Source: ADR 0076, run 45056931513: with no build of their own saved the doc tests compiled
/// 249 crates again, 3 m 19 s, on every run. Requirement proved: the job that runs them saves its
/// build from main, so a moved lockfile costs that compile once.
#[test]
fn the_doc_test_job_saves_the_build_they_need() -> TestResult {
    let (text, home, key) = doc_job()?;
    let saves = |text: &str| -> Result<bool, Box<dyn Error>> {
        let body = crate::ci_compile_cache::jobs(text)
            .into_iter()
            .find(|job| job.0 == home)
            .ok_or("the doc-test job is there")?
            .1;
        Ok(!body.contains("save-cache: "))
    };
    assert!(saves(&text)?, "{home} runs the doc tests and saves nothing");
    let held = format!("          cache-key: {key}\n");
    let lost = text.replacen(
        &held,
        &format!("{held}          save-cache: \"false\"\n"),
        1,
    );
    assert!(!saves(&lost)?, "a job that saves nothing passes");
    Ok(())
}

/// Source: #1411. The doc tests changed jobs three times as the queue went from 89 jobs to 27,
/// and a rule that knew them by one job's name would have gone quiet each time. Requirement
/// proved: whichever job runs them, a job that waits on it is refused by name.
#[test]
fn the_rule_follows_the_doc_tests_to_any_job() -> TestResult {
    let (text, _, _) = doc_job()?;
    let idle = text.replacen(STEP, "      - name: Doc test run\n", 1);
    let ids: Vec<&str> = crate::ci_compile_cache::jobs(&text)
        .into_iter()
        .filter(|job| job.1.contains("    needs: changes\n") && job.1.contains("cache-key: "))
        .map(|(id, _)| id)
        .collect();
    assert!(ids.len() > 8, "the jobs are read: {ids:?}");
    for (home, waiter) in ids.iter().zip(ids.iter().skip(1)).step_by(3) {
        let steps = |id: &str| -> Result<usize, Box<dyn Error>> {
            let job = idle
                .find(&format!("\n  {id}:\n"))
                .ok_or("the job is there")?;
            let at = idle.get(job..).and_then(|rest| rest.find("    steps:\n"));
            Ok(job.saturating_add(at.ok_or("the job has steps")?))
        };
        let (before, after) = idle
            .split_at_checked(steps(home)?.saturating_add("    steps:\n".len()))
            .ok_or("the steps are there")?;
        let moved =
            format!("{before}{STEP}        run: cargo test --workspace --doc --locked\n{after}");
        let (before, after) = moved
            .split_once(&format!("\n  {waiter}:\n"))
            .ok_or("the waiter is there")?;
        let waits = after.replacen(
            "    needs: changes\n",
            &format!("    needs: [changes, {home}]\n"),
            1,
        );
        let edited = format!("{before}\n  {waiter}:\n{waits}");
        let (code, stderr) = judge(&format!("doc-path-at-{home}"), &text, &edited)?;
        let named = format!(
            "{waiter} waits on {home}, which runs the doc tests: only build_verdict may (#1095)"
        );
        assert_eq!(code, Some(1), "{home}: {stderr}");
        assert!(stderr.contains(&named), "{named}: {stderr}");
    }
    Ok(())
}

/// Catches a sliced shard that loses tests without a sound. nextest's
/// `--partition slice:N/M` runs only the Nth of M parts, so a slice row
/// dropped, named twice, or cut two ways leaves tests that no job runs, and
/// every job still ends green. A runtime group became two slices after a slow
/// runner cancelled it at its 5 minute cap (run 45399189913).
#[test]
fn every_sliced_archive_runs_each_slice_once() -> TestResult {
    let last = "archive: workspace, partition: \"slice:2/2\"";
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(repo.join(WORKFLOW))?;
    let row = ci
        .lines()
        .find(|line| line.contains(last))
        .ok_or("the last workspace slice must exist")?;
    let cases = [
        (
            "slices-twice",
            last.to_owned(),
            last.replacen("2/2", "1/2", 1),
            "runs workspace as slices [1, 1] of 2",
        ),
        (
            "slices-dropped",
            format!("{row}\n"),
            String::new(),
            "runs workspace as slices [1] of 2",
        ),
        (
            "slices-two-cuts",
            last.to_owned(),
            last.replacen("2/2", "2/3", 1),
            "cuts workspace [2, 3] ways at once",
        ),
    ];
    for (case, from, to, named) in cases {
        let (code, stderr) = judge(case, &from, &to)?;
        assert_eq!(code, Some(1), "{case}: {stderr}");
        assert!(stderr.contains(named), "{case}: {named}: {stderr}");
    }
    Ok(())
}

/// PR 1137 moved three cited lines. The pre-commit fast gate skipped the 1 s
/// `doc-citations` lane, so only the hosted run refused it, one full CI run
/// later. The committed lane table keeps it in the fast set.
#[test]
fn the_fast_gate_runs_the_doc_citations_lane() -> TestResult {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let table = fs::read_to_string(repo.join("scripts/gate-lanes.toml"))?;
    let lane = table
        .split("[[lane]]")
        .find(|lane| lane.lines().any(|line| line == "id = \"doc-citations\""))
        .ok_or("no doc-citations lane")?;
    assert!(
        lane.lines().any(|line| line == "fast = true"),
        "doc-citations runs in the pre-commit fast gate:\n{lane}"
    );
    Ok(())
}
