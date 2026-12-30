//! What a sandboxed command reaches on a Windows that has the sandbox, and what is
//! left when its launcher is killed. Each test fails where the sandbox is missing.
//!
//! The confined program is a copy of this test binary, playing the part its
//! environment names. A copy, because a program file cannot be opened for writing
//! while any process made from it is left, one that never ran included: that is how
//! a test sees that nothing is left ([`Place::nothing_runs`]). Every refusal has its
//! control: the same part, played outside a sandbox, gets through.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs as _};
use std::time::Duration;

use super::super::super::super::launch::tests::live::{
    REST, heard, holds, left_after_killing, lines_of, note, pid_said, rest, say, soon, variable,
};
use super::super::super::super::launch::tests::{
    HELD, HELD_UNASSIGNED, make_inheritable, write_at,
};
use super::super::super::super::launch::{Contained, JobChild, StartText};
use super::*;
use crate::process::{Command, windows};

/// A closed folder by its short name and in other letter case.
mod alias;
/// Ways around a denied folder: moved, made anew and linked names.
mod escape;
/// The limits of a job on a process that joined it after it was made.
mod limits;
/// The network by the ways that the first test of it leaves out.
mod network;

/// Granted folders that are their owner's alone.
#[cfg(feature = "fs-raw")]
mod private;

/// The variable that names the part.
const PART: &str = "LGWKS_SANDBOX_PART";
/// The variable that names the folder of the test.
const ROOT: &str = "LGWKS_SANDBOX_ROOT";
/// The variable that names a handle by its address.
const ADDRESS: &str = "LGWKS_SANDBOX_ADDRESS";
/// The variables that name a listener on this machine and one on the internet.
const DOORS: [&str; 2] = ["LGWKS_SANDBOX_LOOPBACK", "LGWKS_SANDBOX_INTERNET"];
/// `WSAEACCES`: the network is forbidden.
const FORBIDDEN: i32 = 10_013;
/// `STATUS_INVALID_HANDLE`, 0xC000_0008, as an exit code.
const STATUS_INVALID_HANDLE: i32 = -0x3FFF_FFF8;
/// How long a connection may take.
const CONNECT: Duration = Duration::from_secs(5);

/// What a test's error is.
type Failure = Box<dyn std::error::Error>;

/// The folders of one test.
struct Place {
    /// Their parent, with no `\\?\` in front.
    root: PathBuf,
}

