//! The live kernel: what a launch in a job holds, and what is left when the
//! launcher is killed. The launched programs are this test binary itself,
//! playing the part its environment names. Not under Miri.

use std::io::{BufReader, PipeReader, Read as _, Write as _};
use std::time::{Duration, Instant};

use super::*;
use crate::process::{Command, windows};

/// Whether each limit of a job bites.
pub(in crate::process::windows) mod limits;

/// The variable that names the part.
const PART: &str = "LGWKS_LAUNCH_PART";
/// The variable that names a handle by its address.
const ADDRESS: &str = "LGWKS_LAUNCH_ADDRESS";
/// How long a part that waits to be killed waits, so a failed test leaves
/// nothing for long.
pub(in crate::process::windows) const REST: Duration = Duration::from_secs(60);
/// How long the kernel is given to empty a job.
const SETTLE: Duration = Duration::from_secs(20);

/// This test binary, to play `part`, as `std`'s builder: no lock and no job is
/// behind its start.
fn plain(part: &str) -> io::Result<std::process::Command> {
    let me = module_path!().trim_start_matches("lgwks_std::");
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args(["--exact", &format!("{me}::plays_the_part_it_is_given")])
        .env(PART, part);
    Ok(command)
}

/// The same through this crate's builder.
fn actor(part: &str) -> io::Result<Command> {
    let plain = plain(part)?;
    let mut command = Command::new(plain.get_program());
    command.args(plain.get_args()).env(PART, part);
    Ok(command)
}

/// The text of the variable `name`, empty when it is not set.
pub(in crate::process::windows) fn variable(name: &str) -> Result<String, std::env::VarError> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        told => told,
    }
}

/// Say one line the test reads, told from the test harness's own by its `@`.
pub(in crate::process::windows) fn say(text: impl fmt::Display) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "@{text}")?;
    output.flush()
}

/// The next line said, `None` at end-of-file.
pub(in crate::process::windows) fn heard(
    output: &mut impl io::BufRead,
) -> io::Result<Option<String>> {
    let mut line = String::new();
    while output.read_line(&mut line)? != 0 {
        if let Some((_, said)) = line.trim_end().split_once('@') {
            return Ok(Some(said.to_owned()));
        }
        line.clear();
    }
    Ok(None)
}

/// Say one line on the error stream, for who reads the run.
pub(in crate::process::windows) fn note(text: impl fmt::Display) -> io::Result<()> {
    let mut errors = io::stderr().lock();
    writeln!(errors, "{text}")
}

/// Do nothing for `time`, or until this process is killed.
pub(in crate::process::windows) fn rest(time: Duration) {
    let started = Instant::now();
    while started.elapsed() < time {
        std::thread::yield_now();
    }
}

/// Whether `done` answers yes within [`SETTLE`].
pub(in crate::process::windows) fn soon(
    mut done: impl FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    let started = Instant::now();
    while started.elapsed() < SETTLE {
        if done()? {
            return Ok(true);
        }
        std::thread::yield_now();
    }
    done()
}

/// The part of a launcher whose child is made and not let run.
pub(super) fn hold() {
    let _said = say("suspended");
    rest(REST);
}

/// The other half of each test below: a test with nothing to do unless the
/// environment names a part.
#[test]
fn plays_the_part_it_is_given() -> Outcome {
    match variable(PART)?.as_str() {
        "rests" => rest(REST),
        "echoes" => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            say(input.trim())?;
        }
        "tells where it is" => {
            say(std::env::current_dir()?.display())?;
            say(variable("LGWKS_LAUNCH_SAID")?)?;
            say(std::env::var_os("CARGO_MANIFEST_DIR").is_some())?;
        }
        "has a child" => {
            let mut child = plain("rests")?.spawn()?;
            say(child.id())?;
            child.wait()?;
        }
        "writes to an address" => {
            let _refused = write_at(std::env::var(ADDRESS)?.parse()?);
        }
        "launches again and again" => {
            say("up")?;
            let until = Instant::now().checked_add(REST);
            let mut held = Vec::new();
            while until.is_some_and(|until| Instant::now() < until) {
                let child = actor("has a child")?.spawn_in_job()?;
                say(child.id())?;
                held.push(child);
                if held.len() > 2 {
                    held.clear();
                }
            }
        }
        "holds its child suspended" => {
            say("up")?;
            io::stdin().read_exact(&mut [0])?;
            let text = StartText::of(&plain("rests")?, false, None)?;
            let ends = [io::pipe()?, io::pipe()?, io::pipe()?].map(|pipe| pipe.0);
            let _held = Contained::start(&HELD, text, ends)?;
        }
        "starts one the plain way" => {
            let mut child = plain("rests")?.spawn()?;
            say(child.id())?;
            child.wait()?;
        }
        _ => {}
    }
    Ok(())
}

