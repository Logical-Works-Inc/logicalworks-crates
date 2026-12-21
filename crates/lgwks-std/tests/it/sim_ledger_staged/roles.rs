//! The processes and directories the staged-record journeys run on.
//!
//! An owner is this test binary run again in a role, so every lock, link and
//! unlink in a journey is the kernel's, and a peer's sweep is another
//! process's first hold. Nothing here judges a ledger: the journeys beside it
//! do, against a model written from the promises.

use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead as _, ErrorKind, Read as _, Write as _};
use std::mem::ManuallyDrop;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use lgwks_std::process::{LifelineHold, hold_run, lifeline_pid, running_processes};

use crate::seeded_bytes::poll_within;

/// What every test here returns: a fixture that cannot be built fails the test
/// with its cause instead of panicking.
pub(crate) type TestResult = Result<(), Box<dyn Error>>;

/// The variable that puts this binary in a role.
const ROLE_VAR: &str = "LGWKS_STAGED_ROLE";

/// The directory a role's release programs make their marks in.
const MARKS_VAR: &str = "LGWKS_STAGED_MARKS";

/// The name a role gives its marks.
const TAG_VAR: &str = "LGWKS_STAGED_TAG";

/// The ledger directory every role of one case shares.
const LEASE_VAR: &str = "LGWKS_LEASE_DIR";

/// What a role prints that its parent reads.
const SAYS: &str = "ledger-staged: ";

/// The first line of every record.
pub(crate) const HEADER: &str = "lgwks-lease 1";

/// Probes a fact may take to arrive: a count, so the bound is the same on
/// every run.
pub(crate) const POLL: u32 = 1 << 22;

/// Probes a role may take to answer before it is called hung.
const HEARD: u32 = 1 << 26;

/// A case directory with the ledger and the marks in it, removed with all it
/// holds when the case ends.
pub(crate) struct Case(pub(crate) PathBuf);

impl Case {
    /// A fresh case `tag`: a private ledger directory and an empty marks one.
    pub(crate) fn new(tag: &str) -> Result<Self, Box<dyn Error>> {
        let root = std::env::temp_dir().join(format!("lgwks-staged-{}-{tag}", std::process::id()));
        fs::create_dir_all(&root)?;
        let case = Self(root);
        fs::DirBuilder::new().mode(0o700).create(case.leases())?;
        fs::create_dir(case.marks())?;
        Ok(case)
    }

    /// The ledger directory.
    pub(crate) fn leases(&self) -> PathBuf {
        self.0.join("leases")
    }

    /// Where release programs leave their marks.
    pub(crate) fn marks(&self) -> PathBuf {
        self.0.join("marks")
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        // A directory a case made unwritable is made writable to be removed.
        if let Err(error) = fs::set_permissions(self.leases(), fs::Permissions::from_mode(0o700)) {
            lgwks_std::trace::debug!(%error, "a staged case ledger could not be reopened");
        }
        if let Err(error) = fs::remove_dir_all(&self.0) {
            lgwks_std::trace::debug!(%error, "a staged case directory could not be removed");
        }
    }
}

/// A flag a watcher spins on, set when it drops so no early return leaves the
/// watcher spinning.
pub(crate) struct Stop<'flag>(pub(crate) &'flag AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// One line of a role's progress, for its parent.
fn say(text: &str) -> TestResult {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{SAYS}{text}")?;
    out.flush()?;
    Ok(())
}

/// The environment variable `name`, or a named refusal.
fn env_of(name: &str) -> Result<String, Box<dyn Error>> {
    match std::env::var(name) {
        Ok(value) => Ok(value),
        Err(error) => Err(format!("{name}: {error}").into()),
    }
}

