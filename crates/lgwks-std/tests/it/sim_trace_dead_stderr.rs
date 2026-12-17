//! A traced process whose standard error dies (a reader that hung up, a full
//! disk) keeps running: losing a log line never costs the process.
//!
//! The test binary starts itself again as the traced process, with standard
//! error on a pipe whose reader is gone. That child installs the subscriber
//! through the shipped `DebugConfig::install` and emits more than a pipe buffer
//! of events, so the writes fail with `EPIPE` whatever the timing. It must exit
//! as a passing test: before `log_internal_errors(false)`, `tracing-subscriber`
//! reported the failed write through `eprintln!`, which panicked.

use std::process::{Command, Stdio};

use lgwks_std::trace::DebugConfig;

/// Set in the child: it is the traced process, not the parent.
const CHILD_VAR: &str = "LGWKS_STD_DEAD_STDERR_CHILD";

/// Events the child emits: well past a 64 KiB pipe buffer at ~100 bytes each.
const EVENTS: u32 = 4_096;

/// What a test fails with.
type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_dead_standard_error_never_panics_a_traced_process() -> TestResult {
    if std::env::var_os(CHILD_VAR).is_some() {
        DebugConfig::new("dead-stderr-child").install()?;
        for event in 0..EVENTS {
            lgwks_std::trace::info!(event, "a line no one will read");
        }
        return Ok(());
    }
    let mut child = {
        // The reader closes at the end of this block, before the child can write
        // past one pipe buffer.
        let (_reader, writer) = std::io::pipe()?;
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "sim_trace_dead_stderr::a_dead_standard_error_never_panics_a_traced_process",
                "--test-threads=1",
            ])
            .env(CHILD_VAR, "1")
            .env("LGWKS_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(writer)
            .spawn()?
    };
    let status = child.wait()?;
    assert!(
        status.success(),
        "the traced process died when its standard error did: {status}"
    );
    Ok(())
}
