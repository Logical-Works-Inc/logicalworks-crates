//! The bounded subprocess's tests: the deadline, the byte budgets, owned captures and the injected-fault
//! matrix (INV-DEP-8).

use std::ffi::OsString;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
use std::time::Duration;

use super::MetadataError;
use super::capture::{
    BoundedOutput, CaptureFiles, CleanupObligation, CleanupStep, Unresolved, run_bounded,
};
use super::collect::Collected;
use super::faults::{FaultPoint, Faults, TestResult, assert_paths_removed, retry_until_resolved};

/// A controllable stand-in for the `cargo` subprocess: sleep, flood, or
/// emit, with no network, no lockfile, and no toolchain beyond the
/// platform shell. `cfg`, not runtime detection: the command must exist
/// where the test compiles.
#[cfg(unix)]
fn sleeper() -> (&'static str, Vec<OsString>) {
    // Background-plus-wait, not a bare sleep: the shell forks a
    // grandchild that inherits the capture files, which is the shape
    // that held pipes open and defeated a pipe-based design on hosted
    // CI. Killing the direct child must still end the call at the
    // deadline even with the grandchild's descriptors open.
    (
        "sh",
        vec![OsString::from("-c"), OsString::from("sleep 10 & wait")],
    )
}

#[cfg(not(unix))]
fn sleeper() -> (&'static str, Vec<OsString>) {
    (
        "powershell",
        vec![
            OsString::from("-NoProfile"),
            OsString::from("-Command"),
            OsString::from("Start-Sleep -Seconds 10"),
        ],
    )
}

#[cfg(unix)]
fn stdout_flood() -> (&'static str, Vec<OsString>) {
    (
        "sh",
        vec![
            OsString::from("-c"),
            OsString::from("head -c 2000000 /dev/zero"),
        ],
    )
}

/// The Windows probes that must answer run under `cmd.exe`, not PowerShell:
/// on hosted `windows-latest` a cold PowerShell start outlasted the 30 s
/// ceiling for all four of them at once (run 41777272472), and `cmd` starts in
/// milliseconds. `/S` strips the one pair of quotes the standard library puts
/// around an argument holding spaces, so the loop reaches `cmd` as written.
#[cfg(not(unix))]
fn cmd(command: &str) -> (&'static str, Vec<OsString>) {
    (
        "cmd",
        vec![
            OsString::from("/D"),
            OsString::from("/S"),
            OsString::from("/C"),
            OsString::from(command),
        ],
    )
}

/// A loop that writes about 5 MB, far past the 32 KiB budget the flood tests
/// set, which the sampled budget refuses long before the loop ends.
#[cfg(not(unix))]
const FLOOD_LOOP: &str =
    "for /L %i in (1,1,100000) do @echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";

#[cfg(not(unix))]
fn stdout_flood() -> (&'static str, Vec<OsString>) {
    cmd(FLOOD_LOOP)
}

#[cfg(unix)]
fn stderr_flood() -> (&'static str, Vec<OsString>) {
    (
        "sh",
        vec![
            OsString::from("-c"),
            OsString::from("head -c 2000000 /dev/zero >&2"),
        ],
    )
}

#[cfg(not(unix))]
fn stderr_flood() -> (&'static str, Vec<OsString>) {
    cmd(&format!("{FLOOD_LOOP} 1>&2"))
}

/// What the small answer writes. `cmd` cannot echo a double quote that the
/// standard library's argument quoting leaves intact, so on Windows the probe
/// is a bare word; what is under test is that the bytes survive, not which.
#[cfg(unix)]
const SMALL_ANSWER: &str = "{\"ok\":true}";
#[cfg(not(unix))]
const SMALL_ANSWER: &str = "lgwks-probe-ok";

#[cfg(unix)]
fn small_answer() -> (&'static str, Vec<OsString>) {
    (
        "sh",
        vec![
            OsString::from("-c"),
            OsString::from(format!("printf '{SMALL_ANSWER}'")),
        ],
    )
}

#[cfg(not(unix))]
fn small_answer() -> (&'static str, Vec<OsString>) {
    cmd(&format!("echo {SMALL_ANSWER}"))
}