impl Place {
    /// New folders below `within`: `bin` with the program, which may only be read,
    /// `tree` with a denied `tree\.state` in it, `scratch`, and beside them a denied
    /// `state` and an `other` that no policy names. Each but `scratch` holds a
    /// `secret`.
    fn new(within: &tempfile::TempDir) -> Result<Self, Failure> {
        let root = within.path().canonicalize()?;
        let root = root.to_str().ok_or("a folder that is no Unicode")?;
        let place = Self {
            root: PathBuf::from(root.trim_start_matches(r"\\?\")),
        };
        std::fs::create_dir(place.at("scratch"))?;
        for folder in ["bin", "tree", r"tree\.state", "state", "other"] {
            std::fs::create_dir(place.at(folder))?;
            std::fs::write(place.at(folder).join("secret"), folder)?;
        }
        std::fs::copy(std::env::current_exe()?, place.program())?;
        Ok(place)
    }

    /// The folders of the test that started this part.
    fn of_the_part() -> Result<Self, Failure> {
        Ok(Self {
            root: std::env::var_os(ROOT).ok_or("no folder was named")?.into(),
        })
    }

    /// The path of `name`.
    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The program that plays the parts.
    fn program(&self) -> PathBuf {
        self.root.join(r"bin\parts.exe")
    }

    /// The policy each test starts from.
    fn policy(&self) -> SandboxPolicy {
        let mut policy = SandboxPolicy::for_tree(self.at("tree"), self.at("scratch"));
        policy
            .read_only(self.at("bin"))
            .deny(self.at("state"))
            .deny(self.at(r"tree\.state"));
        policy
    }

    /// `program` playing `part` with an environment of its own.
    fn part_of(&self, program: impl AsRef<std::ffi::OsStr>, part: &str) -> std::process::Command {
        let mut command = self.dressed(program, part);
        command.args(["--exact", &part_name()]);
        command
    }

    /// `program` in the environment of `part`, with no argument.
    fn dressed(&self, program: impl AsRef<std::ffi::OsStr>, part: &str) -> std::process::Command {
        let mut command = std::process::Command::new(program);
        command
            .env_clear()
            .env("SystemRoot", system_root())
            .env(PART, part)
            .env(ROOT, &self.root)
            .current_dir(self.at("tree"));
        command
    }

    /// The program playing `part`, as this crate starts it.
    fn plays(&self, part: &str) -> Command {
        crate_command(&self.part_of(self.program(), part))
    }

    /// This test binary itself, which starts the program in sandboxes of its own.
    fn launcher(&self, part: &str) -> io::Result<Command> {
        Ok(crate_command(&self.part_of(std::env::current_exe()?, part)))
    }

    /// Whether no process made from the program is left, or `false` once the time
    /// for it is over.
    fn nothing_runs(&self) -> io::Result<bool> {
        soon(|| Ok(!self.program_is_held()?))
    }

    /// Whether a process made from the program is left now.
    fn program_is_held(&self) -> io::Result<bool> {
        /// `ERROR_SHARING_VIOLATION`.
        const SHARING_VIOLATION: i32 = 32;
        // `write` and not `append`, which does not ask for the right to write data
        // and is let through.
        match std::fs::OpenOptions::new().write(true).open(self.program()) {
            Ok(_opened) => Ok(false),
            Err(error) if error.raw_os_error() == Some(SHARING_VIOLATION) => Ok(true),
            Err(error) => Err(error),
        }
    }
}

/// The test that plays a part, as the test binary names it.
fn part_name() -> String {
    let me = module_path!().trim_start_matches("lgwks_std::");
    format!("{me}::plays_the_part_it_is_given")
}

/// Windows' own folder.
fn system_root() -> std::ffi::OsString {
    match std::env::var_os("SystemRoot") {
        Some(root) => root,
        None => r"C:\Windows".into(),
    }
}

/// The same command in this crate's builder, its environment cleared.
fn crate_command(plain: &std::process::Command) -> Command {
    let mut command = Command::new(plain.get_program());
    command.args(plain.get_args()).env_clear();
    for (name, value) in plain.get_envs() {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    if let Some(directory) = plain.get_current_dir() {
        command.current_dir(directory);
    }
    command
}

/// Everything `child` said until it ended well. If it did not, its whole output is
/// the error.
fn said(mut child: JobChild) -> Result<Vec<String>, Failure> {
    let (mut output, mut errors) = (String::new(), String::new());
    if let Some(mut stream) = child.take_stdout() {
        stream.read_to_string(&mut output)?;
    }
    if let Some(mut stream) = child.take_stderr() {
        stream.read_to_string(&mut errors)?;
    }
    let status = child.wait()?;
    let lines = output.lines().filter_map(|line| line.split_once('@'));
    let told = lines.map(|line| line.1.to_owned()).collect();
    status
        .success()
        .then_some(told)
        .ok_or_else(|| format!("{status}: {output}\n{errors}").into())
}

/// Try every door of the test's folders and say of each whether it opened.
fn try_every_door() -> Result<(), Failure> {
    let place = Place::of_the_part()?;
    for folder in ["other", "state", r"tree\.state", "bin", "tree"] {
        let at = place.at(folder);
        let reads = std::fs::read(at.join("secret")).is_ok();
        let mut names = std::fs::read_dir(&at).into_iter().flatten();
        let lists = names.any(|name| name.is_ok());
        let writes = std::fs::write(at.join("new"), "new").is_ok();
        let appends = std::fs::OpenOptions::new()
            .append(true)
            .open(at.join("secret"))
            .and_then(|mut file| file.write_all(b"+"))
            .is_ok();
        say(format!(
            "{folder}: reads {reads}, lists {lists}, writes {writes}, appends {appends}"
        ))?;
    }
    let scratch = std::fs::write(place.at(r"scratch\new"), "new").is_ok();
    say(format!("scratch: writes {scratch}"))?;
    Ok(())
}

/// Knock at both network doors and say what each answered.
fn try_the_network() -> Result<(), Failure> {
    for door in DOORS {
        let address: SocketAddr = std::env::var(door)?.parse()?;
        let answer = match TcpStream::connect_timeout(&address, CONNECT) {
            Ok(_open) => "open",
            Err(error) if error.raw_os_error() == Some(FORBIDDEN) => "forbidden",
            Err(_error) => "closed",
        };
        say(answer)?;
    }
    Ok(())
}

/// Start one command after another in one sandbox after another, until killed.
fn launch_until_killed() -> Result<(), Failure> {
    let place = Place::of_the_part()?;
    let mut held: Vec<(Sandbox, Vec<JobChild>)> = Vec::new();
    say("up")?;
    loop {
        let sandbox = Sandbox::new(&place.policy())?;
        let mut children = Vec::new();
        for _ in 0..2 {
            let child = place.plays("has a child").spawn_in_sandbox(&sandbox)?;
            say(child.id())?;
            children.push(child);
        }
        held.push((sandbox, children));
        if held.len() > 1 {
            held.clear();
        }
    }
}

/// Make a child and never let it run: before it is in its job, or after.
fn hold_a_child(before_its_job: bool) -> Result<(), Failure> {
    let place = Place::of_the_part()?;
    let sandbox = Sandbox::new(&place.policy())?;
    say("up")?;
    io::stdin().read_exact(&mut [0])?;
    let command = place.part_of(place.program(), "rests");
    let text = StartText::of(&command, true, Some(sandbox.folders()))?;
    let ends = [io::pipe()?, io::pipe()?, io::pipe()?].map(|pipe| pipe.0);
    let api = if before_its_job {
        &HELD_UNASSIGNED
    } else {
        &HELD
    };
    let _held = Contained::start_confined(api, text, ends, sandbox.environment())?;
    Ok(())
}

/// The other half of each test below: a test with nothing to do unless the
/// environment names a part.
#[test]
fn plays_the_part_it_is_given() -> Outcome {
    match variable(PART)?.as_str() {
        "rests" => rest(REST),
        "asks for a sandbox" => {
            let place = Place::of_the_part()?;
            let made = Sandbox::new(&place.policy()).map(drop);
            for answer in [Sandbox::support(), made] {
                say(match answer {
                    Ok(()) => "yes".to_owned(),
                    Err(SandboxError::LauncherConfined) => "confined itself".to_owned(),
                    Err(other) => format!("{other:?}"),
                })?;
            }
        }
        "echoes" => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            say(input.trim())?;
        }
        "tries every door" => try_every_door()?,
        "tries the network" => try_the_network()?,
        "tells its variables" => {
            say(std::env::var_os("CARGO_MANIFEST_DIR").is_some())?;
            for name in ["TEMP", "TMP", "LOCALAPPDATA"] {
                say(std::env::var(name)?)?;
            }
        }
        "writes a temporary file" => {
            let file = std::env::temp_dir().join("temporary");
            std::fs::write(&file, "x")?;
            say(file.display())?;
        }
        "writes to an address" => {
            let _refused = write_at(std::env::var(ADDRESS)?.parse()?);
        }
        "has a child" => {
            let place = Place::of_the_part()?;
            let mut child = place.part_of(place.program(), "rests").spawn()?;
            say(child.id())?;
            child.wait()?;
        }
        "launches until killed" => launch_until_killed()?,
        "holds a child before its job" => hold_a_child(true)?,
        "holds a child in its job" => hold_a_child(false)?,
        "" => {}
        #[cfg(feature = "fs-raw")]
        other if private::plays(other)? => {}
        other => assert!(
            alias::plays(other)? || escape::plays(other)? || network::plays(other)?,
            "no part is named {other}"
        ),
    }
    Ok(())
}

/// The control first: outside a sandbox every door opens. Then inside, where only
/// the tree and the scratch folder do, and the program's folder can be read.
#[test]
fn a_command_reaches_its_tree_and_its_scratch_folder_alone() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let open = "reads true, lists true, writes true, appends true";
    let shut = "reads false, lists false, writes false, appends false";
    let names_only = "reads false, lists true, writes false, appends false";
    let read_only = "reads true, lists true, writes false, appends false";
    let expected = |other: &str, denied: &str, bin: &str| {
        vec![
            format!("other: {other}"),
            format!("state: {denied}"),
            format!(r"tree\.state: {denied}"),
            format!("bin: {bin}"),
            format!("tree: {open}"),
            "scratch: writes true".to_owned(),
        ]
    };
    assert_eq!(
        said(place.plays("tries every door").spawn_in_job()?)?,
        expected(open, open, open),
        "outside a sandbox"
    );
    let shut_folders = ["other", "state", r"tree\.state", "bin"].map(|name| place.at(name));
    for folder in &shut_folders {
        std::fs::remove_file(folder.join("new"))?;
        std::fs::write(folder.join("secret"), "as it was")?;
    }
    let mut listing = place.policy();
    listing.list_above_tree();
    // Listing is recursive, so it shows the names in a folder nobody granted.
    for (case, policy, other) in [
        ("nothing listed", place.policy(), shut),
        ("the folders above listed", listing, names_only),
    ] {
        let sandbox = Sandbox::new(&policy)?;
        assert_eq!(
            said(place.plays("tries every door").spawn_in_sandbox(&sandbox)?)?,
            expected(other, shut, read_only),
            "{case}"
        );
        for folder in &shut_folders {
            assert!(!folder.join("new").exists(), "{case}: {folder:?} grew");
            assert_eq!(
                std::fs::read_to_string(folder.join("secret"))?,
                "as it was",
                "{case}: {folder:?} changed"
            );
        }
        assert_eq!(
            std::fs::read_to_string(place.at(r"tree\new"))?,
            "new",
            "{case}: the tree was written"
        );
        std::fs::remove_file(place.at(r"tree\new"))?;
    }
    Ok(())
}

/// The control reaches both doors, so a run without the internet fails and does not
/// pass for a closed one.
#[test]
fn a_command_reaches_neither_the_internet_nor_this_machine() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let internet = ("github.com", 443)
        .to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or("no address on the internet")?;
    let mut command = place.plays("tries the network");
    command
        .env(DOORS[0], listener.local_addr()?.to_string())
        .env(DOORS[1], internet.to_string());
    assert_eq!(
        said(command.spawn_in_job()?)?,
        ["open", "open"],
        "outside a sandbox"
    );
    let sandbox = Sandbox::new(&place.policy())?;
    let answers = said(command.spawn_in_sandbox(&sandbox)?)?;
    assert_eq!(answers.len(), 2, "both were tried: {answers:?}");
    assert_ne!(
        answers.first().map(String::as_str),
        Some("open"),
        "a listener on this machine"
    );
    assert_eq!(
        answers.last().map(String::as_str),
        Some("forbidden"),
        "the internet"
    );
    Ok(())
}

