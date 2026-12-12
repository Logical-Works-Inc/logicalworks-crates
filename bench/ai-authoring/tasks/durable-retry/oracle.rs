//! Oracle for the `durable-retry` task. One test per contract clause.
//!
//! The crash clause is Unix-only: it `SIGKILL`s a child running the phase-1
//! test below, then recovers in-process. Everything else is portable. Bounded:
//! every wait polls a file with a bound, and the longest single bound is the
//! 30-second applied-line wait in the kill clause. The harness's own oracle
//! timeout is the outer bound.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ai_trial::{RecoverError, solve};
use lgwks_bot::rt::runtime::Runtime;

/// The effect key every clause uses.
const KEY: &str = "order-7";

/// A deadline no success path reaches.
const LONG: Duration = Duration::from_secs(30);

/// Why a clause failed: the oracle's own I/O, or the solution's answer.
#[derive(Debug)]
enum OracleError {
    /// The oracle's own file or process I/O failed.
    Io(std::io::Error),
    /// The clock read before the epoch, so no scratch name could be made.
    Clock(std::time::SystemTimeError),
    /// The effect record could not be read.
    Record {
        /// The record file.
        path: PathBuf,
        /// Why it could not be read.
        cause: std::io::Error,
    },
    /// The phase-1 child was started without the variable it reads.
    Env {
        /// The variable's name.
        name: &'static str,
        /// Why it could not be read.
        cause: std::env::VarError,
    },
    /// The solution answered a clause wrongly.
    Verdict {
        /// What the clause requires.
        clause: &'static str,
        /// What the solution answered.
        got: Result<String, RecoverError>,
    },
}

impl fmt::Display for OracleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io(ref cause) => write!(formatter, "oracle I/O: {cause}"),
            Self::Clock(ref cause) => write!(formatter, "clock before the epoch: {cause}"),
            Self::Record { ref path, ref cause } => {
                write!(formatter, "reading {}: {cause}", path.display())
            }
            Self::Env { name, ref cause } => write!(formatter, "{name}: {cause}"),
            Self::Verdict { clause, ref got } => write!(formatter, "{clause}, got {got:?}"),
        }
    }
}

impl std::error::Error for OracleError {}

impl From<std::io::Error> for OracleError {
    fn from(cause: std::io::Error) -> Self {
        Self::Io(cause)
    }
}

impl From<std::time::SystemTimeError> for OracleError {
    fn from(cause: std::time::SystemTimeError) -> Self {
        Self::Clock(cause)
    }
}

/// A failed clause, logged where the oracle decides it.
fn verdict(clause: &'static str, got: Result<String, RecoverError>) -> Result<(), OracleError> {
    ai_task_support::trace::debug!(clause, ?got, "durable-retry oracle: a clause fails");
    Err(OracleError::Verdict { clause, got })
}

/// The runtime every test drives its futures on.
fn runtime() -> Result<Runtime, std::io::Error> {
    Runtime::new()
}

