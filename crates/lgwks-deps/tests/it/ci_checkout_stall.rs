//! A stalled checkout gives up and retries instead of holding its job to the cancel.
//!
//! Source: run 50424030760, the scan row of #1375. `actions/checkout` sat on a
//! fetch that sent nothing for 299 s, and the 5-minute job limit cancelled it.
//! git aborts a transfer that stays under `GIT_HTTP_LOW_SPEED_LIMIT` bytes per
//! second for `GIT_HTTP_LOW_SPEED_TIME` seconds (git-config `http.lowSpeedLimit`),
//! and checkout retries a failed fetch, so every workflow that checks out sets both.
//! The top-level `env:` block is the one place either is set: a job, a step or a
//! `git -c` that sets it again could loosen it, so any second setting is refused.
//! A name built at run time (a variable, `eval`) is outside what a text read sees.

use std::error::Error;
use std::fs;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

/// The repository root.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The stall bound's two variables.
const NAMES: [&str; 2] = ["GIT_HTTP_LOW_SPEED_LIMIT", "GIT_HTTP_LOW_SPEED_TIME"];

/// Every YAML file under `dir`, at any depth, sorted.
fn yaml_under(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(next)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "yml" || ext == "yaml")
            {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Every workflow file, sorted.
fn workflows() -> Result<Vec<PathBuf>, Box<dyn Error>> {
    yaml_under(&repo().join(".github/workflows"))
}

/// Each place `text` could set the stall bound again past its top-level `env:`
/// block: a second mention of either variable, git's own `http.lowSpeed*` keys,
/// or git's config-from-environment variables. `allowed` is how many mentions of
/// each variable the file may hold: one in a workflow, none in an action.
fn overrides(text: &str, allowed: usize) -> Vec<String> {
    let mut found = Vec::new();
    for name in NAMES {
        let seen = text.matches(name).count();
        if seen != allowed {
            found.push(format!("{name} written {seen} times, not {allowed}"));
        }
    }
    let lower = text.to_ascii_lowercase();
    for key in [
        "lowspeed",
        "git_config_count",
        "git_config_parameters",
        "git_config_global",
    ] {
        if lower.contains(key) {
            found.push(format!("sets git config through {key}"));
        }
    }
    found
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

/// A job, a step or a composite action that sets the bound again could set it to
/// zero, which git reads as no bound at all.
#[test]
fn no_workflow_or_action_sets_the_stall_bound_twice() -> TestResult {
    let mut loose = Vec::new();
    for (dir, allowed) in [("workflows", 1), ("actions", 0)] {
        for path in yaml_under(&repo().join(".github").join(dir))? {
            let text = fs::read_to_string(&path)?;
            // A workflow with no checkout need not set the bound, but must not set it twice.
            let allowed = if allowed == 1 && !text.contains("GIT_HTTP_LOW_SPEED_LIMIT") {
                0
            } else {
                allowed
            };
            for found in overrides(&text, allowed) {
                loose.push(format!("{}: {found}", path.display()));
            }
        }
    }
    assert!(loose.is_empty(), "{loose:?}");
    Ok(())
}

#[test]
fn a_second_setting_of_the_bound_is_refused() {
    let top = "on: push\nenv:\n  GIT_HTTP_LOW_SPEED_LIMIT: \"1000\"\n  GIT_HTTP_LOW_SPEED_TIME: \"20\"\njobs:\n";
    assert_eq!(overrides(top, 1), Vec::<String>::new());
    for job in [
        "  a:\n    env:\n      GIT_HTTP_LOW_SPEED_TIME: \"0\"\n",
        "  a:\n    steps:\n      - env:\n          GIT_HTTP_LOW_SPEED_LIMIT: 0\n",
        "  a:\n    steps:\n      - run: echo GIT_HTTP_LOW_SPEED_TIME=0 >> \"$GITHUB_ENV\"\n",
        "  a:\n    steps:\n      - run: git -c http.lowSpeedTime=0 fetch\n",
        "  a:\n    steps:\n      - run: git config --global http.LOWSPEEDLIMIT 0\n",
        "  a:\n    env:\n      GIT_CONFIG_COUNT: 1\n",
        "  a:\n    env:\n      GIT_CONFIG_PARAMETERS: \"'http.lowSpeedTime'='0'\"\n",
        "  a:\n    env:\n      GIT_CONFIG_GLOBAL: /tmp/loose\n",
    ] {
        assert!(
            !overrides(&format!("{top}{job}"), 1).is_empty(),
            "passed: {job}"
        );
    }
    assert!(!overrides("runs:\n  env:\n    GIT_HTTP_LOW_SPEED_TIME: 0\n", 0).is_empty());
    assert!(!overrides("on: push\njobs:\n", 1).is_empty());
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
    let nonce = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
    let home = std::env::temp_dir().join(format!("lgwks-stall-{nonce:016x}"));
    std::thread::scope(|scope| -> TestResult {
        // Hold the connection open, reading and never writing, until git leaves.
        // The read deadline bounds a peer that never closes.
        let server = scope.spawn(|| {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut sink = [0_u8; 4096];
                if stream
                    .set_read_timeout(Some(Duration::from_secs(120)))
                    .is_ok()
                {
                    while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
                }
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
            .output();
        // If git never connected, the server still waits in accept: one connection
        // that closes at once ends it, so the join below always returns.
        drop(TcpStream::connect(("127.0.0.1", port))?);
        let out = out?;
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
