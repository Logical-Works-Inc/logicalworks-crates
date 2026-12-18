//! The reaper `stop_run` ends with, held to the run it stopped: a child of a
//! parallel test in the same process is never reaped by it, so that test's
//! own `wait` still gets its status (`No child processes` under `cargo test`).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::lgwks_scratch::{adopt_orphans, reap_adopted};

const DEADLINE: Duration = Duration::from_secs(10);

/// The run leaves a `cat` that ends only when a sibling's child ends, since
/// that child holds the write end of the pipe the `cat` reads. A reaper
/// waiting for any child meets the sibling's first and takes its status; one
/// that reaps the run's pids alone leaves it to the sibling.
#[test]
fn the_run_reaper_leaves_a_sibling_tests_child_alone() -> Result<(), String> {
    adopt_orphans()?;
    let (read_end, write_end) = std::io::pipe().map_err(|error| format!("no pipe: {error}"))?;
    let mut sibling = Command::new("sh")
        .args(["-c", "read -r line || exit 0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(write_end))
        .spawn()
        .map_err(|error| format!("the sibling could not start: {error}"))?;
    // A thread that ends hands its adoptees to the main thread, whose list is
    // the one a test-wide census reads: where a parallel test's ended run
    // leaves its orphans under `cargo test`.
    let left = std::thread::scope(|scope| {
        scope
            .spawn(move || start_run(read_end))
            .join()
            .map_err(|panic| format!("the run's thread panicked: {panic:?}"))
    })??;
    // The sibling's EOF ends it, and its end is the cat's EOF.
    let control = sibling.stdin.take().ok_or("the sibling has no stdin")?;
    std::mem::drop(control);
    reap_adopted(&[left], DEADLINE)?;
    let status = sibling
        .wait()
        .map_err(|error| format!("the reaper took the sibling's status: {error}"))?;
    assert!(status.success(), "the sibling ended {status}");
    let held = lgwks_std::process::adopted_descendants(&[left])
        .map_err(|error| format!("the test's children could not be read: {error}"))?;
    assert!(held.is_empty(), "the reaper left {held:?} unreaped");
    Ok(())
}

/// Start a shell that backgrounds a `cat` reading `input` and exits, and
/// return the `cat`'s pid once the shell is reaped.
fn start_run(input: std::io::PipeReader) -> Result<i32, String> {
    let mut run = Command::new("sh")
        .args(["-c", "exec 3<&0; cat <&3 >/dev/null & echo $!"])
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("the run could not start: {error}"))?;
    let stdout = run.stdout.take().ok_or("the run has no stdout")?;
    let first = BufReader::new(stdout).lines().next();
    run.wait()
        .map_err(|error| format!("the run could not be waited for: {error}"))?;
    match first {
        Some(Ok(line)) => line
            .trim()
            .parse::<i32>()
            .map_err(|error| format!("the run printed {line:?}, not its cat's pid: {error}")),
        other => Err(format!("the run never started its cat: {other:?}")),
    }
}
