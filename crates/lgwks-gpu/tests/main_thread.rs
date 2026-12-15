//! The window and the backend check on the process's main thread, where macOS
//! opens windows. libtest runs each `#[test]` on a thread of its own, so this
//! target has no harness: it answers nextest's protocol itself (`--list --format
//! terse` names the one case, `--exact <name>` runs it) and runs the case on
//! `main` of a child of itself, which must print its last line to pass. A host
//! that builds no GPUI, or has no display, answers typed.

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

/// A scene of one rectangle.
fn scene() -> Result<Scene, GpuError> {
    Scene::new(vec![Rect::new(8.0, 8.0, 64.0, 32.0, 0x00ee_5522)])
}

/// macOS asks AppKit, not the thread's name: a spawned thread named "main" is
/// refused before GPUI could panic on it.
fn named_main_is_not_main() -> Result<(), Box<dyn Error>> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let answer = std::thread::Builder::new()
        .name("main".to_owned())
        .spawn(lgwks_gpu::probe)?
        .join()
        .map_err(|panic| format!("the probe thread panicked: {panic:?}"))?;
    match answer {
        Err(GpuError::NotMainThread) => Ok(()),
        other => Err(format!("a thread named main got {other:?}").into()),
    }
}

/// macOS runs one window per process, so a second `open` after one that drew
/// is refused typed, and the call returns rather than ending the process.
fn second_open_after_a_drawn_one() -> Result<(), Box<dyn Error>> {
    let again = lgwks_gpu::open_with_clock(scene()?, 1, Ticking(AtomicU64::new(0)));
    match again {
        Err(GpuError::RunSpent) if cfg!(target_os = "macos") => Ok(()),
        Ok(timings) if !cfg!(target_os = "macos") && timings.frames == 1 => Ok(()),
        other => Err(format!("a second open answered {other:?}").into()),
    }
}

/// Probe, then draw: a window that drew every frame passes, and so does a typed
/// answer of no GPUI or no display. A refusal off the main thread here fails,
/// because this case runs on `main`. On macOS a returning `open` is the proof
/// that AppKit's loop stopped instead of ending the process.
fn window_on_the_main_thread() -> Result<(), Box<dyn Error>> {
    named_main_is_not_main()?;
    let availability = lgwks_gpu::probe()?;
    let opened = lgwks_gpu::open_with_clock(scene()?, FRAMES, Ticking(AtomicU64::new(0)));
    let mut out = std::io::stdout().lock();
    writeln!(out, "probe: {availability:?}")?;
    match (availability, opened) {
        (_, Ok(timings)) if timings.frames == u64::from(FRAMES) && timings.clock_faults == 0 => {
            writeln!(out, "open: {} of {FRAMES} frames drew", timings.frames)?;
            second_open_after_a_drawn_one()?;
            writeln!(out, "second open: answered as the platform allows")?;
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
        // An SSH session on a Mac: AppKit listed a screen, GPUI found no display.
        (Availability::Ready(device), Err(GpuError::NoDisplay)) => Err(format!(
            "probe answered Ready on {device:?} but open found no display: the two must read one display list"
        )
        .into()),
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
    if std::env::var_os(CHILD).is_some() {
        window_on_the_main_thread()?;
        writeln!(std::io::stdout().lock(), "{DONE}")?;
        return Ok(());
    }
    case_in_a_child()
}

/// Set in the child that runs the case.
const CHILD: &str = "LGWKS_GPU_MAIN_THREAD_CHILD";

/// The child's last line, printed only once the case returned.
const DONE: &str = "main_thread: the case returned";

/// Run the case in a child of this binary, on the child's main thread, and pass
/// only on its last line. A process that a platform ends inside `open` with
/// status 0, as AppKit's `terminate:` does, would read as a pass to nextest; it
/// never prints that line, so here it fails.
fn case_in_a_child() -> Result<(), Box<dyn Error>> {
    let child = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", CASE])
        .env(CHILD, "1")
        .output()?;
    let printed = String::from_utf8_lossy(&child.stdout);
    let mut out = std::io::stdout().lock();
    write!(out, "{printed}")?;
    match (child.status.success(), printed.lines().last()) {
        (true, Some(DONE)) => Ok(()),
        (succeeded, last) => Err(format!(
            "the case ended before it returned: success {succeeded}, last line {last:?}, stderr {}",
            String::from_utf8_lossy(&child.stderr)
        )
        .into()),
    }
}
