//! What the `logical_ci` job promises: it reports and never blocks a merge, and it hands the
//! units it compiled to the shared store.

use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// The `logical_ci` workflow: this crate sits at `crates/lgwks-deps`.
fn workflow() -> Result<String, Box<dyn Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/logical_ci.yml");
    Ok(fs::read_to_string(path)?)
}

/// Director 2026-11-24: "LOGICAL CI WILL NEVER FUCKING CAUSE A REPO TO STOP MERGE IF IT FAILS".
/// Every step of the logical_ci job continues on error and the last one reports the verdict with
/// exit 0, so no verdict and no setup failure turns the check red. It still fails closed: each
/// step that runs the downloaded engine waits for the seal to verify. The controls: a step that
/// can fail the job, a report that exits 1, and an engine step that runs unverified.
#[test]
fn the_logical_ci_verdict_never_fails_the_job() -> TestResult {
    let text = workflow()?;
    assert_eq!(never_blocks_problems(&text), Vec::<String>::new());
    let controls = [
        (
            "      - name: Prepare this repository's Rust\n        continue-on-error: true\n",
            "      - name: Prepare this repository's Rust\n",
            "step `Prepare this repository's Rust` can fail the job",
        ),
        (
            "(reported, never a merge gate)\" ;; esac",
            "(reported, never a merge gate)\"; exit 1 ;; esac",
            "the verdict report exits 1",
        ),
        (
            "      - name: Init tenant policy (idempotent by policy version)\n        if: steps.verify.outcome == 'success'\n",
            "      - name: Init tenant policy (idempotent by policy version)\n",
            "step `Init tenant policy (idempotent by policy version)` runs the engine before its seal verifies",
        ),
    ];
    for (from, to, named) in controls {
        let broken = text.replacen(from, to, 1);
        assert_ne!(
            broken, text,
            "the text the control mutates must exist: {from}"
        );
        assert_eq!(
            never_blocks_problems(&broken),
            vec![named.to_owned()],
            "{named}"
        );
    }
    Ok(())
}

/// Each way the logical_ci job could turn its check red or run an unverified engine.
fn never_blocks_problems(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for step in text.split("\n      - ").skip(1) {
        // A named step's first line is its `name:`; the checkout's is its `uses:`.
        let Some(first) = step.lines().next() else {
            continue;
        };
        let name = first.trim_start_matches("name: ");
        if name == "Report the verdict" {
            if step.contains("exit 1") {
                problems.push("the verdict report exits 1".to_owned());
            }
            continue;
        }
        if !step.contains("\n        continue-on-error: true\n") {
            problems.push(format!("step `{name}` can fail the job"));
        }
        let runs_engine = step.contains("logical_ci-${LCI_PLATFORM}\"")
            && !step.contains("test -f \"$RUNNER_TEMP/logical_ci-record.json\" || exit 0");
        if runs_engine
            && !name.starts_with("Download")
            && !step.contains("if: steps.verify.outcome == 'success'")
        {
            problems.push(format!(
                "step `{name}` runs the engine before its seal verifies"
            ));
        }
    }
    if !text.contains("      - name: Report the verdict\n        if: always()\n") {
        problems.push("the job has no verdict report that always runs".to_owned());
    }
    problems
}

/// Run 48125660067 (a main push): the job compiled through kache, ended without stopping its
/// daemon ("Terminate orphan process: kache-engine"), and so published nothing a pull request
/// could read; its build step took 668 s on an exact dependency-cache hit. The report step is the
/// owner that drains the queue, so it follows the engine and runs whatever the engine did.
#[test]
fn the_logical_ci_job_drains_kache_after_the_engine_whatever_it_did() -> TestResult {
    let text = workflow()?;
    assert!(
        text.contains("\npermissions:\n  contents: read\n  packages: write\n"),
        "the job's token cannot read or write kache's store in GHCR: run 48165526287 had 0 of 700 downloads"
    );
    let drain = "      - name: Drain kache's uploads and report the hit rate\n        if: always()\n        continue-on-error: true\n        uses: ./.github/actions/kache-report\n";
    let at = text
        .find(drain)
        .ok_or("logical_ci.yml never drains kache's uploads with `if: always()`")?;
    let engine = text
        .find("- name: Run ci and keep the sealed record")
        .ok_or("logical_ci.yml has no engine step")?;
    assert!(at > engine, "the drain runs before the engine's lanes end");
    let report = text
        .find("      - name: Report the verdict\n")
        .ok_or("logical_ci.yml has no verdict report")?;
    assert!(at < report, "the drain runs after the verdict is reported");
    Ok(())
}
