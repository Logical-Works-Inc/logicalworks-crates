//! Crate-private cases: the parts no public call can reach on its own.

use crate::error::GpuError;
use crate::scene::{Rect, Scene};
use crate::timing::{Clock, SystemClock};

/// The clock never reads earlier than it did, over a run long enough to cross
/// several scheduler ticks.
#[test]
fn system_clock_never_runs_backwards() {
    let clock = SystemClock::start();
    let mut previous = clock.now_ns();
    for _ in 0..100_000 {
        let now = clock.now_ns();
        assert!(now >= previous, "{now} ran behind {previous}");
        previous = now;
    }
}

/// A scene names the first bad rectangle, not the last, and counts from 0.
#[test]
fn scene_names_the_first_bad_rectangle() {
    let good = Rect::new(0.0, 0.0, 1.0, 1.0, 0);
    let bad = Rect::new(0.0, 0.0, -1.0, 1.0, 0);
    let scene = Scene::new(vec![good, good, bad, bad]);
    assert_eq!(
        scene,
        Err(GpuError::Rect { index: 2 }),
        "index of the first bad one"
    );
}

/// The extent is inclusive: a rectangle that ends exactly on it draws, one
/// float step past it does not.
#[test]
fn scene_extent_is_inclusive() {
    let edge = Rect::new(0.0, 0.0, 16_384.0, 16_384.0, 0x00ff_ffff);
    assert!(Scene::new(vec![edge]).is_ok(), "ends on the extent");
    let past = Rect::new(0.0, 0.0, 16_384.0, 16_384.002, 0);
    assert_eq!(
        Scene::new(vec![past]),
        Err(GpuError::Rect { index: 0 }),
        "past the extent"
    );
    let wide = Rect::new(1.0, 0.0, 16_384.0, 1.0, 0);
    assert_eq!(
        Scene::new(vec![wide]),
        Err(GpuError::Rect { index: 0 }),
        "far corner past it"
    );
}

/// A width under one f32 step past the extent still ends past it: the corner
/// sums in f64, so the rounding of `x + width` back onto 16384 does not admit it.
#[test]
fn a_far_corner_one_rounding_step_past_the_extent_is_refused() {
    let sliver = Rect::new(16_384.0, 0.0, 0.0009, 1.0, 0);
    assert_eq!(
        Scene::new(vec![sliver]),
        Err(GpuError::Rect { index: 0 }),
        "16384 + 0.0009 ends past the extent"
    );
    let tall = Rect::new(0.0, 16_384.0, 1.0, 0.0009, 0);
    assert_eq!(
        Scene::new(vec![tall]),
        Err(GpuError::Rect { index: 0 }),
        "the same on the vertical edge"
    );
}

/// Both messages name the bound a caller broke.
#[test]
fn errors_name_the_bound_they_broke() {
    let many = GpuError::TooManyRects {
        len: 4097,
        max: 4096,
    };
    assert!(many.to_string().contains("4097"), "{many}");
    let frames = GpuError::FrameBudget {
        wanted: 0,
        max: 36_000,
    };
    assert!(frames.to_string().contains("36000"), "{frames}");
}

/// A window closed part-way, as by its close button, ends the loop and answers
/// `Stopped` with the frames it drew; it never waits on a window that is gone.
/// Windows runs a window on any thread, so libtest drives it there. On a host
/// whose probe answers `Ready`, as the `gpu-native` row's does, only `Stopped`
/// passes. macOS ends its loop only through `launch`'s window-closed observer,
/// for a window closed by its last frame or by the user alike, so
/// `window_on_the_main_thread` returning on macOS holds that path.
#[cfg(target_os = "windows")]
#[test]
fn a_window_closed_part_way_answers_stopped() -> Result<(), GpuError> {
    struct Ticking(std::sync::atomic::AtomicU64);
    impl Clock for Ticking {
        fn now_ns(&self) -> u64 {
            self.0
                .fetch_add(16_666_667, std::sync::atomic::Ordering::SeqCst)
        }
    }
    let ready = matches!(crate::probe::probe()?, crate::probe::Availability::Ready(_));
    let scene = Scene::new(vec![Rect::new(8.0, 8.0, 64.0, 32.0, 0x00ee_5522)])?;
    let closed = crate::gpu::run_until(scene, 10, 3, Ticking(std::sync::atomic::AtomicU64::new(0)));
    let stopped: Result<crate::timing::Timings, GpuError> = Err(GpuError::Stopped {
        drawn: 3,
        wanted: 10,
    });
    if ready {
        assert_eq!(
            closed, stopped,
            "a host that opens windows must stop at frame 3"
        );
    } else {
        assert!(
            matches!(closed, Err(GpuError::NoDisplay | GpuError::Window { .. })),
            "{closed:?}"
        );
    }
    Ok(())
}
