//! The bounds an app's effects run under ([`pool`](super::pool)).

use std::time::Duration;

use crate::cell::MAX_EFFECTS_PER_APPLY;

/// The most threads one pool starts.
const MAX_THREADS: usize = 256;

/// The most commands one host may hold, queued and running. As many again may wait
/// behind other effects.
const MAX_WAITING: usize = 65_536;

/// The bounds commands and other effects run under, each kind on a pool of its own.
///
/// The defaults (32 threads, 1,024 held, 256 per tenant, 30 s) are estimates sized
/// to a group commit of a few milliseconds; measure your own service and set these.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
///
/// use lgwks_runtime::app::CommandLimits;
///
/// let limits = CommandLimits::new(8, 64, 16, Duration::from_secs(5));
/// assert_eq!(limits.deadline(), Duration::from_secs(5));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandLimits {
    /// Threads of one pool.
    pub(super) threads: usize,
    /// Commands, or other effects, one host has out.
    pub(super) waiting: usize,
    /// Commands, or other effects, one tenant has out.
    pub(super) per_tenant: usize,
    /// How long a request may be held, and a command may queue.
    deadline: Duration,
}

impl CommandLimits {
    /// `threads` running commands, `waiting` held by the host and `per_tenant` by one
    /// tenant, each at least one and at most 256 threads and 65,536 held. A request
    /// held past `deadline` is answered `504`, and a command queued past it is not run.
    ///
    /// The other effects have a pool with the same three bounds and no deadline. There
    /// a tenant has one thread at most, so `threads` is how many tenants' effects run
    /// at once, and both ceilings are at least 8, the most effects one message has.
    /// Commands that wait for the effects in front of them are counted apart
    /// from both, up to `waiting` and `per_tenant` again.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::app::CommandLimits;
    ///
    /// // A zero never means "no threads": each bound is at least one.
    /// let least = CommandLimits::new(0, 0, 0, Duration::ZERO);
    /// assert_eq!(least, CommandLimits::new(1, 1, 1, Duration::ZERO));
    /// ```
    #[must_use]
    pub fn new(threads: usize, waiting: usize, per_tenant: usize, deadline: Duration) -> Self {
        let held = waiting.clamp(1, MAX_WAITING);
        Self {
            threads: threads.clamp(1, MAX_THREADS),
            waiting: held,
            per_tenant: per_tenant.clamp(1, held),
            deadline,
        }
    }

    /// These bounds for the effects that are not commands. Each ceiling holds one whole
    /// message, or a host with nothing out would refuse part of what one handler returns.
    pub(super) fn for_effects(self) -> Self {
        Self {
            waiting: self.waiting.max(MAX_EFFECTS_PER_APPLY),
            per_tenant: self.per_tenant.max(MAX_EFFECTS_PER_APPLY),
            ..self
        }
    }

    /// How long a request may be held, and a command may queue.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use lgwks_runtime::app::CommandLimits;
    ///
    /// assert_eq!(CommandLimits::default().deadline(), Duration::from_secs(30));
    /// ```
    #[must_use]
    pub const fn deadline(&self) -> Duration {
        self.deadline
    }
}

impl Default for CommandLimits {
    fn default() -> Self {
        Self::new(32, 1_024, 256, Duration::from_secs(30))
    }
}