/// The child's output, line by line.
pub(in crate::process::windows) fn lines_of(
    child: &mut JobChild,
) -> io::Result<BufReader<PipeReader>> {
    child
        .take_stdout()
        .map(BufReader::new)
        .ok_or_else(|| io::Error::other("the output was already taken"))
}

/// The pid said next.
pub(in crate::process::windows) fn pid_said(
    output: &mut impl io::BufRead,
) -> Result<u32, Box<dyn std::error::Error>> {
    Ok(heard(output)?.ok_or("nothing was said")?.parse()?)
}

/// Whether the job of `child` holds `pid`.
pub(in crate::process::windows) fn holds(
    child: &JobChild,
    pid: u32,
) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(child.members()?.pids().contains(&i32::try_from(pid)?))
}

#[test]
fn a_child_and_its_child_are_members_and_a_drop_kills_both() -> Outcome {
    let mut child = actor("has a child")?.spawn_in_job()?;
    let mut output = lines_of(&mut child)?;
    let grandchild = pid_said(&mut output)?;
    for pid in [child.id(), grandchild] {
        assert!(holds(&child, pid)?, "{pid} is a member");
        assert!(windows::running(&windows::NATIVE, pid)?, "{pid} runs");
    }
    assert_eq!(child.try_wait()?, None, "a running child has no status");
    let first = child.id();
    drop(child);
    for pid in [first, grandchild] {
        assert!(
            soon(|| Ok(!windows::running(&windows::NATIVE, pid)?))?,
            "{pid} outlived the dropped child"
        );
    }
    Ok(())
}

#[test]
fn the_three_streams_and_end_of_file_arrive() -> Outcome {
    let mut child = actor("echoes")?.spawn_in_job()?;
    if let Some(mut input) = child.take_stdin() {
        input.write_all("grün".as_bytes())?;
    }
    let mut output = lines_of(&mut child)?;
    assert_eq!(heard(&mut output)?.as_deref(), Some("grün"), "in and out");
    assert_eq!(
        heard(&mut output)?,
        None,
        "end-of-file, while the launch is held"
    );
    let mut errors = String::new();
    if let Some(mut stream) = child.take_stderr() {
        stream.read_to_string(&mut errors)?;
    }
    assert_eq!(errors, "", "the error stream ends too");
    assert!(child.wait()?.success(), "and it ended well");
    Ok(())
}

#[test]
fn end_of_file_arrives_once_a_killed_job_is_empty() -> Outcome {
    let mut child = actor("has a child")?.spawn_in_job()?;
    let mut output = lines_of(&mut child)?;
    let _grandchild = pid_said(&mut output)?;
    child.kill()?;
    assert_eq!(
        heard(&mut output)?,
        None,
        "the grandchild held the output too"
    );
    assert!(!child.wait()?.success(), "a killed child did not end well");
    assert!(
        soon(|| Ok(child.members()?.is_empty()))?,
        "the job is empty"
    );
    child.kill()?;
    Ok(())
}

#[test]
fn a_child_reads_its_directory_and_its_variables() -> Outcome {
    let place = std::env::temp_dir().canonicalize()?;
    // Cargo and nextest set it for every test, and no system adds it back.
    assert!(
        std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
        "the premise: there is a variable to inherit"
    );
    for (cleared, inherits) in [(false, true), (true, false)] {
        let mut command = actor("tells where it is")?;
        if cleared {
            command
                .env_clear()
                .env(PART, "tells where it is")
                .env("PATH", std::env::var_os("PATH").ok_or("there is a PATH")?);
        }
        let mut child = command
            .env("LGWKS_LAUNCH_SAID", "a=b ü")
            .current_dir(&place)
            .spawn_in_job()?;
        let mut output = lines_of(&mut child)?;
        let directory = heard(&mut output)?.ok_or("no directory")?;
        assert_eq!(
            Path::new(&directory).canonicalize()?,
            place,
            "its directory"
        );
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some("a=b ü"),
            "a set variable"
        );
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some(if inherits { "true" } else { "false" }),
            "an inherited variable, cleared: {cleared}"
        );
        child.wait()?;
    }
    Ok(())
}

/// 259 is `STILL_ACTIVE`: read from the exit code alone, this child never ends.
#[test]
fn a_child_that_exits_with_259_has_exited() -> Outcome {
    let root = std::env::var_os("SystemRoot").ok_or("no SystemRoot")?;
    let shell = Path::new(&root).join(r"System32\cmd.exe");
    let child = Command::new(shell)
        .args(["/C", "exit 259"])
        .spawn_in_job()?;
    assert_eq!(child.wait()?.code(), Some(259), "waited for");
    assert_eq!(
        child.try_wait()?.and_then(|status| status.code()),
        Some(259),
        "and asked again"
    );
    Ok(())
}