/// The owner role: waits for commands on stdin. `hold` takes a release hold
/// whose program makes the mark `<tag>-<n>`, `drop` lets the last hold go, and
/// `quit` ends the process with its holds open, for its lifeline to release.
fn act_as_owner() -> TestResult {
    let marks = PathBuf::from(env_of(MARKS_VAR)?);
    let tag = env_of(TAG_VAR)?;
    let mut holds: Vec<LifelineHold> = Vec::new();
    let mut asked = 0_usize;
    say("ready")?;
    for line in std::io::stdin().lock().lines() {
        match line?.trim() {
            "hold" => {
                let mark = marks.join(format!("{tag}-{asked}"));
                match hold_run(Path::new("/bin/mkdir"), &mark) {
                    Ok(hold) => {
                        holds.push(hold);
                        let pid = lifeline_pid().ok_or("a hold started no lifeline")?;
                        say(&format!("held {asked} lifeline={pid}"))?;
                    }
                    Err(error) => say(&format!("refused {asked} {:?}: {error}", error.kind()))?,
                }
                asked = asked.saturating_add(1);
            }
            "drop" => {
                holds.truncate(holds.len().saturating_sub(1));
                say("dropped")?;
            }
            "quit" => {
                // A hold that never drops is how an owner dies mid-task.
                let _open = ManuallyDrop::new(std::mem::take(&mut holds));
                say("quitting")?;
                return Ok(());
            }
            _ => {}
        }
    }
    Ok(())
}

/// The sweeper role: one hold, which sweeps the ledger before it is written,
/// dropped at once.
fn act_as_sweeper() -> TestResult {
    let mark = PathBuf::from(env_of(MARKS_VAR)?).join(env_of(TAG_VAR)?);
    match hold_run(Path::new("/bin/mkdir"), &mark) {
        Ok(hold) => {
            drop(hold);
            say("held")
        }
        Err(error) => say(&format!("refused {:?}: {error}", error.kind())),
    }
}

/// The role this process was started in, run; `None` in the parent.
pub(crate) fn act_by_role() -> Option<TestResult> {
    let role = match std::env::var(ROLE_VAR) {
        Ok(role) => role,
        Err(std::env::VarError::NotPresent) => return None,
        Err(error) => return Some(Err(format!("{ROLE_VAR}: {error}").into())),
    };
    Some(match role.as_str() {
        "owner" => act_as_owner(),
        "sweeper" => act_as_sweeper(),
        other => Err(format!("{ROLE_VAR}: no role {other:?}").into()),
    })
}

/// This binary started as `role` re-running `entry`, in the ledger `leases`,
/// under `umask` when one is named.
fn start_role(
    case: &Case,
    entry: &str,
    role: &str,
    tag: &str,
    (leases, umask): (&Path, Option<&str>),
) -> std::io::Result<Child> {
    let exe = std::env::current_exe()?;
    let mut command = match umask {
        Some(mask) => {
            let mut shell = Command::new("/bin/sh");
            shell
                .arg("-c")
                .arg(format!("umask {mask}; exec \"$0\" \"$@\""))
                .arg(exe);
            shell
        }
        None => Command::new(exe),
    };
    command
        .args(["--exact", entry, "--nocapture", "--test-threads=1"])
        .env(ROLE_VAR, role)
        .env(MARKS_VAR, case.marks())
        .env(TAG_VAR, tag)
        .env(LEASE_VAR, leases)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}

/// The read end of a role's stdout, made non-blocking so a role that hangs is
/// a probe budget spent, never a test that waits for ever.
struct Pipe {
    /// The role's stdout.
    out: ChildStdout,
    /// Bytes read and not yet taken as a line.
    buf: Vec<u8>,
    /// Whether the role closed its stdout.
    ended: bool,
}

impl Pipe {
    /// The pipe of `child`'s stdout, in non-blocking mode.
    fn of(child: &mut Child) -> Result<Self, Box<dyn Error>> {
        let out = child.stdout.take().ok_or("a role starts with its stdout")?;
        let flags = rustix::fs::fcntl_getfl(&out)?;
        rustix::fs::fcntl_setfl(&out, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self {
            out,
            buf: Vec::new(),
            ended: false,
        })
    }