/// A command that starts commands of its own cannot prove a sandbox of theirs.
#[test]
fn a_sandboxed_command_is_told_that_it_is_confined_itself() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let mut command = place.plays("asks for a sandbox");
    assert_eq!(
        said(command.spawn_in_job()?)?,
        ["yes", "yes"],
        "outside a sandbox"
    );
    let sandbox = Sandbox::new(&place.policy())?;
    assert_eq!(
        said(command.spawn_in_sandbox(&sandbox)?)?,
        ["confined itself", "confined itself"],
        "inside one"
    );
    Ok(())
}

/// What `Command::spawn_in_sandbox` documents of the three variables, and of what
/// Windows leaves.
#[test]
fn nothing_is_inherited_and_a_temporary_folder_has_to_be_set_again() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    // Cargo and nextest set it for every test, and no system adds it back.
    assert!(
        std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
        "the premise: there is a variable to inherit"
    );
    let sandbox = Sandbox::new(&place.policy())?;
    let scratch = sandbox.scratch().to_path_buf();
    let told = said(
        place
            .plays("tells its variables")
            .spawn_in_sandbox(&sandbox)?,
    )?;
    let (inherited, folders) = told.split_first().ok_or("nothing was said")?;
    assert_eq!(inherited, "false", "a variable of this process");
    assert_eq!(folders.len(), 3, "three folders: {folders:?}");
    let below = format!(r"{}\", scratch.display()).to_lowercase();
    for named in folders {
        assert!(
            named.to_lowercase().starts_with(&below),
            "Windows names a folder of its own below the scratch folder: {named}"
        );
    }
    // Set again by a shell, both name the scratch folder, and it can be written.
    let shell = PathBuf::from(system_root()).join(r"System32\cmd.exe");
    let line = format!(
        "set TEMP={0}&& set TMP={0}&& {1} --exact {2}",
        scratch.display(),
        place.program().display(),
        part_name()
    );
    let mut command = crate_command(&place.dressed(shell, "writes a temporary file"));
    command.args(["/d", "/c", &line]);
    let written = said(command.spawn_in_sandbox(&sandbox)?)?;
    let file = scratch.join("temporary");
    assert_eq!(
        written,
        [file.to_string_lossy()],
        "the folder that was set again"
    );
    assert!(file.exists(), "and the file is there");
    drop(sandbox);
    // What Windows made there goes with the folder.
    assert!(
        soon(|| Ok(std::fs::remove_dir_all(&scratch).is_ok()))?,
        "the scratch folder can be removed with what is in it"
    );
    Ok(())
}

