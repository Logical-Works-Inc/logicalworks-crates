//! What a launch reads of a command, judged as text: nothing is started. Not
//! under Miri, which has none of the calls `std` reads a `Command` through.

use super::*;

/// What a test here fails with.
type Failure = Box<dyn std::error::Error>;
/// The folders of a sandbox.
fn folders() -> Folders<'static> {
    Folders {
        tree: Path::new(r"C:\t"),
        scratch: Path::new(r"C:\s"),
    }
}

#[test]
fn a_command_is_read_whole() -> Outcome {
    let mut command = std::process::Command::new(r"C:\tools\.\git.exe");
    command
        .args(["status", "a b"])
        .env("lang", "C")
        .env("=C:", r"C:\work")
        .current_dir(r"C:\work");
    let read = StartText::of(&command, true, None)?;
    let expected = git_status();
    assert_eq!(read.application, expected.application, "the program");
    assert_eq!(read.line, expected.line, "the command line");
    assert_eq!(read.environment, expected.environment, "the environment");
    assert_eq!(read.directory, expected.directory, "the directory");
    assert_eq!(
        read.limits,
        Encoded::default(),
        "no limit unless one is set"
    );
    let limits = JobLimits {
        active_processes: Some(3),
        ..JobLimits::default()
    };
    let limited = read.limited(&limits)?;
    assert_eq!(limited.limits, limits.encoded()?, "the limits");
    assert_eq!(limited.line, expected.line, "and all else as it was");
    Ok(())
}

#[test]
fn a_program_that_is_searched_for_or_read_by_cmd_is_refused() {
    let why = |name: &str| match program(OsStr::new(name)) {
        Err(LaunchError::Program { path, why }) if path == Path::new(name) => Some(why),
        _ => None,
    };
    for relative in ["git", "git.exe", r".\git.exe", r"\git.exe", "C:git.exe", ""] {
        assert_eq!(
            why(relative),
            Some("it is not an absolute path"),
            "{relative}"
        );
    }
    for batch in [
        r"C:\a\run.bat",
        r"C:\a\run.CMD",
        r"C:\a\run.bat. .",
        r"C:\a\.cmd",
        r"\\host\share\run.Bat",
        r"\\?\C:\a\run.cmd",
    ] {
        assert_eq!(
            why(batch),
            Some("it is a batch file, whose arguments cmd.exe would read again"),
            "{batch}"
        );
    }
    assert_eq!(
        why("C:\\a\0.exe"),
        Some("its name holds a zero character"),
        "a zero"
    );
    assert_eq!(
        why(r"C:\bat\cmd\git.exe"),
        None,
        "a folder's name is not the program's"
    );
}

#[test]
fn what_cannot_be_encoded_is_refused_before_anything_starts() {
    let refusal = |change: fn(&mut crate::process::Command)| {
        let mut command = crate::process::Command::new(r"C:\tools\git.exe");
        change(command.env_clear());
        command.spawn_in_job().err()
    };
    let text = |change| refusal(change).map(|error| error.to_string());
    assert_eq!(
        text(|command| {
            command.arg("a\0b");
        })
        .as_deref(),
        Some("the program or an argument holds a NUL"),
        "an argument"
    );
    assert_eq!(
        text(|command| {
            command.env("a=b", "c");
        })
        .as_deref(),
        Some("a variable's name holds an equals sign"),
        "a variable"
    );
    assert_eq!(
        text(|command| {
            command.current_dir("a\0b");
        })
        .as_deref(),
        Some("a\0b holds a zero character"),
        "a directory"
    );
    let limited = refusal(|command| {
        command.job_limits(JobLimits {
            job_memory: Some(0),
            ..JobLimits::default()
        });
    });
    assert!(
        matches!(limited, Some(LaunchError::Limit { .. })),
        "a limit of nothing: {limited:?}"
    );
    let chosen = refusal(|command| {
        command.stdout(std::process::Stdio::null());
    });
    assert!(
        matches!(chosen, Some(LaunchError::StreamChosen)),
        "a chosen stream is refused, not ignored: {chosen:?}"
    );
    assert_eq!(
        chosen.map(|error| io::Error::from(error).kind()),
        Some(io::ErrorKind::InvalidInput),
        "the caller's mistake reads as one"
    );
}