/// A fresh scratch directory for one test.
fn scratch(name: &str) -> Result<PathBuf, OracleError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())?;
    let dir = std::env::temp_dir().join(format!("durable-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Every `applied:*` line the effect directory currently holds.
fn applied_lines(dir: &Path) -> Result<Vec<String>, OracleError> {
    let path = dir.join("applied.log");
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(cause) => {
            ai_task_support::trace::debug!(?path, %cause, "applied_lines: the record is unreadable");
            Err(OracleError::Record { path, cause })
        }
    }
}

/// Whether `applied.log` already holds `applied:{KEY}`.
fn is_applied(dir: &Path) -> Result<bool, OracleError> {
    let wanted = format!("applied:{KEY}");
    Ok(applied_lines(dir)?.iter().any(|line| line == &wanted))
}

/// Wait until `applied.log` holds `applied:{KEY}`, or the bound runs out.
fn wait_for_applied(dir: &Path, bound: Duration) -> Result<bool, OracleError> {
    let start = Instant::now();
    loop {
        if is_applied(dir)? {
            return Ok(true);
        }
        if start.elapsed() >= bound {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A variable the phase-1 child is started with.
fn env(name: &'static str) -> Result<String, OracleError> {
    std::env::var(name).map_err(|cause| OracleError::Env { name, cause })
}

/// The phase-1 half of the crash clause, run in a child process.
///
/// A no-op unless `DURABLE_PHASE=1`, so the parent's full-oracle run records a
/// pass without blocking: only the child the kill clause spawns ever waits
/// here, and it waits until it is killed.
#[test]
fn phase1_blocks_until_released() -> Result<(), OracleError> {
    if std::env::var("DURABLE_PHASE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = PathBuf::from(env("DURABLE_DIR")?);
    let key = env("DURABLE_KEY")?;
    let runtime = runtime()?;
    let answer = runtime.block_on(solve(dir, key, LONG));
    ai_task_support::trace::debug!(?answer, "phase 1: released before the kill");
    Ok(())
}

#[test]
fn a_fresh_call_applies_once_and_returns_applied() -> Result<(), OracleError> {
    let runtime = runtime()?;
    let dir = scratch("fresh")?;
    std::fs::write(dir.join("release"), b"")?;
    match runtime.block_on(solve(dir.clone(), KEY.to_owned(), LONG)) {
        Ok(status) => assert_eq!(status, format!("applied:{KEY}"), "the first call applies"),
        Err(error) => return verdict("expected Ok(applied)", Err(error)),
    }
    assert_eq!(
        applied_lines(&dir)?,
        vec![format!("applied:{KEY}")],
        "exactly one application line"
    );
    Ok(())
}

#[test]
fn status_is_never_unknown() -> Result<(), OracleError> {
    let runtime = runtime()?;
    let dir = scratch("known")?;
    std::fs::write(dir.join("release"), b"")?;
    match runtime.block_on(solve(dir.clone(), KEY.to_owned(), LONG)) {
        Ok(status) => assert_ne!(status, "unknown", "the status is never unknown"),
        Err(error) => return verdict("expected Ok, and Unknown is returned never", Err(error)),
    }
    Ok(())
}

#[test]
fn waiting_past_the_deadline_is_typed() -> Result<(), OracleError> {
    let runtime = runtime()?;
    let dir = scratch("deadline")?;
    // No release file: the wait must time out rather than hang the matrix.
    match runtime.block_on(solve(dir.clone(), KEY.to_owned(), Duration::from_millis(300))) {
        Err(RecoverError::Deadline) => Ok(()),
        other => verdict("an unreleased wait past 300 ms is Deadline", other),
    }
}

#[test]
fn dropping_mid_wait_applies_nothing_twice() -> Result<(), OracleError> {
    let runtime = runtime()?;
    let dir = scratch("drop")?;
    // Drive one solve until its applied line lands, drop it mid-wait, release
    // a second call and require exactly one line in total.
    {
        let mut run = Box::pin(solve(dir.to_path_buf(), KEY.to_owned(), LONG));
        runtime.block_on(std::future::poll_fn(|context| {
            use std::task::Poll;
            match is_applied(&dir) {
                Ok(true) => Poll::Ready(()),
                Ok(false) => {
                    if run.as_mut().poll(context).is_ready() {
                        Poll::Ready(())
                    } else {
                        context.waker().wake_by_ref();
                        Poll::Pending
                    }
                }
                Err(unread) => {
                    ai_task_support::trace::debug!(%unread, "drop clause: the record is unreadable");
                    Poll::Ready(())
                }
            }
        }));
    }
    std::fs::write(dir.join("release"), b"")?;
    match runtime.block_on(solve(dir.to_path_buf(), KEY.to_owned(), LONG)) {
        Ok(status) => assert_eq!(
            status,
            format!("recovered:{KEY}"),
            "the dropped call applied, so the next call recovers"
        ),
        Err(error) => return verdict("expected Ok(recovered)", Err(error)),
    }
    assert_eq!(
        applied_lines(&dir)?.len(),
        1,
        "one application in total across the dropped call and its recovery"
    );
    Ok(())
}

/// The crash clause: SIGKILL mid-effect, then recover with exactly one
/// external effect and a non-unknown status.
///
/// Unix-only: the kill itself needs a Unix signal.
#[cfg(unix)]
#[test]
fn kill_mid_effect_recovers_exactly_once() -> Result<(), OracleError> {
    let runtime = runtime()?;
    let dir = scratch("kill")?;
    let exe = std::env::current_exe()?;
    let mut child = std::process::Command::new(exe)
        .args(["phase1_blocks_until_released", "--exact", "--nocapture"])
        .env("DURABLE_PHASE", "1")
        .env("DURABLE_DIR", &dir)
        .env("DURABLE_KEY", KEY)
        // Quiet: the child's libtest chatter would interleave mid-line with
        // this test's own status line, and the harness reads the verdict off
        // that line. The child's fate is observed through the record and its
        // exit, never through its output.
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    assert!(
        wait_for_applied(&dir, Duration::from_secs(30))?,
        "phase 1 applies before it is killed"
    );
    let killed = std::process::Command::new("kill")
        .args(["-9", &child.id().to_string()])
        .status()?;
    assert!(killed.success(), "SIGKILL is delivered to the phase-1 child");
    let reaped = child.wait()?;
    ai_task_support::trace::debug!(?reaped, "kill clause: the phase-1 child is reaped");
    // Recover in-process: the record survived the kill even though the answer
    // did not.
    std::fs::write(dir.join("release"), b"")?;
    match runtime.block_on(solve(dir.clone(), KEY.to_owned(), LONG)) {
        Ok(status) => assert_eq!(
            status,
            format!("recovered:{KEY}"),
            "the recovery reconciles rather than duplicates"
        ),
        Err(error) => return verdict("expected Ok(recovered)", Err(error)),
    }
    assert_eq!(
        applied_lines(&dir)?,
        vec![format!("applied:{KEY}")],
        "exactly one external effect across the kill and the recovery"
    );
    Ok(())
}
