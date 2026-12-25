//! What a job on Windows may use, judged and encoded before anything starts
//! (larry#1068, ADR 0130).
//!
//! Pure, so every host's tests judge it; `windows` hands the answer to Windows.

use std::num::{NonZeroU32, NonZeroU128};
use std::time::Duration;

#[cfg(test)]
mod tests;

/// `JOB_OBJECT_LIMIT_PROCESS_TIME`.
const PROCESS_TIME: u32 = 0x2;
/// `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`.
const ACTIVE_PROCESS: u32 = 0x8;
/// `JOB_OBJECT_LIMIT_PROCESS_MEMORY`.
const PROCESS_MEMORY: u32 = 0x100;
/// `JOB_OBJECT_LIMIT_JOB_MEMORY`.
const JOB_MEMORY: u32 = 0x200;
/// The page of every Windows this crate is built for. Windows counts memory in
/// pages, so a smaller limit would be one of none.
const PAGE: u64 = 4096;
/// The nanoseconds in one unit of a Windows time.
const TICK: u128 = 100;

/// What the processes of a job may use together, and each of them alone. A limit
/// left at `None` is not set.
///
/// The memory is what a process commits, in RAM or in the page file. An allocation
/// past a limit fails in the process that asks, which goes on. A start past
/// `active_processes` fails in the process that tries. A process past
/// `process_user_time` is ended by Windows, which looks from time to time and so
/// ends it later than the limit says.
///
/// `active_processes` counts everything in the job. Whether that includes the host
/// that Windows starts beside a console program is not documented, so leave room
/// for one more.
///
/// ```no_run
/// # fn main() -> std::io::Result<()> {
/// use std::time::Duration;
/// use lgwks_std::process::{Command, JobLimits};
/// let mut limits = JobLimits::default();
/// limits.job_memory = Some(2 << 30);
/// limits.active_processes = Some(64);
/// limits.process_user_time = Some(Duration::from_secs(600));
/// let child = Command::new(r"C:\Windows\System32\whoami.exe")
///     .job_limits(limits)
///     .spawn_in_job()?;
/// assert!(child.wait()?.success());
/// # Ok(())
/// # }
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default)]
pub struct JobLimits {
    /// The bytes that all processes of the job may commit together.
    pub job_memory: Option<u64>,
    /// The bytes that each process of the job may commit.
    pub process_memory: Option<u64>,
    /// How many processes the job may hold at once.
    pub active_processes: Option<u32>,
    /// The time that each process may run its own code, the kernel's not counted.
    /// A fraction of 100 ns is rounded up.
    pub process_user_time: Option<Duration>,
}

/// The same as Windows takes it. The default is no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Encoded {
    /// The `JOB_OBJECT_LIMIT_*` flags of the limits that are set.
    pub(super) flags: u32,
    /// `JobMemoryLimit`.
    pub(super) job_memory: usize,
    /// `ProcessMemoryLimit`.
    pub(super) process_memory: usize,
    /// `ActiveProcessLimit`.
    pub(super) active_processes: u32,
    /// `PerProcessUserTimeLimit`, in units of 100 ns.
    pub(super) process_user_time: i64,
}

impl JobLimits {
    /// Whether no limit is set.
    pub(super) fn is_empty(&self) -> bool {
        self.job_memory.is_none()
            && self.process_memory.is_none()
            && self.active_processes.is_none()
            && self.process_user_time.is_none()
    }

    /// These limits as Windows takes them, or what is wrong with one.
    pub(super) fn encoded(&self) -> Result<Encoded, &'static str> {
        let mut made = Encoded::default();
        if let Some(bytes) = self.job_memory {
            made.flags |= JOB_MEMORY;
            made.job_memory = memory(bytes)?;
        }
        if let Some(bytes) = self.process_memory {
            made.flags |= PROCESS_MEMORY;
            made.process_memory = memory(bytes)?;
        }
        if let Some(count) = self.active_processes {
            let count = NonZeroU32::new(count).ok_or("a limit of no process lets nothing run")?;
            made.flags |= ACTIVE_PROCESS;
            made.active_processes = count.get();
        }
        if let Some(time) = self.process_user_time {
            let ticks = NonZeroU128::new(time.as_nanos().div_ceil(TICK))
                .ok_or("a limit of no time lets nothing run")?;
            made.flags |= PROCESS_TIME;
            made.process_user_time = i64::try_from(ticks.get())
                .ok()
                .ok_or("a time limit is longer than Windows can hold")?;
        }
        Ok(made)
    }
}

/// `bytes` as a memory limit.
fn memory(bytes: u64) -> Result<usize, &'static str> {
    let bytes = Some(bytes)
        .filter(|&bytes| bytes >= PAGE)
        .ok_or("a memory limit is smaller than one page, 4096 bytes")?;
    usize::try_from(bytes)
        .ok()
        .ok_or("a memory limit is wider than an address here")
}
