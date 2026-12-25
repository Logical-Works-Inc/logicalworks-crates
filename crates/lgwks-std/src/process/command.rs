//! The one way to start a process (#1164, ADR 0092): `std`'s builder, with
//! every start owned.
//!
//! A raw `std::process::Command` starts a child that nothing owns once the
//! caller stops running. A SIGKILL of the caller, an OOM kill or a test
//! timeout leaves the child and everything it started alive, and the tests of
//! two consumers held a 24 GB Mac for hours that way (#1160). [`Command`] is the
//! same builder with one difference at the start: on Unix the child leads a
//! process group of its own, and the group is held on this process's lifeline
//! before [`Command::spawn`] returns. Then:
//!
//! - when the child's leader ends, its group is killed before the leader is
//!   reaped, so nothing it put in the background outlives it, and the group id
//!   cannot be reissued to a stranger while it is signalled;
//! - a [`Child`] dropped before its leader ended kills the group and reaps it;
//! - when this process ends by any path, SIGKILL included, the lifeline kills
//!   every group still held (ADR 0087), and the ledger answers for a lifeline
//!   killed first (ADR 0090).
//!
//! Bounds, stated: a child that calls `setsid` or `setpgid` leaves its group and
//! is not held, and the census names it (ADR 0082); between the fork and the
//! hold's write, about 100 µs, a SIGKILL of this process leaves the child. Off
//! Unix there is no lifeline: a dropped child's tree is stopped, and a killed
//! caller's is not. On Windows `Command::spawn_in_job` closes that gap: the
//! child is in a job object from its creation (ADR 0130).
//! `Command::spawn_in_sandbox` starts it confined as well (ADR 0131).

use std::ffi::OsStr;
use std::io;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{ExitStatus, Output, Stdio};

/// The started child and how it ends.
mod child;

#[cfg(windows)]
use super::job_limits::JobLimits;
#[cfg(windows)]
use super::windows::{JobChild, LaunchError, Sandbox};
pub use child::Child;
#[cfg(unix)]
use child::trace_error;

/// A process to start, built as `std::process::Command` is, started owned.
///
/// ```no_run
/// # fn main() -> std::io::Result<()> {
/// let listed = lgwks_std::process::Command::new("ls").arg("-l").output()?;
/// assert!(listed.status.success());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Command {
    /// The builder every start configures.
    inner: std::process::Command,
    /// Whether the caller chose each stream: [`Command::output`] captures the
    /// two outputs and closes the input only where the caller chose nothing.
    chosen: [bool; 3],
    /// Whether the child inherits no variable, which `std` does not tell.
    #[cfg(windows)]
    cleared: bool,
    /// What the job of a start in one may use.
    #[cfg(windows)]
    limits: JobLimits,
}

/// The stream a choice is recorded for.
const STDIN: usize = 0;
/// See [`STDIN`].
const STDOUT: usize = 1;
/// See [`STDIN`].
const STDERR: usize = 2;

