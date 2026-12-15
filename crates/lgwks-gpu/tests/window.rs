//! The window and the backend check, driven through the public API on the host
//! that runs them. A target that builds no GPUI must answer typed, a host with no
//! display must answer typed, and a host with one must draw every frame it was
//! asked for.
//!
//! macOS runs the platform loop on the main thread only (GPUI, `Application::run`),
//! so these cases need the one-process-per-test runner the workspace uses.

use std::sync::atomic::{AtomicU64, Ordering};

use lgwks_gpu::{Availability, Clock, GpuError, Rect, Scene};

/// A clock the test moves by 60 Hz steps, so no case reads wall time.
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now_ns(&self) -> u64 {
        self.0.fetch_add(16_666_667, Ordering::SeqCst)
    }
}

/// Whether this build carries GPUI: macOS and Windows do.
const fn builds_gpui() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Whether a window call from this thread is refused before GPUI starts: macOS
/// opens windows on the process's main thread only, and the test harness runs
/// each case on a thread of its own. `tests/main_thread.rs` covers the main thread.
fn refused_off_main() -> bool {
    cfg!(target_os = "macos") && std::thread::current().name() != Some("main")
}

/// A scene of one rectangle.
fn scene() -> Result<Scene, GpuError> {
    Scene::new(vec![Rect::new(8.0, 8.0, 64.0, 32.0, 0x00ee_5522)])
}

/// A count of 0 or past the bound is refused before the platform starts, on
/// every target, so the refusal needs no display and carries the bound.
#[test]
fn open_refuses_a_bad_frame_budget_before_any_platform_call() -> Result<(), GpuError> {
    for wanted in [0, 36_001, u32::MAX] {
        let refused = lgwks_gpu::open(scene()?, wanted);
        assert_eq!(
            refused,
            Err(GpuError::FrameBudget {
                wanted,
                max: 36_000
            }),
            "{wanted} frames"
        );
    }
    Ok(())
}

/// The check answers `Ok` on any host, and a target with no GPUI answers
/// `Unsupported` rather than an error or a crash.
#[test]
fn probe_answers_typed_on_this_host() -> Result<(), GpuError> {
    if refused_off_main() {
        assert_eq!(
            lgwks_gpu::probe(),
            Err(GpuError::NotMainThread),
            "a refusal, not GPUI's panic"
        );
        return Ok(());
    }
    let availability = lgwks_gpu::probe()?;
    if !builds_gpui() {
        assert_eq!(
            availability,
            Availability::Unsupported,
            "no GPUI, no window"
        );
    }
    Ok(())
}

/// The window draws every frame on a host that can, with the injected clock as
/// its only time source, and refuses typed on a target or host that cannot.
#[test]
fn open_draws_every_frame_or_refuses_typed() -> Result<(), GpuError> {
    let opened = lgwks_gpu::open_with_clock(scene()?, 4, Ticking(AtomicU64::new(0)));
    if !builds_gpui() {
        assert_eq!(opened, Err(GpuError::Unsupported), "no GPUI, no window");
        return Ok(());
    }
    if refused_off_main() {
        assert_eq!(
            opened,
            Err(GpuError::NotMainThread),
            "a refusal, not GPUI's panic"
        );
        return Ok(());
    }
    match opened {
        Ok(timings) => {
            assert_eq!(timings.frames, 4, "every frame drew");
            assert_eq!(timings.clock_faults, 0, "the injected clock ran forward");
            assert_eq!(
                timings.spread.map(|spread| spread.p50_ns),
                Some(16_666_667),
                "gaps come from the injected clock"
            );
        }
        Err(GpuError::NoDisplay | GpuError::Window { .. }) => {}
        Err(other) => return Err(other),
    }
    Ok(())
}
