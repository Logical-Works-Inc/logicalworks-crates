//! `Command::spawn_in_sandbox` itself, on the stand-ins: a Windows without the
//! sandbox runs these too, so a start that forgets the sandbox on its way from the
//! caller to the creating call fails here and not only where a sandbox can be had.

use super::*;
use crate::process::{Command, JobChild, JobLimits};

/// The program, which no machine has: a start that leaves the stand-ins fails.
const PROGRAM: &str = r"C:\no-such-folder\confined.exe";

/// A sandbox on a new stand-in kernel that ignores what is said here.
fn sandbox(ignores_job: bool, ignores_sandbox: bool) -> Result<Sandbox, SandboxError> {
    begin(Kernel {
        ignores_job,
        ignores_sandbox,
        real_ends: true,
        // Above every address a real handle has.
        last_address: 0x7FFF_0000,
        ..Kernel::default()
    });
    SYSTEM.set(System::default());
    let policy = SandboxPolicy::for_tree(r"C:\work\tree", r"C:\work\scratch");
    let made = Sandbox::with_api(&STAND_IN, &policy);
    kernel(|state| state.calls.clear());
    made
}

/// Some limits as a caller sets them.
fn limits() -> JobLimits {
    JobLimits {
        active_processes: Some(5),
        job_memory: Some(1 << 30),
        ..JobLimits::default()
    }
}

/// Start [`PROGRAM`] in `sandbox` as a caller does.
fn start(sandbox: &Sandbox) -> Result<JobChild, LaunchError> {
    Command::new(PROGRAM)
        .env_clear()
        .env("SystemRoot", r"C:\Windows")
        .job_limits(limits())
        .spawn_in_sandbox(sandbox)
}

#[test]
fn a_command_named_for_a_sandbox_is_made_in_that_sandbox() -> Outcome {
    let sandbox = sandbox(false, false)?;
    let child = start(&sandbox)?;
    kernel(|state| {
        assert_eq!(state.calls, STARTING, "the calls of a confined start");
        assert_eq!(state.limits, limits().encoded().ok(), "its job's limits");
        let asked = state.asked.clone().unwrap_or_default();
        assert_eq!(asked.application, PROGRAM, "the program");
        assert_eq!(
            asked.directory.as_deref(),
            Some(r"C:\work\tree"),
            "it starts in its tree"
        );
        assert_eq!(
            (asked.jobs, asked.sandboxes),
            (Vec::new(), vec![sandbox.environment.handle().addr()]),
            "the creating call names this sandbox"
        );
        for variable in ["TEMP", "TMP", "LOCALAPPDATA"] {
            assert!(
                asked
                    .environment
                    .split('\0')
                    .any(|set| set == format!(r"{variable}=C:\work\scratch")),
                "{variable} names the scratch folder"
            );
        }
        assert_eq!(
            state.made,
            Some(Made {
                member: true,
                confined: true,
                ran: true,
                ended: None
            }),
            "it runs, confined and in its job"
        );
    });
    drop(sandbox);
    assert_eq!(child.try_wait()?, None, "it outlives the caller's sandbox");
    drop(child);
    settled("a dropped child");
    Ok(())
}

#[test]
fn a_command_that_windows_leaves_outside_the_sandbox_never_runs() -> Outcome {
    for (ignores_job, ignores_sandbox) in [(true, false), (false, true)] {
        let case = format!("ignores the job {ignores_job}, the sandbox {ignores_sandbox}");
        let sandbox = sandbox(ignores_job, ignores_sandbox)?;
        let refused = start(&sandbox);
        assert!(
            matches!(
                refused,
                Err(LaunchError::NotInJob | LaunchError::NotConfined)
            ),
            "{case}: {refused:?}"
        );
        assert!(
            kernel(|state| state
                .made
                .is_some_and(|made| !made.ran && made.ended.is_some())),
            "{case}: it was made, and ended before it ran"
        );
        drop(sandbox);
        settled(&case);
    }
    Ok(())
}

/// A limit that cannot be set is refused before Windows is asked for anything.
#[test]
fn a_sandboxed_command_with_a_limit_of_nothing_is_refused() -> Outcome {
    let sandbox = sandbox(false, false)?;
    let mut limits = limits();
    limits.process_memory = Some(0);
    let refused = Command::new(PROGRAM)
        .env_clear()
        .env("SystemRoot", r"C:\Windows")
        .job_limits(limits)
        .spawn_in_sandbox(&sandbox);
    assert!(
        matches!(refused, Err(LaunchError::Limit { .. })),
        "{refused:?}"
    );
    assert_eq!(kernel(|state| state.calls.len()), 0, "nothing was asked");
    drop(sandbox);
    settled("a refused limit");
    Ok(())
}

/// The variables of this process may be secret, so a command that would inherit
/// them is refused before anything is made.
#[test]
fn a_command_that_would_inherit_a_variable_is_refused() -> Outcome {
    let sandbox = sandbox(false, false)?;
    let refused = Command::new(PROGRAM)
        .env("SystemRoot", r"C:\Windows")
        .spawn_in_sandbox(&sandbox);
    assert!(
        matches!(refused, Err(LaunchError::Environment { .. })),
        "not cleared: {refused:?}"
    );
    kernel(|state| {
        assert!(
            state.calls.is_empty(),
            "nothing was asked: {:?}",
            state.calls
        )
    });
    drop(sandbox);
    settled("a refused command");
    Ok(())
}
