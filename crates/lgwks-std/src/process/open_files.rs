//! The descriptor limit a server raises before it sizes its connection cap
//! (ADR 0111, #1199).
//!
//! A process starts with the soft `RLIMIT_NOFILE` its parent left it, often
//! 256 on macOS and 1,024 on Linux: a 10,000-connection edge runs out of
//! descriptors long before its cap. [`raise_open_files`] lifts the soft limit
//! to the hard one. macOS refuses a value above `kern.maxfilesperproc` with
//! `EINVAL` even under the hard limit, so each refusal halves the distance to
//! the soft limit, at most [`MAX_STEPS`] times.

/// The most values the raise asks the kernel for.
pub(super) const MAX_STEPS: u32 = 20;

/// The target when the hard limit is unlimited: far past any edge's cap plus
/// its reserve, and a value every kernel's table can hold.
pub(super) const TARGET_WHEN_UNLIMITED: u64 = 1 << 20;

/// Why the kernel refused one candidate limit.
#[derive(Debug)]
pub(super) enum Refusal {
    /// Above a per-process ceiling (`EINVAL`): a lower value may pass.
    TooHigh,
    /// Any other refusal: the caller sees it, and nothing is retried.
    Other(std::io::Error),
}

/// Raise this process's soft open-file limit toward its hard limit, and
/// return the soft limit in force afterwards.
///
/// Idempotent: a second call settles where the first did. It never lowers the
/// limit. A server sizes its connection cap from the answer, less the
/// descriptors it keeps in reserve.
///
/// # Errors
///
/// The `getrlimit` or `setrlimit` refusal, other than the `EINVAL` a
/// per-process ceiling answers, which steps the value down instead.
///
/// # Examples
///
/// ```
/// # fn main() -> std::io::Result<()> {
/// let limit = lgwks_std::process::raise_open_files()?;
/// // The cap an edge serves under keeps 256 descriptors in reserve.
/// let cap = limit.saturating_sub(256).min(10_000);
/// assert!(cap <= 10_000);
/// # Ok(())
/// # }
/// ```
pub fn raise_open_files() -> std::io::Result<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let now = getrlimit(Resource::Nofile);
    let Some(soft) = now.current else {
        // Already unlimited: there is nothing to raise.
        return Ok(u64::MAX);
    };
    let hard = now.maximum;
    settle(soft, hard, |candidate| {
        let limit = Rlimit {
            current: Some(candidate),
            maximum: hard,
        };
        match setrlimit(Resource::Nofile, limit) {
            Ok(()) => Ok(()),
            Err(rustix::io::Errno::INVAL) => Err(Refusal::TooHigh),
            Err(errno) => Err(Refusal::Other(std::io::Error::from(errno))),
        }
    })
}

/// Ask `set` for the hard limit (or [`TARGET_WHEN_UNLIMITED`]), halving the
/// distance to `soft` after each [`Refusal::TooHigh`], at most [`MAX_STEPS`]
/// times; answer the first value `set` accepts, or `soft` when none was.
pub(super) fn settle(
    soft: u64,
    hard: Option<u64>,
    mut set: impl FnMut(u64) -> Result<(), Refusal>,
) -> std::io::Result<u64> {
    let target = match hard {
        Some(limit) => limit,
        None => TARGET_WHEN_UNLIMITED,
    };
    let mut gap = target.saturating_sub(soft);
    for _ in 0..MAX_STEPS {
        if gap == 0 {
            break;
        }
        let candidate = soft.saturating_add(gap);
        match set(candidate) {
            Ok(()) => return Ok(candidate),
            Err(Refusal::TooHigh) => gap /= 2,
            Err(Refusal::Other(error)) => {
                #[cfg(feature = "trace")]
                crate::trace::debug!(%error, candidate, "raise_open_files: setrlimit refused");
                return Err(error);
            }
        }
    }
    Ok(soft)
}

#[cfg(test)]
#[path = "sim_open_files.rs"]
mod sim_open_files;
