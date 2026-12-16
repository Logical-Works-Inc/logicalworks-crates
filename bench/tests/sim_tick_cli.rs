//! The built `lgwks-bench` binary, run the way a person or an agent runs it at a
//! shell, held to what they can observe: the exit code, the words on standard
//! error, standard output staying empty on a refusal, and nothing written to the
//! working directory.
//!
//! The rig takes one filter, `--scenario NAME` or `--scenario=NAME`, and a few
//! switches. People mistype the name, paste it with a trailing space or a
//! zero-width character, and agents invent switches. A rig that answers a wrong
//! command with a full run has printed numbers nobody asked for, and a refusal
//! that says `MissingArg` in place of its own sentence has told the reader nothing.
//! Refusals here go through `--alloc-report`, which refuses before it measures.

use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

#[path = "../../crates/lgwks-runtime/tests/support/scratch.rs"]
mod scratch;

/// A test's result.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every name the scenario table holds, in table order.
const NAMES: [&str; 8] = [
    "poll-only-64x100",
    "steady-64x100",
    "churn-64x1",
    "fanout-1x64",
    "wide-256x10",
    "wide-1024x10",
    "wide-4096x10",
    "wide-16384x10",
];

/// The binary with `args`, run in `cwd` with no log filter and no input.
fn run(args: &[&str], cwd: &scratch::Scratch) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_lgwks-bench"))
        .args(args)
        .current_dir(cwd.path())
        .env_remove("LGWKS_LOG")
        .stdin(Stdio::null())
        .output()
}

/// The names directly under `dir`.
fn names_in(dir: &scratch::Scratch) -> Result<Vec<String>, std::io::Error> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir.path())? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Everything a finished run printed, standard output then standard error.
fn everything(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A refusal as a person sees it: exit 1, empty standard output, the sentence on
/// standard error, and nothing made in the working directory.
fn assert_refused(args: &[&str], sentence: &str) -> TestResult {
    let work = scratch::Scratch::new("tick-cli")?;
    let out = run(args, &work)?;
    let words = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{args:?} was not refused with exit 1: {words}"
    );
    assert!(
        out.stdout.is_empty(),
        "{args:?} printed to standard output: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        words.contains(sentence),
        "{args:?} was refused without saying `{sentence}`; standard error was:\n{words}"
    );
    assert_eq!(
        names_in(&work)?,
        Vec::<String>::new(),
        "{args:?} left files behind"
    );
    Ok(())
}

/// An agent ends its command with `--scenario` and nothing after it. The refusal
/// must be the sentence that says what is missing, not the name of a Rust variant.
#[test]
fn sim_a_scenario_flag_with_no_name_says_what_is_missing() -> TestResult {
    assert_refused(
        &["--alloc-report", "--scenario"],
        "--scenario needs a scenario name",
    )
}

/// A name pasted with a trailing space, in capitals, with a zero-width space, with
/// an underscore for a dash, empty, or a real name with one letter too many: every
/// spelling, in both forms of the flag, is refused with the sentence that names the
/// bad text and lists every name the table holds, so the next try can be right.
#[test]
fn sim_a_mistyped_scenario_name_is_refused_with_the_table_in_both_spellings() -> TestResult {
    let known = NAMES.join(", ");
    let wrong = [
        "steady-64x100 ",
        " steady-64x100",
        "STEADY-64x100",
        "steady-64x100\u{200b}",
        "steady_64x100",
        "poll-only-64x1000",
        "wide-16384x1",
        "",
        "ste\u{ad}ady-64x100",
    ];
    for name in wrong {
        let sentence = format!("--scenario={name} names no scenario; the table holds {known}");
        assert_refused(
            &["--alloc-report", &format!("--scenario={name}")],
            &sentence,
        )?;
        assert_refused(&["--alloc-report", "--scenario", name], &sentence)?;
    }
    Ok(())
}

/// The space form takes whatever comes next as the name, so an agent that writes
/// `--scenario --alloc-report` has named a scenario `--alloc-report`: the refusal
/// says so, instead of running the whole table.
#[test]
fn sim_a_scenario_flag_followed_by_a_flag_names_that_flag_in_the_refusal() -> TestResult {
    assert_refused(
        &["--scenario", "--alloc-report"],
        "--scenario=--alloc-report names no scenario; the table holds poll-only-64x100",
    )
}