/// A hung Cargo must be killed by the deadline, not waited out, and the
/// refusal must name the deadline rather than decoding a partial graph
/// (issue #143 R14).
///
/// "Killed, not waited out" is proven without a clock (SD-4): on Unix the
/// sleeping shell writes a marker only after its `wait` returns, so a call
/// that waited the sleeper out leaves the marker and a call that killed it
/// at the deadline never does, however loaded the host is.
#[test]
fn a_hung_subprocess_is_killed_by_the_deadline() -> TestResult {
    #[cfg(unix)]
    let marker = std::env::temp_dir().join(format!(
        "lgwks-deps-deadline-marker-{:016x}",
        u64::from_le_bytes(lgwks_std::random::bytes::<8>()?)
    ));
    #[cfg(unix)]
    let (program, args) = (
        "sh",
        vec![
            OsString::from("-c"),
            OsString::from(format!("sleep 10 & wait; : > '{}'", marker.display())),
        ],
    );
    #[cfg(not(unix))]
    let (program, args) = sleeper();
    // A name is 64 random bits (INV-RANDOM-1), so no earlier run left this one.
    #[cfg(unix)]
    if let Err(error) = std::fs::remove_file(&marker) {
        lgwks_std::trace::debug!(%error, "deadline test: no stale marker to clear");
    }
    let timeout = Duration::from_millis(500);
    let refused = run_bounded(
        program,
        &args,
        Path::new("."),
        timeout,
        1024 * 1024,
        &Faults::default(),
    );
    match refused {
        Err(MetadataError::Timeout { after }) => assert_eq!(after, timeout),
        Err(other) => return Err(format!("expected a timeout refusal, got {other}").into()),
        Ok(_) => return Err("a hung child must not report success".into()),
    }
    #[cfg(unix)]
    assert!(
        !marker.exists(),
        "the deadline must kill the sleeper, not wait it out: {} was written",
        marker.display()
    );
    Ok(())
}

/// INV-DEP-8's stated scope, observed with a real descendant: the direct
/// child exits at once after starting a grandchild that inherits the
/// capture descriptors. Collection must return without waiting for the
/// grandchild, and every capture name must be gone, while the grandchild
/// is still alive holding its descriptor. Disk space for an unlinked file
/// is reclaimed only when that last descriptor closes, which is exactly
/// the limit the invariant declares. The grandchild's PID comes from its
/// own output, so the only process signalled is the one this test made.
#[cfg(unix)]
#[test]
fn a_descendant_holding_a_capture_neither_blocks_collection_nor_keeps_its_name() -> TestResult {
    let faults = Faults::armed(&[]);
    let output = run_bounded(
        "sh",
        &[OsString::from("-c"), OsString::from("sleep 30 & echo $!")],
        Path::new("."),
        Duration::from_secs(10),
        32 * 1024,
        &faults,
    )?;
    let pid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert!(
        !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()),
        "the direct child must report its grandchild's pid: {pid:?}"
    );
    let alive = |pid: &str| -> std::io::Result<bool> {
        Ok(Command::new("kill").args(["-0", pid]).status()?.success())
    };
    let grandchild_was_alive = alive(&pid)?;
    let signalled = Command::new("kill").args(["-9", &pid]).status()?;
    // Clock-free (SD-4): the grandchild sleeps 30 s past a 10 s deadline, so
    // finding it alive after a successful return proves collection neither
    // waited for it nor hit the deadline.
    assert!(
        grandchild_was_alive,
        "collection must return while the grandchild still holds its descriptor"
    );
    assert!(
        signalled.success(),
        "the live grandchild {pid} this test started must accept the kill"
    );
    assert_paths_removed(&faults.captured_paths());
    Ok(())
}

/// A flooding stdout is refused past its budget instead of retained.
#[test]
fn a_flooding_stdout_is_refused_past_its_budget() -> TestResult {
    let (program, args) = stdout_flood();
    let refused = run_bounded(
        program,
        &args,
        Path::new("."),
        Duration::from_secs(30),
        32 * 1024,
        &Faults::default(),
    );
    assert_output_budget_refusal(refused, "stdout")
}

