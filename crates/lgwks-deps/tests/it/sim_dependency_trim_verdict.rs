//! The trim believes a job's verdict (ADR 0137). These hold that verdict to every workflow that
//! calls `hosted-rust`, and to every cargo step of a job, not to the one case a review named.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ci_compile_cache::jobs;
use crate::gh_expr::{Ctx, condition, put};
use crate::replay::{Failure, refuse};
use crate::sim_workspace_layer::action;

const RESTORE: &str = "- name: Restore main's nearest dependency build under a moved lockfile";
const REFS: [&str; 6] = [
    "refs/heads/main",
    "refs/heads/main-2",
    "refs/heads/release/main",
    "refs/tags/main",
    "refs/pull/7/merge",
    "refs/heads/gh-readonly-queue/main/pr-7-abc",
];
const TOOLCHAINS: [&str; 4] = [
    "nightly-2026-12-19",
    "nightly-2027-01-01",
    "1.100.1",
    "stable",
];

fn workflows() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows")
}

/// The `if:` of the step that lays an older build under a job.
fn restore_condition() -> Result<String, Failure> {
    let text = action("hosted-rust")?;
    let found = text
        .lines()
        .skip_while(|line| line.trim() != RESTORE)
        .find_map(|line| line.trim().strip_prefix("if: "));
    match found {
        Some(expression) => Ok(expression.to_owned()),
        None => Err("the restore step has no condition".into()),
    }
}

/// Every workflow that calls `hosted-rust`: its name, and whether a step of it may fail unseen.
fn callers() -> Result<Vec<(String, bool)>, Failure> {
    let mut found = Vec::new();
    for entry in fs::read_dir(workflows())? {
        let text = fs::read_to_string(entry?.path())?;
        if !text.contains("uses: ./.github/actions/hosted-rust") {
            continue;
        }
        let Some(name) = text.lines().find_map(|line| line.strip_prefix("name: ")) else {
            return refuse("a workflow that builds has no name");
        };
        let hides = text
            .lines()
            .any(|line| line.trim().starts_with("continue-on-error:"));
        found.push((name.trim().to_owned(), hides));
    }
    found.sort();
    Ok(found)
}

#[test]
fn no_workflow_that_can_hide_a_cut_short_build_ever_trims_on_main() -> Result<(), Failure> {
    // logical_ci's build is killed at 14 minutes and the job still says success. Any workflow that
    // can do that must start main empty, while pull requests and the queue keep their warm start.
    let callers = callers()?;
    let named = |wanted: &str| callers.iter().any(|entry| entry.0 == wanted);
    if !named("ci") || !callers.iter().any(|entry| entry.1) {
        return refuse(format!("the sweep has nothing to tell apart: {callers:?}"));
    }
    let expression = restore_condition()?;
    let mut cases = Vec::new();
    for &(ref name, hides) in &callers {
        for reference in REFS {
            for toolchain in TOOLCHAINS {
                for warm in ["", "nightly-2027-01-01"] {
                    for hit in ["", "false", "true"] {
                        cases.push((name.as_str(), hides, reference, toolchain, warm, hit));
                    }
                }
            }
        }
    }
    for (name, hides, reference, toolchain, warm, hit) in cases {
        let mut ctx = Ctx::new();
        put(&mut ctx, "steps.base-paths.outcome", "success");
        put(&mut ctx, "steps.rust-cache.outputs.cache-hit", hit);
        put(&mut ctx, "github.ref", reference);
        put(&mut ctx, "github.workflow", name);
        put(&mut ctx, "steps.pin.outputs.toolchain", toolchain);
        put(&mut ctx, "steps.warm.outputs.toolchain", warm);
        let restores = condition(&expression, &ctx)?;
        let main = reference == "refs/heads/main";
        let story = format!("{name} {reference} {toolchain} warm={warm:?} hit={hit:?}");
        if hit == "true" && restores {
            return refuse(format!("an older build lands over an exact hit: {story}"));
        }
        if hit != "true" && !main && !restores {
            return refuse(format!("a pull request or the queue starts cold: {story}"));
        }
        if main && restores && (hides || !toolchain.starts_with("nightly-") || !warm.is_empty()) {
            return refuse(format!(
                "main would trim a build it cannot vouch for: {story}"
            ));
        }
        let owed = name == "ci" && toolchain.starts_with("nightly-") && warm.is_empty();
        if main && hit != "true" && owed && !restores {
            return refuse(format!(
                "main of ci starts empty after a lock move: {story}"
            ));
        }
    }
    Ok(())
}

#[test]
fn no_job_compiles_after_the_step_that_drops_what_nothing_has_read() -> Result<(), Failure> {
    // A cargo step added under the report reads its units after the trim took them, and the
    // entry main saves holds none of them: every pull request compiles them again.
    let text = fs::read_to_string(workflows().join("ci.yml"))?;
    let mut reported = 0_usize;
    for (job, body) in jobs(&text) {
        let mut after = body
            .lines()
            .skip_while(|line| line.trim() != "uses: ./.github/actions/kache-report");
        if after.next().is_none() {
            continue;
        }
        reported = reported.saturating_add(1);
        let late = after.map(str::trim).find(|line| {
            !line.starts_with('#')
                && (line.contains("cargo ")
                    || line.contains("ci-local")
                    || line.contains("cargo-nextest nextest"))
        });
        if let Some(line) = late {
            return refuse(format!("{job} compiles after its report: {line}"));
        }
    }
    if reported < 10 {
        return refuse(format!("only {reported} jobs were seen to report"));
    }
    Ok(())
}