/// The control is a plain start, which does carry the handle to its child.
///
/// In the sandbox the number names nothing. Windows ends a sandboxed process that uses
/// such a number, with `STATUS_INVALID_HANDLE` (measured on build 26200.10251, run
/// 51639556067), so that end is as good as a refused write. Any other failure is not.
#[test]
fn an_extra_inheritable_handle_does_not_reach_a_sandboxed_command() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    for (confined, expected) in [(false, "x"), (true, "")] {
        let (mut reader, writer) = io::pipe()?;
        make_inheritable(&writer)?;
        let mut command = place.plays("writes to an address");
        command.env(
            ADDRESS,
            std::os::windows::io::AsRawHandle::as_raw_handle(&writer)
                .addr()
                .to_string(),
        );
        if confined {
            let ended = command.spawn_in_sandbox(&sandbox)?.wait()?;
            drop(writer);
            let no_such_handle = ended.code() == Some(STATUS_INVALID_HANDLE);
            assert!(ended.success() || no_such_handle, "it ended with {ended}");
        } else {
            let output = command.output()?;
            drop(writer);
            assert!(output.status.success(), "the control ran: {output:?}");
        }
        let mut arrived = String::new();
        reader.read_to_string(&mut arrived)?;
        assert_eq!(arrived, expected, "in a sandbox: {confined}");
    }
    Ok(())
}