/// The happy path of the same filter, so the refusals above are not refusing
/// everything: both spellings run exactly the one row named, and no other row of
/// the table appears in the report.
#[test]
fn sim_a_named_scenario_runs_only_that_row_in_both_spellings() -> TestResult {
    for args in [
        ["--alloc-report", "--scenario=churn-64x1"],
        ["--scenario", "churn-64x1"],
    ] {
        let work = scratch::Scratch::new("tick-cli-one")?;
        let mut full = vec!["--alloc-report"];
        full.extend(args.iter().copied().filter(|arg| *arg != "--alloc-report"));
        let out = run(&full, &work)?;
        let seen = everything(&out);
        assert_eq!(out.status.code(), Some(0), "{full:?} failed:\n{seen}");
        assert!(
            seen.contains("churn-64x1"),
            "the named row is missing:\n{seen}"
        );
        for other in NAMES.iter().filter(|name| **name != "churn-64x1") {
            assert!(
                !seen.contains(other),
                "{other} appeared in a report filtered to churn-64x1:\n{seen}"
            );
        }
        assert_eq!(names_in(&work)?, Vec::<String>::new(), "files were left");
    }
    Ok(())
}

/// The longest an invented flag may take to be answered. A rig that ignores the
/// flag runs its whole suite, which takes far longer than this.
const REFUSAL_WINDOW: Duration = Duration::from_secs(20);

/// Runs the binary with `args` and reports how it ended if that is within the
/// window, or `None` after killing it. The wait is a bounded channel read, never a
/// sleep.
fn end_within_window(args: &[&str], cwd: &scratch::Scratch) -> Result<Option<ExitStatus>, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lgwks-bench"))
        .args(args)
        .current_dir(cwd.path())
        .env_remove("LGWKS_LOG")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let pid = child.id().to_string();
    let (sender, receiver) = sync_channel(1);
    std::thread::scope(|scope| {
        let waiter = scope.spawn(move || {
            let status = child.wait().map_err(|error| error.to_string());
            sender.send(status).map_err(|error| error.to_string())
        });
        let outcome = match receiver.recv_timeout(REFUSAL_WINDOW) {
            Ok(status) => status.map(Some),
            Err(error) => {
                let killed = Command::new("kill")
                    .arg(&pid)
                    .status()
                    .map_err(|cause| format!("{error}; and kill failed: {cause}"));
                killed.map(|_| None)
            }
        };
        let joined = waiter
            .join()
            .map_err(|payload| format!("the waiter panicked: {payload:?}"))?;
        joined?;
        outcome
    })
}

/// An agent invents a switch (a misspelt `--alloc-reprot`, a `--quick`, a `--help`).
/// The rig must refuse it, as its async sibling does, and not run the whole suite
/// and report numbers for a command nobody wrote.
#[test]
fn sim_an_invented_switch_is_refused_and_does_not_run_the_whole_suite() -> TestResult {
    for flag in ["--alloc-reprot", "--quick", "--help"] {
        let work = scratch::Scratch::new("tick-cli-invented")?;
        let ended = end_within_window(&[flag], &work)?;
        assert!(
            matches!(ended, Some(status) if !status.success()),
            "{flag} was not refused within {REFUSAL_WINDOW:?}: {ended:?}"
        );
        assert_eq!(names_in(&work)?, Vec::<String>::new(), "files were left");
    }
    Ok(())
}

/// A mistyped name beside `--capcheck-only` is the same mistake as above and gets
/// the same answer: a refusal naming the table, never a report for a filter that
/// was thrown away.
#[test]
fn sim_a_mistyped_scenario_beside_capcheck_only_is_still_refused() -> TestResult {
    let work = scratch::Scratch::new("tick-cli-capcheck")?;
    let ended = end_within_window(&["--capcheck-only", "--scenario=bogus"], &work)?;
    assert!(
        matches!(ended, Some(status) if !status.success()),
        "a filter naming no scenario was ignored: {ended:?}"
    );
    Ok(())
}
