//! The started child as its caller holds it, and the two starts that make one: in a
//! job alone, and in a sandbox as well.
//!
//! They are two functions and not one with an optional sandbox, so that no start is
//! unconfined because a value was left out on the way.

use std::io::{self, PipeReader, PipeWriter};
use std::os::windows::io::OwnedHandle;
use std::process::ExitStatus;

use super::super::sandbox::Sandbox;
use super::{Contained, INFINITE, LaunchError, NATIVE, StartText, step};
use crate::process::{DescendantSet, JobLimits};

/// A process started by [`Command::spawn_in_job`] or
/// [`Command::spawn_in_sandbox`], and the job that owns it and everything it
/// starts.
///
/// The job lives as long as this value. Dropping it, or this process dying by
/// any path, kills every process in the job, even after the first one ended.
///
/// ```no_run
/// # fn main() -> std::io::Result<()> {
/// use std::io::Read as _;
/// let mut child =
///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
/// let mut said = String::new();
/// if let Some(mut output) = child.take_stdout() {
///     output.read_to_string(&mut said)?;
/// }
/// assert!(child.wait()?.success());
/// # Ok(())
/// # }
/// ```
///
/// [`Command::spawn_in_job`]: crate::process::Command::spawn_in_job
/// [`Command::spawn_in_sandbox`]: crate::process::Command::spawn_in_sandbox
#[derive(Debug)]
pub struct JobChild {
    /// The process and its job.
    process: Contained,
    /// The child's input, when not yet taken.
    stdin: Option<PipeWriter>,
    /// The child's output, when not yet taken.
    stdout: Option<PipeReader>,
    /// The child's error stream, when not yet taken.
    stderr: Option<PipeReader>,
}

impl JobChild {
    /// The id of the process that was started.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.id() > 0);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn id(&self) -> u32 {
        self.process.id
    }

    /// The child's input, taken. The child reads end-of-file once it is dropped.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// if let Some(mut input) = child.take_stdin() {
    ///     input.write_all(b"b\r\na\r\n")?;
    /// }
    /// child.wait()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stdin(&mut self) -> Option<PipeWriter> {
        self.stdin.take()
    }

    /// The child's output, taken. It ends once no process in the job holds it.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.take_stdout().is_some());
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stdout(&mut self) -> Option<PipeReader> {
        self.stdout.take()
    }

    /// The child's error stream, taken. It ends as the output does.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let mut child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.take_stderr().is_some());
    /// # Ok(())
    /// # }
    /// ```
    pub fn take_stderr(&mut self) -> Option<PipeReader> {
        self.stderr.take()
    }

    /// The exit status of the process that was started, and `None` while it
    /// runs. What it started may still run.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// assert!(child.try_wait()?.is_none());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the process cannot be asked.
    pub fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.process.status_within(0)
    }

    /// Wait for the process that was started to end. What it started may still
    /// run.
    ///
    /// Nothing is closed first, unlike in `std`, so that another thread can
    /// [`kill`](Self::kill) meanwhile: a child that reads its input to the end
    /// waits until [`take_stdin`](Self::take_stdin)'s pipe is dropped, and one
    /// that fills a pipe nobody reads waits for a reader.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\whoami.exe").spawn_in_job()?;
    /// assert!(child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the wait fails.
    pub fn wait(&self) -> io::Result<ExitStatus> {
        match self.process.status_within(INFINITE)? {
            Some(status) => Ok(status),
            None => super::super::refused(io::ErrorKind::TimedOut.into(), "WaitForSingleObject"),
        }
    }

    /// Kill every process in the job at once. A job already empty is no error.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// child.kill()?;
    /// assert!(!child.wait()?.success());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the job cannot be terminated.
    pub fn kill(&self) -> io::Result<()> {
        self.process.job.terminate()
    }

    /// Every process now in the job, as the kernel lists them. An ended process
    /// leaves the list, so an empty one says that nothing is left.
    ///
    /// ```no_run
    /// # fn main() -> std::io::Result<()> {
    /// let child =
    ///     lgwks_std::process::Command::new(r"C:\Windows\System32\sort.exe").spawn_in_job()?;
    /// assert!(!child.members()?.is_empty());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The operating system's error when the list cannot be read.
    pub fn members(&self) -> io::Result<DescendantSet> {
        self.process.job.members()
    }
}

/// The three pipe ends of a child, in the order of its streams.
type Ends = [OwnedHandle; 3];

/// Start `command` in a job of its own, which may use no more than `limits`, with
/// three pipes. `cleared` says that it inherits no variable.
pub(in crate::process) fn spawn(
    command: &std::process::Command,
    cleared: bool,
    limits: &JobLimits,
) -> Result<JobChild, LaunchError> {
    let text = StartText::of(command, cleared, None)?.limited(limits)?;
    piped(|ends| Contained::start(&NATIVE, text, ends))
}

/// Start `command` in `sandbox` and in a job of its own, which may use no more than
/// `limits`, with three pipes. `cleared` says that it inherits no variable.
pub(in crate::process) fn spawn_confined(
    command: &std::process::Command,
    cleared: bool,
    limits: &JobLimits,
    sandbox: &Sandbox,
) -> Result<JobChild, LaunchError> {
    let text = StartText::of(command, cleared, Some(sandbox.folders()))?.limited(limits)?;
    let environment = sandbox.environment();
    let api = environment.launches_with();
    piped(|ends| Contained::start_confined(api, text, ends, environment))
}

/// What `start` makes of three new pipes, with this process's ends of them.
fn piped(
    start: impl FnOnce(Ends) -> Result<Contained, LaunchError>,
) -> Result<JobChild, LaunchError> {
    let pipe = || io::pipe().map_err(step("making the process's pipes"));
    let (child_input, stdin) = pipe()?;
    let (stdout, child_output) = pipe()?;
    let (stderr, child_errors) = pipe()?;
    let ends = [
        OwnedHandle::from(child_input),
        OwnedHandle::from(child_output),
        OwnedHandle::from(child_errors),
    ];
    Ok(JobChild {
        process: start(ends)?,
        stdin: Some(stdin),
        stdout: Some(stdout),
        stderr: Some(stderr),
    })
}