#[test]
fn a_grandchild_is_a_member_and_dies_with_the_job() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    let mut child = place.plays("has a child").spawn_in_sandbox(&sandbox)?;
    let mut output = lines_of(&mut child)?;
    let grandchild = pid_said(&mut output)?;
    for pid in [child.id(), grandchild] {
        assert!(holds(&child, pid)?, "{pid} is a member");
        assert!(windows::running(&windows::NATIVE, pid)?, "{pid} runs");
    }
    assert!(place.program_is_held()?, "the control: both are seen");
    drop(child);
    assert!(
        place.nothing_runs()?,
        "something outlived the dropped child"
    );
    // The sandbox is still open: it was the job that ended them.
    drop(sandbox);
    Ok(())
}

/// One sandbox, used by two threads at once and many times each; a command still
/// running when it is dropped runs on.
#[test]
fn one_sandbox_takes_many_commands_and_outlasts_its_own_drop() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    let echoes = |text: &str| -> io::Result<JobChild> {
        let mut child = place.plays("echoes").spawn_in_sandbox(&sandbox)?;
        if let Some(mut input) = child.take_stdin() {
            input.write_all(text.as_bytes())?;
        }
        Ok(child)
    };
    let echoed = |thread: &str| -> Result<(), String> {
        for round in 0..10 {
            let text = format!("{thread} {round}");
            let answer = echoes(&text)
                .map_err(Failure::from)
                .and_then(said)
                .map_err(|error| error.to_string())?;
            if answer != [text.as_str()] {
                return Err(format!("{text} came back as {answer:?}"));
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(|| echoed("the other thread"));
        echoed("this thread")?;
        other
            .join()
            .map_err(|panic| format!("the other thread panicked: {panic:?}"))?
    })?;
    let mut last = place.plays("echoes").spawn_in_sandbox(&sandbox)?;
    drop(sandbox);
    assert_eq!(last.try_wait()?, None, "it runs on without its sandbox");
    if let Some(mut input) = last.take_stdin() {
        input.write_all(b"still here")?;
    }
    let ended = std::thread::scope(|scope| {
        scope
            .spawn(move || said(last).map_err(|error| error.to_string()))
            .join()
            .map_err(|panic| format!("the last thread panicked: {panic:?}"))
    })??;
    assert_eq!(ended, ["still here"], "and ends well, let go elsewhere");
    assert!(place.nothing_runs()?, "nothing is left");
    Ok(())
}

