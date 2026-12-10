//! The `logical_ci` job runs on a hosted Linux runner, where the pinned engine contains its lanes.
//!
//! Source: run 44148839889. On `ubuntu-24.04-arm` logical_ci v0.4.3 refused `ci` before any lane
//! ran: "open containment: ... the run is refused until per-run key isolation lands" (exit 2,
//! UNMEASURED). Linux containment landed with logical_ci#85 (closed 2026-11-24), and the job on the
//! hosted Mac then took 620 s to 863 s (runs 48213887178, 48209488797, 48202729314) against the
//! 300 s every gate owes (the Director, 2026-12-08: "I WANT ENTIRE CI TO BE UNDER 5 MINUTES").
//! Requirement proved: the job runs on `ubuntu-24.04-arm`, free on a public repository, with the
//! release's Linux bytes and the Linux verifier's pinned hash, and a control that moves it back to
//! the Mac or to the other platform's bytes is named.

use std::path::{Path, PathBuf};

/// What every test here returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The repository root this crate sits in.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The value of the job-level env key `name`.
fn env_value<'text>(workflow: &'text str, name: &str) -> Option<&'text str> {
    let prefix = format!("{name}:");
    workflow
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix.as_str()))
        .map(|value| value.trim().trim_matches('\''))
}

/// Why `workflow` does not run the engine on hosted Linux with the Linux bytes, one line per way.
fn runner_problems(workflow: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let runner = workflow
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("runs-on:"))
        .map(str::trim);
    if runner != Some("ubuntu-24.04-arm") {
        problems.push(format!(
            "logical_ci.yml runs the gate on {runner:?}, not the free hosted Linux runner"
        ));
    }
    if env_value(workflow, "LCI_PLATFORM") != Some("linux-arm64") {
        problems.push("logical_ci.yml does not run the engine's Linux bytes".to_owned());
    }
    if workflow.contains("macos-arm64") {
        problems.push("logical_ci.yml still names the macOS bytes".to_owned());
    }
    problems
}

/// Source: run 48231158312 on hosted Linux, logical_ci v0.4.12: A02 54 s and A10 1.9 s passed, and
/// A11 (`nextest -p lgwks_deps --run-ignored=all`, the whole suite) was killed at 397 s of its
/// 420 s budget, so no pull request could finish under 300 s with it. Requirement proved (ADR
/// 0118): a pull request adopts the gates A02 and A10, and a push to `main` adopts every family.
#[test]
fn a_pull_request_runs_the_fast_gates_and_main_runs_every_gate() -> TestResult {
    let workflow = std::fs::read_to_string(root().join(".github/workflows/logical_ci.yml"))?;
    assert_eq!(
        env_value(&workflow, "LCI_GATES"),
        Some("${{ github.event_name == 'pull_request' && 'A02,A10' || '' }}"),
        "a pull request adopts A02 and A10, every other event the engine's default set"
    );
    let slow = workflow.replacen("'A02,A10'", "'A02,A10,A11'", 1);
    assert_ne!(slow, workflow, "the gate list the control edits must exist");
    assert!(
        env_value(&slow, "LCI_GATES").is_some_and(|gates| gates.contains("A11")),
        "a pull request that adopts A11 is named by the value the control reads"
    );
    Ok(())
}

/// The committed job runs on hosted Linux with the Linux engine, and each way back is named.
#[test]
fn the_logical_ci_gate_runs_on_hosted_linux_with_the_linux_engine() -> TestResult {
    let workflow = std::fs::read_to_string(root().join(".github/workflows/logical_ci.yml"))?;
    assert_eq!(runner_problems(&workflow), Vec::<String>::new());

    let on_mac = workflow.replacen("runs-on: ubuntu-24.04-arm\n", "runs-on: macos-latest\n", 1);
    assert_ne!(
        on_mac, workflow,
        "the runner line the control moves must exist"
    );
    assert_eq!(
        runner_problems(&on_mac).len(),
        1,
        "a job moved back to the Mac is named"
    );

    let mac_bytes = workflow.replacen("LCI_PLATFORM: linux-arm64", "LCI_PLATFORM: macos-arm64", 1);
    assert_ne!(
        mac_bytes, workflow,
        "the platform line the control swaps must exist"
    );
    let found = runner_problems(&mac_bytes);
    assert!(
        found.iter().any(|line| line.contains("Linux bytes")),
        "a job that runs the macOS engine is named: {found:?}"
    );

    let mac_path = workflow.replacen("logical_ci-${LCI_PLATFORM}", "logical_ci-macos-arm64", 1);
    assert_ne!(
        mac_path, workflow,
        "the asset path the control hardcodes must exist"
    );
    assert_eq!(
        runner_problems(&mac_path),
        vec!["logical_ci.yml still names the macOS bytes".to_owned()],
        "a step that names the macOS asset while the platform stays Linux is named"
    );
    Ok(())
}

/// The ADR's file, read whole.
const ADR_0118: &str = "docs/adr/0118-the-logical-ci-job-runs-on-hosted-linux-and-a-pull-request-runs-its-fast-gates.md";

/// Each `gate_runner::<name>` that `adr` cites with no `fn <name>(` in `source`.
fn missing_citations(adr: &str, source: &str) -> Vec<String> {
    adr.split("`gate_runner::")
        .skip(1)
        .filter_map(|rest| rest.split('`').next())
        .filter(|name| !name.is_empty() && !source.contains(&format!("fn {name}(")))
        .map(str::to_owned)
        .collect()
}

/// Source: SD-7 (a doc claims only what a test enforces). ADR 0118's Verification names the tests
/// that hold its decision; a renamed or deleted test leaves the ADR citing nothing. Requirement
/// proved: every `gate_runner::` test the ADR cites exists here, and a dropped one is named.
#[test]
fn adr_0118_cites_only_tests_that_exist() -> TestResult {
    let adr = std::fs::read_to_string(root().join(ADR_0118))?;
    let source = std::fs::read_to_string(root().join("crates/lgwks-deps/tests/it/gate_runner.rs"))?;
    assert!(
        adr.contains("`gate_runner::"),
        "ADR 0118 cites the tests that hold it"
    );
    assert_eq!(missing_citations(&adr, &source), Vec::<String>::new());

    // Built at run time, so this file holds the cited test's `fn` line once, at its definition.
    let cited = "a_pull_request_runs_the_fast_gates_and_main_runs_every_gate";
    let renamed = source.replacen(&format!("fn {cited}("), "fn renamed(", 1);
    assert_ne!(renamed, source, "the test the control renames must exist");
    assert_eq!(
        missing_citations(&adr, &renamed),
        vec![cited.to_owned()],
        "a cited test that no longer exists is named"
    );
    Ok(())
}
