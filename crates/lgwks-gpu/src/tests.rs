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