/// A flooding stderr is refused past its budget instead of retained.
#[test]
fn a_flooding_stderr_is_refused_past_its_budget() -> TestResult {
    let (program, args) = stderr_flood();
    let refused = run_bounded(
        program,
        &args,
        Path::new("."),
        Duration::from_secs(30),
        32 * 1024,
        &Faults::default(),
    );
    assert_output_budget_refusal(refused, "stderr")
}

/// A flood on either stream is refused at its budget, naming the stream.
///
/// One assertion for both families: the stdout and stderr cases differ only
/// in which capture floods, and two copies of the check are two things that
/// can drift into testing different budgets.
fn assert_output_budget_refusal(
    refused: Result<BoundedOutput, MetadataError>,
    stream: &str,
) -> TestResult {
    match refused {
        Err(MetadataError::OutputTooLarge {
            stream: refused_stream,
            limit,
        }) => {
            assert_eq!(refused_stream, stream);
            assert_eq!(limit, 32 * 1024);
            Ok(())
        }
        Err(other) => {
            Err(format!("expected an output-budget refusal on {stream}, got {other}").into())
        }
        Ok(_) => Err(format!("a flood on {stream} must not report success").into()),
    }
}

/// The control: a small healthy answer passes through unchanged.
#[test]
fn a_small_answer_passes_through_unchanged() -> TestResult {
    let (program, args) = small_answer();
    let output = run_bounded(
        program,
        &args,
        Path::new("."),
        Duration::from_secs(30),
        32 * 1024,
        &Faults::default(),
    )?;
    assert!(
        output.status.success(),
        "the probe command must succeed: {:?}",
        output.status
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(SMALL_ANSWER),
        "the probe bytes must survive: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}

/// A capture name stays owned across a subsequent early return and its
/// actual temporary file is reclaimed by the RAII fallback.
#[test]
fn an_owned_capture_is_removed_on_early_return() -> TestResult {
    use std::fs::OpenOptions;

    let token = lgwks_std::random::bytes::<16>()?;
    let path = std::env::temp_dir().join(format!(
        "lgwks-deps-test-{}.capture",
        lgwks_std::hex::encode(token)
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let mut captures = CaptureFiles::new(Faults::default());
    captures.own(path.clone());
    drop(file);
    drop(captures);
    assert_eq!(
        std::fs::metadata(&path).err().map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound),
        "the acquired capture pathname must be reclaimed on scope exit"
    );
    Ok(())
}

/// Dropping an unresolved obligation kills and reaps its child, so a
/// refusal the caller only prints does not leave Cargo running.
#[cfg(unix)]
#[test]
fn a_dropped_obligation_kills_and_reaps_its_child() -> TestResult {
    let child = std::process::Command::new("sleep").arg("30").spawn()?;
    let id = child.id();
    let pid = id.to_string();
    {
        let obligation = CleanupObligation::new(
            Some(CleanupStep::Kill),
            Some(child),
            &mut CaptureFiles::new(Faults::default()),
        );
        assert_eq!(
            obligation.report.pid,
            Some(id),
            "the obligation owns the child it will kill on drop"
        );
    }
    // `kill -0` succeeds for any process that still has a table entry,
    // zombies included, so a failure here means killed *and* reaped.
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid])
        .stderr(std::process::Stdio::null())
        .status()?;
    assert!(
        !alive.success(),
        "the dropped obligation's child {pid} is still in the process table"
    );
    Ok(())
}

/// An already-exited real child is cleared only after the OS reports its
/// status; a failed kill is not itself treated as proof of absence.
#[test]
fn cleanup_obligation_confirms_an_already_exited_child() -> TestResult {
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg("--list")
        .spawn()?;
    let exited = child.wait()?;
    assert!(
        exited.success(),
        "the listing child exits cleanly: {exited:?}"
    );
    let mut obligation = CleanupObligation::new(
        Some(CleanupStep::Kill),
        Some(child),
        &mut CaptureFiles::new(Faults::default()),
    );
    assert!(
        obligation.retry_cleanup()?,
        "observed process absence and empty capture ownership complete cleanup"
    );
    Ok(())
}

/// A ceiling, never the property under test: each injected fault fires on
/// its first observation, and the small answer must be allowed to exit
/// first. On hosted Windows that answer was a cold PowerShell start, which
/// outlasted first the 3 s this used to allow and then 30 s, so the deadline
/// refusal landed before `ReadStdout` was reached; it is a `cmd` echo now.
/// The same 30 s the passthrough control allows.
const FAULT_CEILING: Duration = Duration::from_secs(30);

/// Every fallible collection stage retains and resolves the resources it
/// already acquired. Each injected error is single-use and lives in the
/// plan this test hands the run; the process and capture files are real
/// operating-system resources.
#[test]
fn injected_collection_fault_matrix_keeps_cleanup_owned_and_truthful() -> TestResult {
    a_stage_fault_stays_the_primary_error()?;
    a_cleanup_step_fault_keeps_the_child_owned()?;
    an_unlink_fault_is_reported_beside_complete_output()
}

/// A fault at each collection stage is the refusal, and every capture is gone.
fn a_stage_fault_stays_the_primary_error() -> TestResult {
    let (small_program, small_args) = small_answer();
    let (sleep_program, sleep_args) = sleeper();
    let stages = [
        (FaultPoint::CaptureStdout, false),
        (FaultPoint::CaptureStderr, false),
        (FaultPoint::Spawn, false),
        (FaultPoint::WaitObservation, true),
        (FaultPoint::StatStdout, true),
        (FaultPoint::StatStderr, true),
        (FaultPoint::ReadStdout, false),
        (FaultPoint::ReadStderr, false),
    ];
    for (fault, running_child) in stages {
        let faults = Faults::armed(&[fault]);
        let (program, args) = if running_child {
            (sleep_program, sleep_args.as_slice())
        } else {
            (small_program, small_args.as_slice())
        };
        let result = run_bounded(
            program,
            args,
            Path::new("."),
            FAULT_CEILING,
            1024 * 1024,
            &faults,
        );
        let error = match result {
            Err(error) => error,
            Ok(_) => {
                lgwks_std::trace::debug!(
                    "a_stage_fault_stays_the_primary_error: returning an error to the caller"
                );
                return Err(format!("fault {fault:?} unexpectedly passed").into());
            }
        };
        assert!(
            matches!(error, MetadataError::Spawn(_)),
            "fault {fault:?} should remain the primary collection error: {error}"
        );
        assert_paths_removed(&faults.captured_paths());
        assert!(faults.is_spent(), "fault {fault:?} was not reached");
    }
    Ok(())
}

/// A failed kill or reap keeps the child in the obligation, named in the refusal.
fn a_cleanup_step_fault_keeps_the_child_owned() -> TestResult {
    let (sleep_program, sleep_args) = sleeper();
    for failure in [FaultPoint::Kill, FaultPoint::Reap] {
        let faults = Faults::armed(&[FaultPoint::WaitObservation, failure]);
        let error = match run_bounded(
            sleep_program,
            &sleep_args,
            Path::new("."),
            FAULT_CEILING,
            1024 * 1024,
            &faults,
        ) {
            Err(error) => error,
            Ok(_) => {
                lgwks_std::trace::debug!(
                    "a_cleanup_step_fault_keeps_the_child_owned: returning an error to the caller"
                );
                return Err(format!("fault {failure:?} unexpectedly passed").into());
            }
        };
        let text = error.to_string();
        let MetadataError::ProcessCleanup {
            process,
            mut obligation,
            ..
        } = error
        else {
            lgwks_std::trace::debug!(
                "a_cleanup_step_fault_keeps_the_child_owned: returning an error to the caller"
            );
            return Err(format!("fault {failure:?} did not expose an obligation").into());
        };
        assert!(process.is_some(), "fault {failure:?} must remain visible");
        let verb = if failure == FaultPoint::Kill {
            "kill"
        } else {
            "reap"
        };
        let pid = obligation
            .report
            .pid
            .ok_or("an owned child keeps its pid in the report")?;
        assert!(
            text.contains(&format!("could not {verb} cargo (pid {pid}): ")),
            "the refusal names the step, the pid and the OS error: {text}"
        );
        assert!(
            retry_until_resolved(&mut obligation)?,
            "retry should finish owned cleanup"
        );
        assert_paths_removed(&faults.captured_paths());
        assert!(faults.is_spent(), "fault {failure:?} was not reached");
    }
    Ok(())
}

/// Output read in full and child reaped, then one unlink fails: the output
/// is returned, and the failure is reported beside it (#193).
fn an_unlink_fault_is_reported_beside_complete_output() -> TestResult {
    let (small_program, small_args) = small_answer();
    let faults = Faults::armed(&[FaultPoint::Unlink]);
    let output = run_bounded(
        small_program,
        &small_args,
        Path::new("."),
        FAULT_CEILING,
        1024 * 1024,
        &faults,
    )
    .map_err(|error| format!("a complete collection was refused over cleanup: {error}"))?;
    assert!(output.status.success(), "the child's own verdict is kept");
    assert!(!output.stdout.is_empty(), "the complete output is kept");
    let unresolved = output
        .unresolved
        .ok_or("the unlink failure must be reported beside the output")?;
    let error = unresolved.into_error(None);
    let text = error.to_string();
    let MetadataError::ProcessCleanup {
        cause,
        captures,
        mut obligation,
        ..
    } = error
    else {
        lgwks_std::trace::debug!(
            "an_unlink_fault_is_reported_beside_complete_output: returning an error to the caller"
        );
        return Err("unlink fault did not expose an unresolved cleanup owner".into());
    };
    assert!(cause.is_none(), "nothing was refused before the cleanup");
    assert_eq!(captures.len(), 1, "the unlink failure is retained");
    let retained = obligation.captures.paths.clone();
    let (Some(only), 1) = (retained.first(), retained.len()) else {
        lgwks_std::trace::debug!(
            "an_unlink_fault_is_reported_beside_complete_output: returning an error to the caller"
        );
        return Err("the unresolved path stays owned".into());
    };
    assert!(
        text.contains(&format!("could not remove {}: ", only.display())),
        "the report names the path it could not remove: {text}"
    );
    assert!(std::fs::metadata(only).is_ok());
    assert!(retry_until_resolved(&mut obligation)?);
    assert_paths_removed(&retained);
    assert!(faults.is_spent(), "the unlink fault was not reached");
    Ok(())
}

/// A refusal decided after a complete read (Cargo's non-zero status, a
/// JSON or schema error) keeps an unresolved capture cleanup attached, so
/// neither the refusal nor the leftover path is lost.
#[test]
fn a_refusal_after_collection_keeps_the_unresolved_cleanup_attached() -> TestResult {
    let path = std::env::temp_dir().join(format!(
        "lgwks-deps-attach-{}.capture",
        lgwks_std::hex::encode(lgwks_std::random::bytes::<8>()?)
    ));
    std::fs::write(&path, b"{}")?;
    let mut captures = CaptureFiles::new(Faults::default());
    captures.own(path.clone());
    let collected = Collected {
        value: (),
        unresolved: Some(Unresolved {
            captures: vec![std::io::Error::other("injected unlink failure")],
            obligation: Box::new(CleanupObligation::new(None, None, &mut captures)),
        }),
    };
    let refusal = collected.refuse(MetadataError::Cargo("refused".to_owned()));
    let text = refusal.to_string();
    let MetadataError::ProcessCleanup {
        cause,
        mut obligation,
        ..
    } = refusal
    else {
        return Err("the cleanup failure was dropped by the refusal".into());
    };
    assert!(
        cause.as_deref().is_some_and(
            |error| matches!(*error, MetadataError::Cargo(ref message) if message == "refused")
        ),
        "the refusal is the primary cause"
    );
    assert!(
        text.starts_with("cargo metadata refused: refused; cleanup unconfirmed; could not remove "),
        "both are reported, refusal first: {text}"
    );
    assert!(
        obligation.retry_cleanup()?,
        "the retained owner still removes the path"
    );
    assert_paths_removed(&[path]);
    Ok(())
}
