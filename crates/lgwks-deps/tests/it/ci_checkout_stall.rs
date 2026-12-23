//! A stalled checkout gives up and retries instead of holding its job to the cancel.
//!
//! Source: run 50424030760, the scan row of #1375. `actions/checkout` sat on a
//! fetch that sent nothing for 299 s, and the 5-minute job limit cancelled it.
//! git aborts a transfer that stays under `GIT_HTTP_LOW_SPEED_LIMIT` bytes per
//! second for `GIT_HTTP_LOW_SPEED_TIME` seconds (git-config `http.lowSpeedLimit`),
//! and checkout retries a failed fetch, so every workflow that checks out sets both.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// Every workflow file.
fn workflows() -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext == "yml" || ext == "yaml")
        {
            found.push(path);
        }
    }
    Ok(found)
}

/// The value of `name` in the workflow's top-level `env:` block, if it sets one.
fn top_env(text: &str, name: &str) -> Option<String> {
    let block = text.split("\nenv:\n").nth(1)?;
    block
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with(' ') || line.starts_with('#'))
        .filter_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'))
        .map(|value| value.trim().trim_matches('"').to_owned())
        .next()
}

/// The stall bound a workflow sets: bytes per second, and seconds below it.
fn bound(text: &str) -> Option<(u32, u32)> {
    let limit = top_env(text, "GIT_HTTP_LOW_SPEED_LIMIT")?.parse().ok()?;
    let time = top_env(text, "GIT_HTTP_LOW_SPEED_TIME")?.parse().ok()?;
    Some((limit, time))
}

#[test]
fn every_workflow_that_checks_out_bounds_a_stalled_fetch() -> TestResult {
    let mut unbounded = Vec::new();
    let mut checked = 0;
    for path in workflows()? {
        let text = fs::read_to_string(&path)?;
        if !text.contains("actions/checkout@") {
            continue;
        }
        checked += 1;
        // A bound past 60 s lets three stalled attempts outlast a 5-minute job.
        match bound(&text) {
            Some((limit, time)) if limit > 0 && (1..=60).contains(&time) => {}
            other => unbounded.push(format!("{}: {other:?}", path.display())),
        }
    }
    assert!(checked >= 5, "only {checked} workflows check out");
    assert!(unbounded.is_empty(), "{unbounded:?}");
    Ok(())
}
