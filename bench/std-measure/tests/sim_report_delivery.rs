//! Where the `lgwks-std-measure` report goes when something between the harness
//! and its reader is broken, held to what a person at a shell can observe: the
//! exit code, the words on standard error, and the file named by the first
//! argument.
//!
//! The harness spends minutes producing one report and then delivers it twice:
//! to standard output and to the file `argv[1]` names. The two deliveries are
//! independent. A reader that hung up (`cmd out.md 2>&1 | head -3`, a closed
//! terminal, a CI log that filled) must not cost the file, because the file is the
//! only copy the run will ever have. Every run here is one real sweep, so each
//! story is one process; nothing is mocked. Every directory is made under the
//! test's own temp root and removed when its guard drops.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

/// What a test fails with.
type TestResult = Result<(), String>;

/// A failure as the message a test fails with.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The first line of every report.
const HEADER: &str = "# lgwks_std measurement harness results";

/// A working directory under the temp root, removed on drop. Each story passes a
/// tag no other story uses, so two stories never share one.
#[derive(Debug)]
struct Workdir {
    /// The directory itself.
    root: PathBuf,
}

impl Workdir {
    /// A fresh, empty directory named for the story that asked.
    fn new(tag: &str) -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!("std-measure-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&root).map_err(text)?;
        Ok(Self { root })
    }

    /// The directory's path.
    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        let removal = std::fs::remove_dir_all(&self.root);
        debug_assert!(
            removal.is_ok() || std::thread::panicking(),
            "could not remove {}: {removal:?}",
            self.root.display()
        );
    }
}

/// The harness, started in `cwd` with the given argument and its standard
/// output and error as the caller chose.
fn harness(cwd: &Path, argument: Option<&Path>, stdout: Stdio, stderr: Stdio) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lgwks-std-measure"));
    command.current_dir(cwd).stdin(Stdio::null());
    command.stdout(stdout).stderr(stderr);
    if let Some(path) = argument {
        command.arg(path);
    }
    command
}

/// The finished run of a harness whose pipes are both read to the end.
fn run_healthy(cwd: &Path, argument: Option<&Path>) -> Result<Output, String> {
    harness(cwd, argument, Stdio::piped(), Stdio::piped())
        .output()
        .map_err(text)
}

/// Closes the read end of the pipes named, so the child's next write to them
/// fails with a broken pipe. Each end is taken (so it must have been a pipe) and
/// goes out of scope in its own block.
fn hang_up(child: &mut Child, kill_stdout: bool, kill_stderr: bool) -> Result<(), String> {
    if kill_stdout {
        let _reader = child.stdout.take().ok_or("stdout was not a pipe")?;
    }
    if kill_stderr {
        let _reader = child.stderr.take().ok_or("stderr was not a pipe")?;
    }
    Ok(())
}