    /// Read what the role has written so far.
    fn fill(&mut self) -> Result<(), Box<dyn Error>> {
        let mut chunk = [0_u8; 4096];
        while !self.ended {
            match self.out.read(&mut chunk) {
                Ok(0) => self.ended = true,
                Ok(n) => self
                    .buf
                    .extend_from_slice(chunk.get(..n).ok_or("a read past its buffer")?),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    lgwks_std::trace::debug!(%error, "a pipe read: returning an error to the caller");
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    /// What the role said as its next line, or `None` while it has not said one.
    fn line(&mut self) -> Result<Option<String>, Box<dyn Error>> {
        self.fill()?;
        loop {
            let Some(end) = self.buf.iter().position(|&byte| byte == b'\n') else {
                return Ok(None);
            };
            let taken: Vec<u8> = self.buf.drain(..=end).collect();
            let text = String::from_utf8_lossy(&taken);
            if let Some((_, said)) = text.trim_end().split_once(SAYS) {
                return Ok(Some(said.to_owned()));
            }
        }
    }
}

/// An owner process the parent drives one command at a time, and what the
/// parent's model says it holds.
pub(crate) struct Owner {
    /// The process.
    pub(crate) child: Child,
    /// Its pid.
    pub(crate) pid: i32,
    /// Its commands.
    input: ChildStdin,
    /// What it says.
    says: Pipe,
    /// The name of its marks.
    pub(crate) tag: String,
    /// Its lifeline's pid, from its last hold.
    pub(crate) lifeline: i32,
    /// The marks it holds now, in the order taken.
    pub(crate) held: Vec<usize>,
    /// The marks it took and let go of.
    pub(crate) dropped: Vec<usize>,
}

impl Owner {
    /// Start an owner running `entry` on the ledger `leases` under `umask`,
    /// and wait for it to be ready.
    pub(crate) fn start(
        case: &Case,
        entry: &str,
        tag: &str,
        place: (&Path, Option<&str>),
    ) -> Result<Self, Box<dyn Error>> {
        let mut child = start_role(case, entry, "owner", tag, place)?;
        let input = child.stdin.take().ok_or("an owner starts with its stdin")?;
        let says = Pipe::of(&mut child)?;
        let pid = i32::try_from(child.id())?;
        let mut owner = Self {
            child,
            pid,
            input,
            says,
            tag: tag.to_owned(),
            lifeline: 0,
            held: Vec::new(),
            dropped: Vec::new(),
        };
        let first = owner.hear()?;
        if first != "ready" {
            lgwks_std::trace::debug!(tag, "Owner::start: returning an error to the caller");
            return Err(format!("{tag}: said {first:?} before it was ready").into());
        }
        Ok(owner)
    }

    /// One command to the owner.
    pub(crate) fn send(&mut self, command: &str) -> TestResult {
        writeln!(self.input, "{command}")?;
        self.input.flush()?;
        Ok(())
    }

    /// The owner's next line, or a refusal that it hung or ended.
    pub(crate) fn hear(&mut self) -> Result<String, Box<dyn Error>> {
        let says = &mut self.says;
        let heard = poll_within(HEARD, || {
            let line = says.line()?;
            if line.is_none() && says.ended {
                lgwks_std::trace::debug!("Owner::hear: returning an error to the caller");
                return Err("its stdout closed".into());
            }
            Ok(line)
        });
        match heard {
            Ok(Some(said)) => Ok(said),
            Ok(None) => Err(format!("{}: no reply within the probe budget", self.tag).into()),
            Err(error) => Err(format!("{}: no reply: {error}", self.tag).into()),
        }
    }

    /// Take `said` as the answer to a `hold`: the model of what it holds, or
    /// the problem it names.
    pub(crate) fn took(&mut self, said: &str) -> Option<String> {
        let mut words = said.split_whitespace();
        let (Some("held"), Some(index), Some(line)) = (words.next(), words.next(), words.next())
        else {
            return Some(format!("{}: a hold was answered {said:?}", self.tag));
        };
        let parsed = index.parse().ok().zip(
            line.strip_prefix("lifeline=")
                .and_then(|pid| pid.parse().ok()),
        );
        let Some((index, lifeline)) = parsed else {
            return Some(format!("{}: a hold was answered {said:?}", self.tag));
        };
        self.lifeline = lifeline;
        self.held.push(index);
        None
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Err(error) = self.child.kill() {
            lgwks_std::trace::debug!(%error, "an owner could not be killed");
        }
        if let Err(error) = self.child.wait() {
            lgwks_std::trace::debug!(%error, "an owner could not be waited for");
        }
    }
}

/// What a sweeper process said and did.
pub(crate) struct Swept {
    /// What it said.
    pub(crate) said: String,
    /// Its pid, the start of its record's name.
    pub(crate) pid: u32,
    /// Whether it exited with status 0.
    pub(crate) ok: bool,
}

impl Swept {
    /// Whether the sweeper took its hold and ended well.
    pub(crate) fn held(&self) -> bool {
        self.said == "held" && self.ok
    }
}

/// Run one sweeper of `entry` in `leases`, waiting for it within the probe
/// budget. It is a process whose first hold sweeps the ledger.
pub(crate) fn run_sweeper(
    case: &Case,
    entry: &str,
    tag: &str,
    leases: &Path,
) -> Result<Swept, Box<dyn Error>> {
    let mut child = start_role(case, entry, "sweeper", tag, (leases, None))?;
    // A sweeper never reads its stdin; the pipe stays open until it has ended.
    let _stdin = child.stdin.take();
    let mut pipe = Pipe::of(&mut child)?;
    let pid = child.id();
    let mut said = Vec::new();
    let ended = poll_within(HEARD, || {
        while let Some(line) = pipe.line()? {
            said.push(line);
        }
        Ok(pipe.ended.then_some(()))
    });
    let finished = matches!(ended, Ok(Some(())));
    if !finished {
        child.kill()?;
    }
    let status = child.wait()?;
    ended?;
    if !finished {
        lgwks_std::trace::debug!(tag, "a sweeper: returning an error to the caller");
        return Err(format!("{tag}: a sweep did not end").into());
    }
    Ok(Swept {
        said: said.join("\n"),
        pid,
        ok: status.success(),
    })
}

/// The names in `dir`, as bytes, sorted.
pub(crate) fn names_in(dir: &Path) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        names.push(entry?.file_name().as_bytes().to_vec());
    }
    names.sort();
    Ok(names)
}

/// The names in `dir`, for a message.
pub(crate) fn shown_in(dir: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(names_in(dir)?
        .iter()
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// Whether every record in `leases` is unlocked: its owner and lifeline gone.
fn all_unlocked(leases: &Path) -> Result<bool, Box<dyn Error>> {
    for entry in fs::read_dir(leases)? {
        let path = entry?.path();
        // A record's second name holds the same lock after a lifeline removes
        // the first (#1385), so every name a sweep reads is tried.
        let ledger_name = path.extension().is_some_and(|suffix| {
            suffix == OsStr::new("lease") || suffix == OsStr::new("lease-staged")
        });
        if !ledger_name {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        if file.try_lock().is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Wait until every record in `leases` can be locked through each of its
/// names, so no owner or lifeline of it lives.
pub(crate) fn wait_unlocked(leases: &Path) -> Result<bool, Box<dyn Error>> {
    let freed = poll_within(POLL, || Ok(all_unlocked(leases)?.then_some(())))?;
    Ok(freed.is_some())
}

/// Wait until no name in `leases` begins with `pid`: the record a sweeper's
/// lifeline removes once the sweeper has ended.
pub(crate) fn wait_record_gone(leases: &Path, pid: u32) -> Result<bool, Box<dyn Error>> {
    let prefix = format!("{pid}-");
    let gone = poll_within(POLL, || {
        let left = names_in(leases)?
            .iter()
            .any(|name| name.starts_with(prefix.as_bytes()));
        Ok((!left).then_some(()))
    })?;
    Ok(gone.is_some())
}

/// Whether every pid in `pids` stops within the budget.
pub(crate) fn all_stop(pids: &[i32]) -> Result<bool, Box<dyn Error>> {
    let stopped = poll_within(POLL >> 4, || {
        Ok(running_processes(pids)?.is_empty().then_some(()))
    })?;
    Ok(stopped.is_some())
}

/// A file planted in `dir` as `name`, with `text`, private to this user.
pub(crate) fn plant(dir: &Path, name: &OsStr, text: &str) -> Result<PathBuf, Box<dyn Error>> {
    let path = dir.join(name);
    fs::write(&path, text)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(path)
}

/// A line that, read as a lease, makes the mark `pwned-<n>` in `case`'s marks.
pub(crate) fn trap_line(case: &Case, n: usize) -> String {
    format!("+ 1 r /bin/mkdir,{}/pwned-{n}\n", case.marks().display())
}
