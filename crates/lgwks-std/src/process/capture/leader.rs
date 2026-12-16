//! The adoption sweep's read of a subreaper's own child list (#1253).
//!
//! An orphan re-parents to its subreaper's first live thread
//! (`find_new_reaper` into `find_alive_thread`, `kernel/exit.c`), and a thread
//! group's list starts at its leader. So while the leader lives, every adoptee
//! is in `/proc/<pid>/task/<pid>/children`, and one read finds them whatever
//! the number of threads, where a scan per thread costs a read per thread on
//! every lane start, and past [`MAX_CAPTURED_THREADS`](super::MAX_CAPTURED_THREADS) it
//! refused, so the sweep reaped nothing. A child that another thread forked
//! itself is listed under that thread and is not an adoptee; its owner holds
//! its pid. Only when the leader's list cannot be read is every thread
//! scanned, under the bound, so a read that failed never reads as "nothing
//! adopted".

use std::io;
use std::path::Path;

use super::table::{push_children, read_children_with};

/// The children of `pid` that the adoption sweep reaps from, sorted: the
/// leader thread's list under the proc tree at `proc_root`, read through
/// `read`, or, when that read fails, every thread's list read through
/// [`read_children_with`] under `max_threads`.
///
/// # Errors
///
/// The fallback scan's own error: `NotFound` for a process that is gone, or
/// a list it could not read whole. Never a short list.
pub(in crate::process) fn adoptees_under(
    proc_root: &Path,
    pid: i32,
    max_threads: usize,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
) -> io::Result<Vec<i32>> {
    let own = pid.to_string();
    let leader = proc_root
        .join(&own)
        .join("task")
        .join(&own)
        .join("children");
    let mut children = match read(&leader) {
        Ok(text) => {
            let mut found = Vec::new();
            push_children(&text, pid, &mut found);
            found
        }
        Err(error) => {
            #[cfg(feature = "trace")]
            crate::trace::debug!(
                error = %error,
                pid,
                "adoption sweep: the leader's child list could not be read; every thread is scanned"
            );
            #[cfg(not(feature = "trace"))]
            drop(error);
            read_children_with(proc_root, pid, max_threads, read)?
        }
    };
    children.sort_unstable();
    Ok(children)
}

/// [`adoptees_under`] on the live `/proc`, held to the capture's thread
/// bound on the fallback scan.
///
/// # Errors
///
/// As [`adoptees_under`].
#[cfg(target_os = "linux")]
pub(in crate::process) fn read_proc_adoptees(pid: i32) -> io::Result<Vec<i32>> {
    adoptees_under(
        Path::new("/proc"),
        pid,
        super::MAX_CAPTURED_THREADS,
        &mut |path: &Path| std::fs::read_to_string(path),
    )
}

#[cfg(test)]
mod sim_leader;