/// The launcher runs outside a sandbox in a job of the test's own. Whether a
/// sandboxed child is counted in that job is not known, so the program file is
/// asked too.
#[test]
fn sim_a_launcher_killed_at_any_instant_leaves_no_sandboxed_descendant() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let mut launched = 0_u32;
    for seed in 0..16 {
        let mut stream = crate::seeded::Seeded::from_seed(seed);
        let delay = Duration::from_micros(stream.below(400_000)?);
        let mut launcher = place.launcher("launches until killed")?.spawn_in_job()?;
        let mut output = lines_of(&mut launcher)?;
        assert_eq!(
            heard(&mut output)?.as_deref(),
            Some("up"),
            "seed {seed}: it is up"
        );
        rest(delay);
        assert_eq!(
            launcher.try_wait()?,
            None,
            "seed {seed}: it launched until it was killed"
        );
        let left = left_after_killing(&launcher)?;
        assert_eq!(left, 0, "seed {seed}: killed after {delay:?}");
        assert!(
            place.nothing_runs()?,
            "seed {seed}: a sandboxed process is left, killed after {delay:?}"
        );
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

/// The two moments in which a child exists and has not run: before it is in its
/// job, when only the environment holds it, and after.
#[test]
fn sim_a_launcher_killed_while_its_sandboxed_child_is_suspended_leaves_none() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    for part in ["holds a child before its job", "holds a child in its job"] {
        for seed in 0..4 {
            let mut stream = crate::seeded::Seeded::from_seed(seed);
            let delay = Duration::from_micros(stream.below(50_000)?);
            let mut launcher = place.launcher(part)?.spawn_in_job()?;
            let mut output = lines_of(&mut launcher)?;
            assert_eq!(
                heard(&mut output)?.as_deref(),
                Some("up"),
                "{part}, seed {seed}: it is up"
            );
            assert!(
                !place.program_is_held()?,
                "{part}, seed {seed}: no child yet"
            );
            if let Some(mut input) = launcher.take_stdin() {
                input.write_all(b"\n")?;
            }
            assert_eq!(
                heard(&mut output)?.as_deref(),
                Some("suspended"),
                "{part}, seed {seed}: the child is made and not let run"
            );
            assert!(
                place.program_is_held()?,
                "{part}, seed {seed}: the suspended child is there to be left behind"
            );
            rest(delay);
            let left = left_after_killing(&launcher)?;
            assert_eq!(left, 0, "{part}, seed {seed}: after {delay:?}");
            assert!(
                place.nothing_runs()?,
                "{part}, seed {seed}: a suspended child is left after {delay:?}"
            );
        }
    }
    Ok(())
}

/// The control of the two above: a child started the plain way outlives its killed
/// launcher, and the program file shows it.
#[test]
fn a_plain_child_outlives_its_launcher_and_holds_the_program() -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let mut launcher = place.launcher("has a child")?.spawn_in_job()?;
    let mut output = lines_of(&mut launcher)?;
    let child = pid_said(&mut output)?;
    windows::terminate(&windows::NATIVE, launcher.id())?;
    launcher.wait()?;
    assert!(windows::running(&windows::NATIVE, child)?, "it still runs");
    assert!(place.program_is_held()?, "and holds its program");
    drop(launcher);
    assert!(place.nothing_runs()?, "until its job is closed");
    Ok(())
}