impl Command {
    /// A command that runs `program`, found as `std` finds it.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("git");
    /// command.arg("status");
    /// ```
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        Self {
            inner: std::process::Command::new(program),
            chosen: [false; 3],
            #[cfg(windows)]
            cleared: false,
            #[cfg(windows)]
            limits: JobLimits::default(),
        }
    }

    /// Add one argument.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("echo");
    /// command.arg("hello");
    /// ```
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.inner.arg(arg);
        self
    }

    /// Add each argument in order.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("git");
    /// command.args(["status", "--short"]);
    /// ```
    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.inner.args(args);
        self
    }

    /// Set one variable for the child.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("env");
    /// command.env("LANG", "C");
    /// ```
    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.inner.env(key, value);
        self
    }

    /// Set each variable for the child.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("env");
    /// command.envs([("LANG", "C"), ("TZ", "UTC0")]);
    /// ```
    pub fn envs<I, K, V>(&mut self, vars: I) -> &mut Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        self.inner.envs(vars);
        self
    }

    /// Keep one variable from the child.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("env");
    /// command.env_remove("HOME");
    /// ```
    pub fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.inner.env_remove(key);
        self
    }

    /// Start the child with no inherited variable.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("/usr/bin/env");
    /// command.env_clear().env("PATH", "/usr/bin");
    /// ```
    pub fn env_clear(&mut self) -> &mut Self {
        self.inner.env_clear();
        #[cfg(windows)]
        {
            self.cleared = true;
        }
        self
    }

    /// Run the child in `dir`.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("ls");
    /// command.current_dir("/tmp");
    /// ```
    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.inner.current_dir(dir);
        self
    }

    /// What the child and everything it starts may use, for a start by
    /// [`Command::spawn_in_job`] or [`Command::spawn_in_sandbox`]. A second call
    /// replaces every limit of the first.
    ///
    /// The limits are set on the job before the child is made. One that is zero or
    /// that Windows cannot hold is refused then, and where Windows refuses one,
    /// nothing starts. [`JobLimits`] says what each does.
    ///
    /// Any other start has no job to hold them, so with a limit set
    /// [`Command::spawn`], [`Command::output`] and [`Command::status`] refuse.
    ///
    /// ```no_run
    /// use lgwks_std::process::{Command, JobLimits};
    /// let mut limits = JobLimits::default();
    /// limits.active_processes = Some(16);
    /// let mut command = Command::new(r"C:\Windows\System32\whoami.exe");
    /// command.job_limits(limits);
    /// ```
    #[cfg(windows)]
    pub fn job_limits(&mut self, limits: JobLimits) -> &mut Self {
        self.limits = limits;
        self
    }

    /// The child's standard input.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("cat");
    /// command.stdin(std::process::Stdio::piped());
    /// ```
    pub fn stdin(&mut self, stream: impl Into<Stdio>) -> &mut Self {
        self.inner.stdin(stream);
        self.mark(STDIN)
    }

    /// The child's standard output.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("ls");
    /// command.stdout(std::process::Stdio::null());
    /// ```
    pub fn stdout(&mut self, stream: impl Into<Stdio>) -> &mut Self {
        self.inner.stdout(stream);
        self.mark(STDOUT)
    }

    /// The child's standard error.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("ls");
    /// command.stderr(std::process::Stdio::null());
    /// ```
    pub fn stderr(&mut self, stream: impl Into<Stdio>) -> &mut Self {
        self.inner.stderr(stream);
        self.mark(STDERR)
    }

    /// Record that the caller chose stream `which`.
    fn mark(&mut self, which: usize) -> &mut Self {
        if let Some(slot) = self.chosen.get_mut(which) {
            *slot = true;
        }
        self
    }

    /// Whether the caller chose stream `which`.
    fn is_chosen(&self, which: usize) -> bool {
        matches!(self.chosen.get(which), Some(true))
    }

    /// The name the child sees as `argv[0]`.
    ///
    /// ```no_run
    /// let mut command = lgwks_std::process::Command::new("/bin/sh");
    /// command.arg0("my-worker");
    /// ```
    #[cfg(unix)]
    pub fn arg0(&mut self, name: impl AsRef<OsStr>) -> &mut Self {
        self.inner.arg0(name);
        self
    }

    /// Replace this process with the command. Nothing is started beside this
    /// process, so nothing is held; it returns only the error that stopped it.
    ///
    /// ```no_run
    /// let error = lgwks_std::process::Command::new("sleep").arg("1").exec();
    /// eprintln!("exec failed: {error}");
    /// ```
    #[cfg(unix)]
    pub fn exec(&mut self) -> io::Error {
        self.inner.exec()
    }

    /// Start the child, owned: on Unix it leads its own group, held on this
    /// process's lifeline before this returns.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let mut child = lgwks_std::process::Command::new("sleep").arg("1").spawn()?;
    /// let status = child.wait()?;
    /// assert!(status.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The start's error, or the hold's: a child that could not be held is
    /// killed and reaped, never returned unowned.
    pub fn spawn(&mut self) -> io::Result<Child> {
        self.inherit_unchosen();
        self.start()
    }

    /// Start the child in a job object of its own, a member from its creation, so
    /// it and everything it starts die with the returned [`JobChild`] and with
    /// this process, however this process dies.
    ///
    /// All three streams are pipes, and the child inherits no other handle. It
    /// opens no window. The program is the full path of a program file, with its
    /// extension: no search path is read, and a batch file is refused.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child = lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe")
    ///     .arg("/user")
    ///     .spawn_in_job()?;
    /// assert!(child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// One limit is left. This crate starts one process at a time, but a start
    /// made at the same instant by anyone else, as through `std` or by the
    /// supervisor of `lgwks_runtime`, can inherit an end of these pipes, and
    /// end-of-file then waits for that process too.
    ///
    /// # Errors
    ///
    /// [`LaunchError`]: what the caller named is refused before anything starts,
    /// a chosen stream and a limit that cannot be set included, and a process that Windows made outside its job
    /// is stopped before it runs.
    #[cfg(windows)]
    pub fn spawn_in_job(&mut self) -> Result<JobChild, LaunchError> {
        self.leave_streams()?;
        super::windows::spawn(&self.inner, self.cleared, &self.limits)
    }

    /// Start the child in `sandbox` and in a job object of its own, so it reaches
    /// what the sandbox's policy grants and what Windows opens to every sandbox (see
    /// [`SandboxPolicy`](crate::process::SandboxPolicy)), and dies as one started by
    /// [`Command::spawn_in_job`] does. It has the same three pipes and the same
    /// rules for the program.
    ///
    /// Before its first instruction the kernel is asked whether the child is in
    /// its job and whether it is confined. If either is not so, it is stopped and
    /// this is an error. Nothing is ever started unconfined instead.
    ///
    /// The child's environment is only what the caller sets: without
    /// [`Command::env_clear`] the start is refused, and so it is without
    /// `SystemRoot`. This start sets `TEMP`, `TMP` and `LOCALAPPDATA` to
    /// [`Sandbox::scratch`], whatever the caller set.
    ///
    /// Without [`Command::current_dir`] the child starts in the policy's tree, and
    /// not where this process is.
    ///
    /// **This process opens the program**, with its own rights and outside the
    /// sandbox. So the policy does not decide which program may be named here: a
    /// caller that takes the name from someone else has to judge it. Whether a
    /// program runs from a folder that the policy does not let it read was not
    /// measured.
    ///
    /// **`TEMP` and `TMP` have to be set again inside.** Windows changes all three
    /// variables on the way, to a package folder below `LOCALAPPDATA`, and the
    /// folder it names in `TEMP` does not exist (measured, larry's ADR 0272). A
    /// command that needs a temporary folder is started through a shell that first
    /// sets both to [`Sandbox::scratch`], as below.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use lgwks_std::process::{Command, Sandbox, SandboxPolicy};
    /// let mut policy = SandboxPolicy::for_tree(r"C:\work\t1\tree", r"C:\work\t1\scratch");
    /// policy.read_only(r"C:\Windows");
    /// let sandbox = Sandbox::new(&policy)?;
    /// let scratch = sandbox.scratch().display();
    /// let child = Command::new(r"C:\Windows\System32\cmd.exe")
    ///     .args(["/d", "/c", &format!("set TEMP={scratch}&& set TMP={scratch}&& ver")])
    ///     .env_clear()
    ///     .env("SystemRoot", r"C:\Windows")
    ///     .current_dir(r"C:\work\t1\tree")
    ///     .spawn_in_sandbox(&sandbox)?;
    /// assert!(child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The limit on other starts at the same instant is that of
    /// [`Command::spawn_in_job`].
    ///
    /// # Errors
    ///
    /// [`LaunchError`], as for [`Command::spawn_in_job`], and
    /// [`LaunchError::NotConfined`] for a process that Windows made outside the
    /// sandbox, which is stopped before it runs.
    #[cfg(windows)]
    pub fn spawn_in_sandbox(&mut self, sandbox: &Sandbox) -> Result<JobChild, LaunchError> {
        self.leave_streams()?;
        super::windows::spawn_confined(&self.inner, self.cleared, &self.limits, sandbox)
    }

    /// Refuse a chosen stream: a start in a job pipes all three.
    #[cfg(windows)]
    fn leave_streams(&self) -> Result<(), LaunchError> {
        if self.chosen.contains(&true) {
            let refusal = LaunchError::StreamChosen;
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = %refusal, "leave_streams: returning an error to the caller");
            return Err(refusal);
        }
        Ok(())
    }

    /// Run the child to its end and return its status and both outputs. The
    /// outputs are captured and the input is closed, unless the caller chose
    /// them.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let said = lgwks_std::process::Command::new("echo").arg("hi").output()?;
    /// assert_eq!(said.stdout, b"hi\n");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The start's, the hold's, a read's or the wait's error.
    pub fn output(&mut self) -> io::Result<Output> {
        if !self.is_chosen(STDIN) {
            self.inner.stdin(Stdio::null());
        }
        if !self.is_chosen(STDOUT) {
            self.inner.stdout(Stdio::piped());
        }
        if !self.is_chosen(STDERR) {
            self.inner.stderr(Stdio::piped());
        }
        self.start()?.wait_with_output()
    }

    /// Run the child to its end with the streams it inherits, and return its
    /// status.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let status = lgwks_std::process::Command::new("true").status()?;
    /// assert!(status.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The start's, the hold's or the wait's error.
    pub fn status(&mut self) -> io::Result<ExitStatus> {
        self.inherit_unchosen();
        self.start()?.wait()
    }

    /// Each stream the caller left alone is inherited, said on every start, so
    /// an earlier [`Command::output`] never changes a later start.
    fn inherit_unchosen(&mut self) {
        if !self.is_chosen(STDIN) {
            self.inner.stdin(Stdio::inherit());
        }
        if !self.is_chosen(STDOUT) {
            self.inner.stdout(Stdio::inherit());
        }
        if !self.is_chosen(STDERR) {
            self.inner.stderr(Stdio::inherit());
        }
    }

    /// Start the child in a group of its own and hold the group.
    #[cfg(unix)]
    fn start(&mut self) -> io::Result<Child> {
        let mut inner = self.inner.process_group(0).spawn()?;
        let held = i32::try_from(inner.id())
            .map_err(io::Error::other)
            .and_then(|pgid| super::hold_group(pgid).map(|hold| (pgid, hold)));
        match held {
            Ok((pgid, hold)) => Ok(Child::owned(inner, pgid, Some(hold))),
            Err(error) => {
                if let Err(unkilled) = inner.kill() {
                    trace_error(&unkilled, "a child that could not be held refused its kill");
                }
                if let Err(unreaped) = inner.wait() {
                    trace_error(&unreaped, "a child that could not be held was not reaped");
                }
                trace_error(&error, "spawn: a child that could not be held was stopped");
                Err(error)
            }
        }
    }

    /// Start the child; off Unix a group is its tree.
    #[cfg(not(unix))]
    fn start(&mut self) -> io::Result<Child> {
        #[cfg(windows)]
        if !self.limits.is_empty() {
            let refusal = io::Error::new(
                io::ErrorKind::InvalidInput,
                "job limits hold only in a job: start by spawn_in_job or spawn_in_sandbox",
            );
            #[cfg(feature = "trace")]
            crate::trace::debug!(error = %refusal, "start: returning an error to the caller");
            return Err(refusal);
        }
        let inner = {
            // `std` hands the child every inheritable handle of this process.
            #[cfg(windows)]
            let _alone = super::windows::one_start_at_a_time();
            self.inner.spawn()?
        };
        let root = i32::try_from(inner.id()).map_err(io::Error::other)?;
        Ok(Child::owned(inner, root, None))
    }
}