/// The exit code of a harness that is started and then loses the read end of
/// the pipes named, long before it has a byte to write. A stream not named goes
/// to the null device, which always accepts a write.
fn run_with_dead_pipes(
    cwd: &Path,
    argument: Option<&Path>,
    kill_stdout: bool,
    kill_stderr: bool,
) -> Result<Option<i32>, String> {
    let stdout = if kill_stdout {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let stderr = if kill_stderr {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = harness(cwd, argument, stdout, stderr)
        .spawn()
        .map_err(text)?;
    hang_up(&mut child, kill_stdout, kill_stderr)?;
    let status = child.wait().map_err(text)?;
    Ok(status.code())
}

/// The names directly under `dir`, sorted.
fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(text)? {
        names.push(
            entry
                .map_err(text)?
                .file_name()
                .to_string_lossy()
                .into_owned(),
        );
    }
    names.sort();
    Ok(names)
}

/// A person runs `lgwks-std-measure out.md 2>&1 | head -3`. The reader hangs up on
/// both streams, so nothing can be said anywhere. The run is minutes of numbers
/// that exist nowhere else: the file must still be written, in full, and the run
/// must end well.
#[test]
fn sim_a_reader_that_hangs_up_on_both_streams_does_not_cost_the_file() -> TestResult {
    let work = Workdir::new("both-dead")?;
    let out = work.path().join("out.md");
    let code = run_with_dead_pipes(work.path(), Some(&out), true, true)?;
    let written = std::fs::read_to_string(&out).map_err(|error| {
        format!("the report file was never written after the pipes closed: {error} (exit {code:?})")
    })?;
    assert!(
        written.starts_with(HEADER),
        "the file is not a report: {:?}",
        written.get(..written.len().min(80))
    );
    assert_eq!(
        code,
        Some(0),
        "the report was delivered to its file, so the run succeeded"
    );
    assert_eq!(
        names_in(work.path())?,
        ["out.md"],
        "the run left something else behind"
    );
    Ok(())
}

/// The output path cannot be written (a directory sits there) and standard error
/// is gone too: the one message that explained the failure has nowhere to go, but
/// the exit code is the other half of the explanation. A script reading `$?` must
/// still see 2, the code for "the file was not written", and not the 1 that any
/// crash would show.
#[test]
fn sim_an_unwritable_output_with_a_dead_stderr_still_exits_two() -> TestResult {
    let work = Workdir::new("dir-dead-stderr")?;
    let out = work.path().join("out.md");
    std::fs::create_dir(&out).map_err(text)?;
    let code = run_with_dead_pipes(work.path(), Some(&out), false, true)?;
    assert_eq!(
        code,
        Some(2),
        "the file could not be written, which is exit 2 whether or not anyone can be told"
    );
    assert!(out.is_dir(), "the directory in the way was replaced");
    assert_eq!(
        names_in(&out)?,
        Vec::<String>::new(),
        "something went into it"
    );
    Ok(())
}

/// Standard output closes (a pager quit) while standard error is still a
/// terminal: the report goes to the file, the reason it did not print is one line
/// on standard error, and the exit is a success.
#[test]
fn sim_a_pager_that_quits_costs_one_stderr_line_and_not_the_file() -> TestResult {
    let work = Workdir::new("pager")?;
    let out = work.path().join("out.md");
    let mut child = harness(work.path(), Some(&out), Stdio::piped(), Stdio::piped())
        .spawn()
        .map_err(text)?;
    hang_up(&mut child, true, false)?;
    let finished = child.wait_with_output().map_err(text)?;
    let words = String::from_utf8_lossy(&finished.stderr).into_owned();
    assert_eq!(
        finished.status.code(),
        Some(0),
        "the file was written, so the run succeeded; stderr said {words:?}"
    );
    assert!(
        words.starts_with("could not print the report:") && words.matches('\n').count() == 1,
        "the reason must be one line, got {words:?}"
    );
    let written = std::fs::read_to_string(&out).map_err(text)?;
    assert!(written.starts_with(HEADER), "the file is not a report");
    assert_eq!(
        names_in(work.path())?,
        ["out.md"],
        "something else was made"
    );
    Ok(())
}

/// Everything works except the path: a directory sits where the file should go.
/// Standard output still carries the whole report, standard error names the path
/// and the reason on one line, the exit is 2, and nothing is made in the working
/// directory.
#[test]
fn sim_a_directory_in_the_way_is_named_on_stderr_exit_two_and_the_report_still_prints()
-> TestResult {
    let work = Workdir::new("dir-in-way")?;
    let out = work.path().join("out.md");
    std::fs::create_dir(&out).map_err(text)?;
    let finished = run_healthy(work.path(), Some(&out))?;
    let words = String::from_utf8_lossy(&finished.stderr).into_owned();
    let printed = String::from_utf8_lossy(&finished.stdout).into_owned();
    assert_eq!(finished.status.code(), Some(2), "stderr said {words:?}");
    assert!(
        words.starts_with(&format!("could not write {}: ", out.display()))
            && words.matches('\n').count() == 1,
        "the failure must name the path and the reason on one line, got {words:?}"
    );
    assert!(
        printed.starts_with(HEADER) && printed.ends_with('\n'),
        "the report did not reach standard output whole"
    );
    assert_eq!(
        names_in(work.path())?,
        ["out.md"],
        "something else was made"
    );
    assert!(out.is_dir(), "the directory in the way was replaced");
    Ok(())
}
