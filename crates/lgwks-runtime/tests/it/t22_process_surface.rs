//! T22's negative proof: a public process description must not be executable.

#![cfg(all(
    unix,
    feature = "rt",
    feature = "time",
    feature = "sync",
    feature = "process"
))]

use lgwks_runtime::rt::process::ProcessSpec;
use lgwks_runtime::rt::runtime::Runtime;
use lgwks_runtime::rt::supervise::{Supervisor, TaskOutcome};
use lgwks_runtime::rt::time::{Instant, sleep};

use crate::compile::{Case, assert_verdicts};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A consumer that holds a `ProcessSpec` as `spec` and runs `line`.
fn describes(line: &str) -> String {
    format!(
        "use lgwks_runtime::rt::process::ProcessSpec;\n\nfn main() {{\n    let mut spec = ProcessSpec::new(\"sh\");\n    spec.arg(\"-c\");\n    {line}\n}}\n"
    )
}

/// A consumer that holds a `JoinSet` as `tasks` and runs `line`.
fn owns_tasks(line: &str) -> String {
    format!(
        "use lgwks_runtime::rt::task::JoinSet;\n\nfn main() {{\n    let mut tasks = JoinSet::<()>::new();\n    {line}\n}}\n"
    )
}

/// The one path that runs what a description describes.
const SUPERVISED: &str = "use lgwks_runtime::rt::process::ProcessSpec;
use lgwks_runtime::rt::supervise::Supervisor;

async fn run(mut runner: Supervisor, spec: ProcessSpec) -> bool {
    runner.spawn_process(&spec).await.is_ok()
}

fn main() {
    let _ = run;
}
";

/// The engine's own command, named through this crate.
const ENGINE_COMMAND: &str = "use lgwks_runtime::rt::process::Command;

fn main() {
    let _ = Command::new(\"true\").spawn();
}
";

/// A description carries no child, so nothing on it runs one, reads a status or
/// output that never existed, or hands out the engine's own command: by name, by
/// a mutable accessor, or through `Deref`. The controls are the surface a
/// consumer does have, and the runner that performs what it describes.
///
/// `JoinSet` is held here too: tokio's set has `detach_all`, which lets a task
/// outlive its owner, and only the wrapper's narrowing refuses it (#415).
#[test]
fn public_process_description_rejects_direct_execution_t22() -> TestResult {
    let readable =
        "let _ = (spec.program(), spec.args(), spec.stdout_policy(), spec.deadline_duration());";
    let mut cases = vec![
        Case::compiles("readable", describes(readable)),
        Case::compiles("supervised", SUPERVISED),
        Case::compiles("abort_all", owns_tasks("tasks.abort_all();")),
        Case::refused("engine", ENGINE_COMMAND, &["error[E0603]", "Command"]),
        Case::refused(
            "detach_all",
            owns_tasks("tasks.detach_all();"),
            &["error[E0599]", "detach_all"],
        ),
    ];
    for method in ["spawn", "status", "output", "engine_mut"] {
        cases.push(Case::refused(
            method,
            describes(&format!("let _ = spec.{method}();")),
            &["error[E0599]", method],
        ));
    }
    for (name, line) in [
        ("deref", "let _shared: &ProcessSpec = &*spec;"),
        ("deref_mut", "let _mutable: &mut ProcessSpec = &mut *spec;"),
    ] {
        cases.push(Case::refused(
            name,
            describes(line),
            &["error[E0614]", "cannot be dereferenced"],
        ));
    }
    assert_verdicts("check", &["process"], &cases)
}

#[test]
fn supervisor_is_the_sanctioned_process_runner() -> TestResult {
    let runtime = Runtime::new()?;
    let outcome = runtime.block_on(async {
        let mut supervisor = Supervisor::default();
        let mut command = ProcessSpec::new("sh");
        command.arg("-c").arg("exit 0");
        supervisor.spawn_process(&command).await?;
        let deadline = Instant::now()
            .checked_add(std::time::Duration::from_secs(5))
            .ok_or_else(|| std::io::Error::other("clock deadline overflowed"))?;
        loop {
            supervisor.reap();
            if let Some(outcome) = supervisor.next_report() {
                break Ok::<_, std::io::Error>(outcome);
            }
            if Instant::now() >= deadline {
                break Err(std::io::Error::other(
                    "supervisor did not report the process",
                ));
            }
            sleep(std::time::Duration::from_millis(5)).await;
        }
    })?;
    assert!(matches!(outcome, TaskOutcome::Completed { .. }));
    Ok(())
}
