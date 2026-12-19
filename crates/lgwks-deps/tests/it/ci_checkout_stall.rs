//! A stalled checkout gives up and retries instead of holding its job to the cancel.
//!
//! Source: run 50424030760, the scan row of #1375. `actions/checkout` sat on a
//! fetch that sent nothing for 299 s, and the 5-minute job limit cancelled it.
//! git aborts a transfer that stays under `GIT_HTTP_LOW_SPEED_LIMIT` bytes per
//! second for `GIT_HTTP_LOW_SPEED_TIME` seconds (git-config `http.lowSpeedLimit`),
//! and checkout retries a failed fetch, so every workflow that checks out sets both.

use std::error::Error;
use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

/// The repository root.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every workflow file, sorted.
fn workflows() -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(repo().join(".github/workflows"))? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext == "yml" || ext == "yaml")
        {
            found.push(path);
        }
    }
    found.sort();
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

#[test]
fn a_bound_outside_the_top_env_block_does_not_count() {
    let in_a_job = "on: push\njobs:\n  a:\n    env:\n      GIT_HTTP_LOW_SPEED_LIMIT: 1000\n      \
                    GIT_HTTP_LOW_SPEED_TIME: 20\n";
    assert_eq!(bound(in_a_job), None);
    let at_top = "on: push\nenv:\n  GIT_HTTP_LOW_SPEED_LIMIT: \"1000\"\n  GIT_HTTP_LOW_SPEED_TIME: 20\njobs: {}\n";
    assert_eq!(bound(at_top), Some((1000, 20)));
    assert_eq!(
        bound("on: push\nenv:\n  GIT_HTTP_LOW_SPEED_LIMIT: 1000\n"),
        None
    );
    assert_eq!(
        bound(
            "on: push\nenv:\n  GIT_HTTP_LOW_SPEED_LIMIT: 1000\njobs:\n  GIT_HTTP_LOW_SPEED_TIME: 20\n"
        ),
        None
    );
}

/// A server that accepts the fetch and never answers is abandoned by git under
/// the bound ci.yml sets; an unbounded git waits until the job is cancelled, and
/// nextest's slow-test limit then fails this test.
#[test]
fn a_stalled_server_ends_git_within_the_workflow_bound() -> TestResult {
    let ci = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    let (limit, time) = bound(&ci).ok_or("ci.yml sets no stall bound")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let home = std::env::temp_dir().join(format!("lgwks-stall-{}-{port}", std::process::id()));
    std::thread::scope(|scope| -> TestResult {
        // Hold the connection open, reading and never writing, until git leaves.
        let server = scope.spawn(|| {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut sink = [0_u8; 4096];
                while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
            }
        });
        let out = Command::new("git")
            .args(["ls-remote", &format!("http://127.0.0.1:{port}/repo.git")])
            .env("GIT_HTTP_LOW_SPEED_LIMIT", limit.to_string())
            .env("GIT_HTTP_LOW_SPEED_TIME", time.to_string())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("no_proxy", "*")
            .env("NO_PROXY", "*")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &home)
            .stdin(Stdio::null())
            .output()?;
        server
            .join()
            .map_err(|panic| format!("the stalled server thread panicked: {panic:?}"))?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "git read nothing yet succeeded: {stderr}"
        );
        assert!(
            stderr.contains("too slow"),
            "git left for another reason: {stderr}"
        );
        Ok(())
    })
}
