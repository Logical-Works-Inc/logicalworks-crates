//! The answer on a target that builds no GPUI: typed, never an abort.
//! `gpu.rs` is the same two calls on macOS and Windows.

use crate::error::{GpuError, refuse};
use crate::probe::Availability;
use crate::scene::Scene;
use crate::timing::{Clock, Timings};

/// A window this target cannot open.
pub(crate) fn run_scene(
    scene: Scene,
    frames: u32,
    clock: impl Clock + 'static,
) -> Result<Timings, GpuError> {
    lgwks_std::trace::debug!(
        rects = scene.rects().len(),
        frames,
        "lgwks_gpu: no window on this target"
    );
    drop((scene, clock));
    refuse(GpuError::Unsupported)
}

/// The check on a target with no GPUI: it says so.
pub(crate) const fn probe() -> Availability {
    Availability::Unsupported
}