/// A start with no job would drop the limits in silence, so each refuses. Without a
/// limit the same command is tried, and its program is not found.
#[test]
fn a_start_with_no_job_refuses_limits() {
    let kinds = |limits: JobLimits| {
        let mut command = crate::process::Command::new(r"C:\no-such-folder\program.exe");
        command.job_limits(limits);
        [
            command.spawn().err(),
            command.output().err(),
            command.status().err(),
        ]
        .map(|error| error.map(|error| error.kind()))
    };
    let limits = JobLimits {
        active_processes: Some(3),
        ..JobLimits::default()
    };
    assert_eq!(kinds(limits), [Some(io::ErrorKind::InvalidInput); 3]);
    assert_eq!(
        kinds(JobLimits::default()),
        [Some(io::ErrorKind::NotFound); 3]
    );
}

/// `StartText::of` for a sandbox whose scratch folder is `C:\s`, by its
/// variables or by why it is refused.
fn sandboxed(
    cleared: bool,
    variables: &[(&str, &str)],
) -> Result<String, Box<dyn std::error::Error>> {
    let mut command = std::process::Command::new(r"C:\tools\git.exe");
    command.envs(variables.iter().copied());
    match StartText::of(&command, cleared, Some(folders())) {
        Ok(text) => Ok(String::from_utf16(&text.environment)?.replace('\0', "|")),
        Err(LaunchError::Environment { why }) => Ok(why.to_owned()),
        Err(other) => Err(other.into()),
    }
}

/// This process may be anywhere, so a sandboxed command does not start where it is.
#[test]
fn a_sandboxed_command_starts_in_its_tree_unless_told_otherwise() -> Outcome {
    let start = |named: Option<&str>, sandbox| -> Result<Option<String>, Failure> {
        let mut command = std::process::Command::new(r"C:\tools\git.exe");
        command.env("SystemRoot", r"C:\Windows");
        if let Some(folder) = named {
            command.current_dir(folder);
        }
        let text = StartText::of(&command, true, sandbox)?;
        Ok(text
            .directory
            .map(|units| String::from_utf16(&units))
            .transpose()?)
    };
    let below = r"C:\t\below";
    assert_eq!(
        start(None, Some(folders()))?.as_deref(),
        Some("C:\\t\0"),
        "none named"
    );
    assert_eq!(
        start(Some(below), Some(folders()))?.as_deref(),
        Some("C:\\t\\below\0"),
        "one named"
    );
    assert_eq!(start(None, None)?, None, "a plain start is left as it was");
    Ok(())
}

/// The scratch folder is what the three variables name, whatever the caller set,
/// and nothing of this process's environment is there.
#[test]
fn a_sandboxed_command_gets_its_scratch_folder_and_nothing_inherited() -> Outcome {
    let expected = r"LOCALAPPDATA=C:\s|SYSTEMROOT=C:\Windows|TEMP=C:\s|TMP=C:\s||";
    for variables in [
        &[("SYSTEMROOT", r"C:\Windows")][..],
        &[
            ("SYSTEMROOT", r"C:\Windows"),
            ("Temp", r"C:\elsewhere"),
            ("tmp", r"C:\elsewhere"),
            ("LocalAppData", r"C:\Users\dev\AppData\Local"),
        ],
    ] {
        assert_eq!(sandboxed(true, variables)?, expected, "{variables:?}");
    }
    Ok(())
}

#[test]
fn a_sandboxed_command_that_would_inherit_or_not_start_is_refused() -> Outcome {
    let root = ("SystemRoot", r"C:\Windows");
    assert_eq!(
        sandboxed(false, &[root])?,
        "a sandboxed command inherits no variable: call env_clear and set each it needs",
        "not cleared"
    );
    assert_eq!(
        sandboxed(true, &[("PATH", r"C:\tools")])?,
        "a sandboxed command needs SystemRoot, without which Windows does not start it",
        "no SystemRoot"
    );
    Ok(())
}
