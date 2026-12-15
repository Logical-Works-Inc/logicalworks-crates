//! Frame timings, measured against a clock the caller passes in.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

/// A monotonic clock, in nanoseconds from any fixed origin.
///
/// The window reads time only through this trait, so a simulation drives every
/// frame time from one seed.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::Clock;
/// struct Ticking(std::sync::atomic::AtomicU64);
/// impl Clock for Ticking {
///     fn now_ns(&self) -> u64 {
///         self.0.fetch_add(16_666_667, std::sync::atomic::Ordering::Relaxed)
///     }
/// }
/// assert_eq!(Ticking(0.into()).now_ns(), 0);
/// ```
pub trait Clock: Send + Sync {
    /// Now, in nanoseconds from this clock's origin. It never runs backwards.
    fn now_ns(&self) -> u64;
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now_ns(&self) -> u64 {
        (**self).now_ns()
    }
}

/// The process's monotonic clock, behind [`crate::open`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct SystemClock {
    /// Where this clock reads zero.
    origin: Instant,
}

impl SystemClock {
    /// A clock that reads zero now.
    pub(crate) fn start() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    /// Saturates at `u64::MAX`, 584 years in.
    fn now_ns(&self) -> u64 {
        let elapsed = self.origin.elapsed();
        elapsed
            .as_secs()
            .saturating_mul(1_000_000_000)
            .saturating_add(u64::from(elapsed.subsec_nanos()))
    }
}

/// The gaps between frames, in a ring of [`FrameTimings::MAX_SAMPLES`].
///
/// A full ring sheds its oldest gap and counts it, so a window that runs for
/// hours holds the same memory as one that ran for a second.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::FrameTimings;
/// let mut timings = FrameTimings::new();
/// for frame in 0..4_u64 {
///     timings.record(frame * 16_000_000);
/// }
/// let summary = timings.summary();
/// assert_eq!(summary.frames, 4);
/// assert_eq!(summary.spread.map(|spread| spread.p50_ns), Some(16_000_000));
/// ```
#[derive(Debug, Clone, Default)]
pub struct FrameTimings {
    /// The time of the latest frame.
    last: Option<u64>,
    /// The gaps between consecutive frames, oldest first.
    gaps: VecDeque<u64>,
    /// Frames recorded.
    frames: u64,
    /// Gaps dropped to keep the ring at its bound.
    shed: u64,
    /// Frames whose time was earlier than the frame before.
    clock_faults: u64,
}

impl FrameTimings {
    /// The most gaps held; the next one sheds the oldest.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::FrameTimings;
    /// assert_eq!(FrameTimings::MAX_SAMPLES, 4096);
    /// ```
    pub const MAX_SAMPLES: usize = 4096;

    /// An empty record.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::FrameTimings;
    /// assert_eq!(FrameTimings::new().summary().frames, 0);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a frame that drew at `now_ns`.
    ///
    /// A time earlier than the previous frame's counts a clock fault and adds no
    /// gap; the next gap is measured from this time.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::FrameTimings;
    /// let mut timings = FrameTimings::new();
    /// timings.record(10);
    /// timings.record(4);
    /// assert_eq!(timings.summary().clock_faults, 1);
    /// ```
    pub fn record(&mut self, now_ns: u64) {
        self.frames = self.frames.saturating_add(1);
        let Some(previous) = self.last.replace(now_ns) else {
            return;
        };
        let Some(gap) = now_ns.checked_sub(previous) else {
            self.clock_faults = self.clock_faults.saturating_add(1);
            lgwks_std::trace::warn!(previous, now_ns, "lgwks_gpu: the frame clock ran backwards");
            return;
        };
        if self.gaps.len() >= Self::MAX_SAMPLES {
            self.gaps.pop_front();
            self.shed = self.shed.saturating_add(1);
        }
        self.gaps.push_back(gap);
    }

    /// What was measured so far, from one sort of at most [`Self::MAX_SAMPLES`] gaps.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::FrameTimings;
    /// let mut timings = FrameTimings::new();
    /// timings.record(0);
    /// timings.record(5);
    /// assert_eq!(timings.summary().spread.map(|spread| spread.p99_ns), Some(5));
    /// ```
    #[must_use]
    pub fn summary(&self) -> Timings {
        let mut sorted: Vec<u64> = self.gaps.iter().copied().collect();
        sorted.sort_unstable();
        let rank = |percent: usize| {
            let index = sorted
                .len()
                .saturating_mul(percent)
                .div_ceil(100)
                .saturating_sub(1);
            sorted.get(index).copied()
        };
        let spread = match (rank(50), rank(95), rank(99), sorted.last()) {
            (Some(p50_ns), Some(p95_ns), Some(p99_ns), Some(&max_ns)) => Some(Spread {
                p50_ns,
                p95_ns,
                p99_ns,
                max_ns,
            }),
            _ => None,
        };
        Timings {
            frames: self.frames,
            shed: self.shed,
            clock_faults: self.clock_faults,
            spread,
        }
    }
}

/// What a [`FrameTimings`] measured.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::FrameTimings;
/// let timings = FrameTimings::new().summary();
/// assert_eq!((timings.frames, timings.shed, timings.clock_faults), (0, 0, 0));
/// assert!(timings.spread.is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timings {
    /// Frames recorded.
    pub frames: u64,
    /// Gaps shed because the ring was full.
    pub shed: u64,
    /// Frames whose time ran backwards.
    pub clock_faults: u64,
    /// The gaps between frames, absent until two frames were recorded.
    pub spread: Option<Spread>,
}

/// The gaps between frames, nearest-rank, in nanoseconds.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::FrameTimings;
/// let mut timings = FrameTimings::new();
/// timings.record(0);
/// timings.record(8_000_000);
/// assert_eq!(timings.summary().spread.map(|spread| spread.max_ns), Some(8_000_000));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Spread {
    /// The median gap.
    pub p50_ns: u64,
    /// The 95th-percentile gap.
    pub p95_ns: u64,
    /// The 99th-percentile gap.
    pub p99_ns: u64,
    /// The longest gap.
    pub max_ns: u64,
}
