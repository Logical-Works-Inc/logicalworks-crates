//! The window and the backend check on the process's main thread, where macOS
//! opens windows. libtest runs each `#[test]` on a thread of its own, so this
//! target has no harness: it answers nextest's protocol itself (`--list --format
//! terse` names the one case, `--exact <name>` runs it) and runs the case on
//! `main`. A host that builds no GPUI, or has no display, answers typed.

use std::error::Error;
use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use lgwks_gpu::{Availability, Clock, GpuError, Rect, Scene};

/// The one case this target holds.
const CASE: &str = "window_on_the_main_thread_draws_every_frame_or_answers_typed";

/// Frames the window draws before it closes.
const FRAMES: u32 = 30;

/// A clock the case moves by 60 Hz steps, so no frame reads wall time.
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now_ns(&self) -> u64 {
        self.0.fetch_add(16_666_667, Ordering::SeqCst)
    }
}

/// Probe, then draw: a window that drew every frame passes, and so does a typed
/// answer of no GPUI or no display. A refusal off the main thread here fails,
/// because this case runs on `main`.
fn window_on_the_main_thread() -> Result<(), Box<dyn Error>> {
    let availability = lgwks_gpu::probe()?;
    let scene = Scene::new(vec![Rect::new(8.0, 8.0, 64.0, 32.0, 0x00ee_5522)])?;
    let opened = lgwks_gpu::open_with_clock(scene, FRAMES, Ticking(AtomicU64::new(0)));
    let mut out = std::io::stdout().lock();
    writeln!(out, "probe: {availability:?}")?;
    match (availability, opened) {
        (_, Ok(timings)) if timings.frames == u64::from(FRAMES) && timings.clock_faults == 0 => {
            writeln!(out, "open: {} of {FRAMES} frames drew", timings.frames)?;
            Ok(())
        }
        (Availability::Unsupported, Err(GpuError::Unsupported))
        | (Availability::Headless, Err(GpuError::NoDisplay)) => {
            writeln!(out, "open: answered typed on a host that draws no window")?;
            Ok(())
        }
        (_, Ok(timings)) => {
            Err(format!("{} of {FRAMES} frames drew: {timings:?}", timings.frames).into())
        }
        (_, Err(error)) => Err(error.into()),
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout().lock();
    if args.iter().any(|arg| arg == "--list") {
        // No case is ignored, so the `--ignored` listing is empty.
        if !args.iter().any(|arg| arg == "--ignored") {
            writeln!(out, "{CASE}: test")?;
        }
        return Ok(());
    }
    drop(out);
    let filtered_out = args
        .iter()
        .find(|arg| !arg.starts_with("--"))
        .is_some_and(|name| name != CASE);
    if filtered_out {
        return Ok(());
    }
    window_on_the_main_thread()
}
