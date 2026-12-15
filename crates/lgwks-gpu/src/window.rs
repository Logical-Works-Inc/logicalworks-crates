//! The window calls: the frame budget is checked here, on every target, before the platform runs.

use crate::error::{GpuError, refuse};
use crate::platform;
use crate::scene::Scene;
use crate::timing::{Clock, SystemClock, Timings};

/// The most frames one window draws before it closes.
const MAX_FRAMES: u32 = 36_000;

/// Open a window, draw `scene` for `frames` frames, close it, and report the frame timings.
///
/// Time is read from the process's monotonic clock; [`open_with_clock`] takes another.
/// The platform loop owns the calling thread until the window closes, then the
/// call returns. macOS needs that thread to be the main thread, and runs one
/// window per process, because AppKit launches once. Only macOS and Windows
/// build a window in this release; every other target answers [`GpuError::Unsupported`].
///
/// # Errors
///
/// [`GpuError::FrameBudget`] for a count of 0 or more than 36,000,
/// [`GpuError::Unsupported`] on a target with no window,
/// [`GpuError::NoDisplay`] on a host with no display, [`GpuError::Window`] when the
/// platform or its GPU backend refuses, [`GpuError::Stopped`] when the window
/// closes before the last frame, [`GpuError::NotMainThread`] on macOS when
/// called off the process's main thread, and [`GpuError::RunSpent`] on macOS
/// when this process has already opened its window. Tests: `open_draws_every_frame_or_refuses_typed`
/// and `window_on_the_main_thread_draws_every_frame_or_answers_typed`.
///
/// # Examples
///
/// ```no_run
/// use lgwks_gpu::{GpuError, Rect, Scene};
/// fn show() -> Result<(), GpuError> {
///     let scene = Scene::new(vec![Rect::new(40.0, 40.0, 200.0, 120.0, 0x0033_99ff)])?;
///     let timings = lgwks_gpu::open(scene, 120)?;
///     assert_eq!(timings.frames, 120);
///     Ok(())
/// }
/// ```
pub fn open(scene: Scene, frames: u32) -> Result<Timings, GpuError> {
    open_with_clock(scene, frames, SystemClock::start())
}

/// [`open`] with the frame clock passed in, so a test or a replay drives every frame time.
///
/// # Errors
///
/// The same as [`open`].
///
/// # Examples
///
/// ```no_run
/// use std::sync::atomic::{AtomicU64, Ordering};
/// use lgwks_gpu::{Clock, GpuError, Scene};
/// struct Ticking(AtomicU64);
/// impl Clock for Ticking {
///     fn now_ns(&self) -> u64 {
///         self.0.fetch_add(16_666_667, Ordering::Relaxed)
///     }
/// }
/// fn show() -> Result<(), GpuError> {
///     let timings = lgwks_gpu::open_with_clock(Scene::new(Vec::new())?, 3, Ticking(AtomicU64::new(0)))?;
///     assert_eq!(timings.frames, 3);
///     Ok(())
/// }
/// ```
pub fn open_with_clock(
    scene: Scene,
    frames: u32,
    clock: impl Clock + 'static,
) -> Result<Timings, GpuError> {
    if frames == 0 || frames > MAX_FRAMES {
        return refuse(GpuError::FrameBudget {
            wanted: frames,
            max: MAX_FRAMES,
        });
    }
    platform::run_scene(scene, frames, clock)
}