/// The control is a plain start, which does carry the handle to its child.
#[test]
fn an_extra_inheritable_handle_does_not_reach_the_child() -> Outcome {
    for (in_job, expected) in [(false, "x"), (true, "")] {
        let (mut reader, writer) = io::pipe()?;
        make_inheritable(&writer)?;
        let mut command = actor("writes to an address")?;
        command.env(ADDRESS, writer.as_raw_handle().addr().to_string());
        if in_job {
            let child = command.spawn_in_job()?;
            drop(writer);
            child.wait()?;
        } else {
            command.output()?;
            drop(writer);
        }
        let mut arrived = String::new();
        reader.read_to_string(&mut arrived)?;
        assert_eq!(arrived, expected, "in a job: {in_job}");
    }
    Ok(())
}

/// A start of this crate on another thread never carries a launch's pipe ends
/// away: each launch reads its end-of-file while every resting child still runs.
#[test]
fn other_starts_of_this_crate_hold_no_end_of_file_back() -> Outcome {
    const ROUNDS: u32 = 8;
    let resting = std::thread::scope(|scope| {
        let starts = scope.spawn(|| {
            (0..ROUNDS)
                .map(|_| {
                    actor("rests")?
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                })
                .collect::<io::Result<Vec<_>>>()
        });
        for _ in 0..ROUNDS {
            let mut child = actor("echoes")?.spawn_in_job()?;
            let input = child.take_stdin();
            drop(input);
            let mut output = lines_of(&mut child)?;
            while heard(&mut output)?.is_some() {}
        }
        starts
            .join()
            .map_err(|panic| io::Error::other(format!("the other thread panicked: {panic:?}")))?
    })?;
    for mut child in resting {
        let ended = child.try_wait()?;
        child.kill()?;
        child.wait()?;
        assert_eq!(ended, None, "a resting child ended first");
    }
    Ok(())
}

/// Kill the launcher alone, as a crash or a task manager would, and say how many
/// processes of the job around it are left once it had time to empty.
pub(in crate::process::windows) fn left_after_killing(launcher: &JobChild) -> io::Result<usize> {
    windows::terminate(&windows::NATIVE, launcher.id())?;
    launcher.wait()?;
    let _emptied = soon(|| Ok(launcher.members()?.is_empty()))?;
    Ok(launcher.members()?.len())
}

/// Each launcher runs in a job of the test's own. The kernel lists everything
/// started below it there, a child that never ran included, and that job is not
/// closed before the count.
#[test]
fn sim_a_launcher_killed_at_any_instant_leaves_no_descendant() -> Outcome {
    let mut launched = 0_u32;
    for seed in 0..16 {
        let mut stream = crate::seeded::Seeded::from_seed(seed);
        let delay = Duration::from_micros(stream.below(200_000)?);
        let mut launcher = actor("launches again and again")?.spawn_in_job()?;
        let mut output = lines_of(&mut launcher)?;
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some("up"),
            "seed {seed}: it is up"
        );
        rest(delay);
        let left = left_after_killing(&launcher)?;
        assert_eq!(left, 0, "seed {seed}: killed after {delay:?}");
        while heard(&mut output)?.is_some() {
            launched = launched.saturating_add(1);
        }
    }
    assert!(
        launched > 0,
        "some launchers had launched when they were killed"
    );
    Ok(())
}

#[test]
fn sim_a_launcher_killed_while_its_child_is_suspended_leaves_none() -> Outcome {
    for seed in 0..4 {
        let mut stream = crate::seeded::Seeded::from_seed(seed);
        let delay = Duration::from_micros(stream.below(50_000)?);
        let mut launcher = actor("holds its child suspended")?.spawn_in_job()?;
        let mut output = lines_of(&mut launcher)?;
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some("up"),
            "seed {seed}: it is up"
        );
        let before = launcher.members()?.len();
        if let Some(mut input) = launcher.take_stdin() {
            input.write_all(b"\n")?;
        }
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some("suspended"),
            "seed {seed}: the child is made and not let run"
        );
        assert_eq!(
            launcher.members()?.len(),
            before.saturating_add(1),
            "seed {seed}: the suspended child is there to be left behind"
        );
        rest(delay);
        assert_eq!(
            left_after_killing(&launcher)?,
            0,
            "seed {seed}: after {delay:?}"
        );
    }
    Ok(())
}

/// The control of the two above: a child started the plain way outlives its
/// killed launcher, and the count shows it.
#[test]
fn a_plain_child_outlives_its_launcher_and_is_counted() -> Outcome {
    let mut launcher = actor("starts one the plain way")?.spawn_in_job()?;
    let mut output = lines_of(&mut launcher)?;
    let child = pid_said(&mut output)?;
    windows::terminate(&windows::NATIVE, launcher.id())?;
    launcher.wait()?;
    assert!(windows::running(&windows::NATIVE, child)?, "it still runs");
    assert!(holds(&launcher, child)?, "and is counted");
    Ok(())
}
