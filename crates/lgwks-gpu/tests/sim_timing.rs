//! Deterministic simulations of the frame record and the scene check, driven
//! through the public API with a seeded clock and no display.
//!
//! Requirement (ADR 0123): a window reads frame timings, and one that runs for
//! hours holds the memory of one that ran for a second. The percentile model is
//! nearest-rank (NIST/SEMATECH e-Handbook of Statistical Methods, 7.2.6.2).

use lgwks_gpu::{FrameTimings, GpuError, Rect, Scene, Spread, Timings};

/// The ring bound the cases below assert against, spelled out so a changed bound fails them.
const BOUND: u64 = 4096;

/// A seeded linear congruential stream (Knuth MMIX constants).
struct Lcg(u64);

impl Lcg {
    /// The next value in the stream, 44 bits.
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 20
    }

    /// The next 32 bits of the stream.
    fn bits(&mut self) -> u32 {
        let [first, second, third, fourth, ..] = self.next().to_le_bytes();
        u32::from_le_bytes([first, second, third, fourth])
    }
}

/// A frame time stream: 60 Hz with jitter, a stall now and then and, when
/// `liar` is set, a clock that steps backwards.
fn trace(seed: u64, frames: usize, liar: bool) -> Vec<u64> {
    let mut rng = Lcg(seed);
    let mut now = 1_000_000_000_u64;
    let mut times = Vec::with_capacity(frames);
    for _ in 0..frames {
        let roll = rng.next().rem_euclid(1000);
        let step = match roll {
            0..=9 => 250_000_000,
            _ => 16_000_000_u64.saturating_add(rng.next().rem_euclid(4_000_000)),
        };
        now = if liar && roll == 500 {
            now.saturating_sub(step)
        } else {
            now.saturating_add(step)
        };
        times.push(now);
    }
    times
}

/// One field of a spread, or the all-ones word when no gap was measured.
fn field(spread: Option<Spread>, pick: fn(&Spread) -> u64) -> u64 {
    match spread {
        Some(found) => pick(&found),
        None => u64::MAX,
    }
}

/// Fold a summary into one 64-bit trace hash (FNV-1a).
fn fingerprint(timings: &Timings) -> u64 {
    let spread = timings.spread;
    let words = [
        timings.frames,
        timings.shed,
        timings.clock_faults,
        field(spread, |found| found.p50_ns),
        field(spread, |found| found.p95_ns),
        field(spread, |found| found.p99_ns),
        field(spread, |found| found.max_ns),
    ];
    words.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, word| {
        (hash ^ word).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Record `times` into a fresh record and summarise it.
fn run(times: &[u64]) -> Timings {
    let mut timings = FrameTimings::new();
    for &time in times {
        timings.record(time);
    }
    timings.summary()
}

/// Same seed, same trace hash; another seed, another hash. Catches a read of
/// the system clock or a scheduler order inside the record.
#[test]
fn sim_same_seed_same_timing_trace() {
    for seed in [1_u64, 7, 0x5eed_0001, u64::MAX] {
        let first = fingerprint(&run(&trace(seed, 6_000, true)));
        let second = fingerprint(&run(&trace(seed, 6_000, true)));
        assert_eq!(first, second, "seed {seed} replays to one hash");
    }
    let one = fingerprint(&run(&trace(1, 6_000, true)));
    let other = fingerprint(&run(&trace(2, 6_000, true)));
    assert_ne!(one, other, "two seeds are two traces");
}

/// A reference model that shares no code with the record: the nearest-rank
/// value is the smallest gap with at least `ceil(p n / 100)` gaps at or below it.
fn reference(gaps: &[u64], percent: usize) -> Option<u64> {
    let need = gaps.len().saturating_mul(percent).div_ceil(100);
    gaps.iter()
        .copied()
        .filter(|&candidate| gaps.iter().filter(|&&gap| gap <= candidate).count() >= need)
        .min()
}

/// For every length 2 to 120 the percentiles equal the reference model.
/// Catches an off-by-one in the rank on a short or an exact-multiple length.
#[test]
fn sim_percentiles_match_a_reference_model() {
    let mut rng = Lcg(0xbeef);
    for frames in 2..=120_usize {
        let mut time = 0_u64;
        let mut times = Vec::with_capacity(frames);
        let mut gaps = Vec::with_capacity(frames);
        for _ in 0..frames {
            times.push(time);
            let gap = rng.next().rem_euclid(50_000_000);
            gaps.push(gap);
            time = time.saturating_add(gap);
        }
        gaps.pop();
        let spread = run(&times).spread;
        assert_eq!(
            spread.map(|found| found.p50_ns),
            reference(&gaps, 50),
            "p50 of {frames}"
        );
        assert_eq!(
            spread.map(|found| found.p95_ns),
            reference(&gaps, 95),
            "p95 of {frames}"
        );
        assert_eq!(
            spread.map(|found| found.p99_ns),
            reference(&gaps, 99),
            "p99 of {frames}"
        );
        assert_eq!(
            spread.map(|found| found.max_ns),
            gaps.iter().copied().max(),
            "max of {frames}"
        );
    }
}

/// Past its bound the ring sheds the oldest gap, counts it, and the spread then
/// reports only what is held: a stall that scrolled out stops showing.
#[test]
fn sim_ring_saturates_sheds_oldest_and_recovers() {
    assert_eq!(
        FrameTimings::MAX_SAMPLES,
        4096,
        "the bound this case drives past"
    );
    let mut timings = FrameTimings::new();
    let mut now = 0_u64;
    timings.record(now);
    for _ in 0..BOUND {
        now = now.saturating_add(1_000_000_000);
        timings.record(now);
    }
    let full = timings.summary();
    assert_eq!(full.shed, 0, "exactly full sheds nothing");
    assert_eq!(
        full.spread.map(|found| found.p50_ns),
        Some(1_000_000_000),
        "slow frames fill it"
    );
    for _ in 0..BOUND {
        now = now.saturating_add(1_000_000);
        timings.record(now);
    }
    let recovered = timings.summary();
    assert_eq!(recovered.shed, BOUND, "one shed per overflow");
    assert_eq!(recovered.frames, 8_193, "every frame is counted");
    assert_eq!(
        recovered.spread.map(|found| found.max_ns),
        Some(1_000_000),
        "the stall scrolled out"
    );
}

/// The largest input: a million frames through one record stays at its bound.
#[test]
fn sim_a_million_frames_hold_the_ring_bound() {
    let times: Vec<u64> = (0..1_000_000_u64)
        .map(|frame| frame.saturating_mul(16_666_667))
        .collect();
    let timings = run(&times);
    assert_eq!(timings.frames, 1_000_000, "every frame is counted");
    assert_eq!(timings.shed, 995_903, "999,999 gaps less the 4,096 held");
    assert_eq!(
        timings.spread.map(|found| found.p99_ns),
        Some(16_666_667),
        "a steady 60 Hz"
    );
}

/// A clock that runs backwards, or jumps to the ends of the range, is counted
/// and never becomes a gap, an underflow or a wrapped huge value.
#[test]
fn sim_clock_fool_counts_faults_and_never_wraps() {
    let mut timings = FrameTimings::new();
    for time in [100, 50, 60, u64::MAX, 0, 0, 10] {
        timings.record(time);
    }
    let summary = timings.summary();
    assert_eq!(summary.frames, 7, "every call is a frame");
    assert_eq!(
        summary.clock_faults, 2,
        "two backward steps: 100 to 50, and MAX to 0"
    );
    let spread = summary.spread;
    assert_eq!(
        spread.map(|found| found.max_ns),
        Some(u64::MAX.saturating_sub(60)),
        "the jump to MAX is a real gap"
    );
    assert_eq!(
        spread.map(|found| found.p50_ns),
        Some(10),
        "gaps 10, MAX-60, 0, 10 sort to a median of 10"
    );
    assert!(run(&[]).spread.is_none(), "no frames, no spread");
    assert!(run(&[5]).spread.is_none(), "one frame has no gap");
}

/// Two records fed in turn by two seeds each equal their solo run: no state is shared.
#[test]
fn sim_two_records_never_share_state() {
    let left = trace(11, 3_000, true);
    let right = trace(12, 3_000, false);
    let mut one = FrameTimings::new();
    let mut two = FrameTimings::new();
    for (&first, &second) in left.iter().zip(right.iter()) {
        one.record(first);
        two.record(second);
    }
    assert_eq!(
        one.summary(),
        run(&left),
        "the first record is its solo run"
    );
    assert_eq!(
        two.summary(),
        run(&right),
        "the second record is its solo run"
    );
}

/// One float for a rectangle edge: a special value a quarter of the time, any bit pattern otherwise.
fn edge(rng: &mut Lcg) -> f32 {
    if rng.next() & 3 != 0 {
        return f32::from_bits(rng.bits());
    }
    match rng.next().rem_euclid(8) {
        0 => f32::NAN,
        1 => f32::INFINITY,
        2 => f32::NEG_INFINITY,
        3 => -0.0,
        4 => f32::MIN_POSITIVE,
        5 => 16_384.0,
        6 => f32::MAX,
        _ => {
            let [low, high, ..] = rng.next().to_le_bytes();
            f32::from(u16::from_le_bytes([low, high]).rem_euclid(8_000))
        }
    }
}

/// Every rectangle the stream draws, with NaN, infinities, subnormals and both
/// zeros mixed in, is accepted exactly when the reference says it draws.
#[test]
fn sim_scene_accepts_exactly_the_drawable_rects() {
    let mut rng = Lcg(0xfeed);
    let mut accepted = 0_u32;
    for _ in 0..20_000 {
        let (x, y, width, height) = (
            edge(&mut rng),
            edge(&mut rng),
            edge(&mut rng),
            edge(&mut rng),
        );
        let rgb = rng.bits() & 0x01ff_ffff;
        // The reference sums the far corner in f64, independent of the code's
        // arithmetic, so a rounded f32 sum that lands on the extent is caught.
        let inside = |value: f32| value.is_finite() && (0.0..=16_384.0).contains(&value);
        let ends_inside =
            |start: f32, length: f32| f64::from(start) + f64::from(length) <= 16_384.0;
        let expected = inside(x)
            && inside(y)
            && inside(width)
            && inside(height)
            && ends_inside(x, width)
            && ends_inside(y, height)
            && rgb <= 0x00ff_ffff;
        let scene = Scene::new(vec![Rect::new(x, y, width, height, rgb)]);
        assert_eq!(
            scene.is_ok(),
            expected,
            "rect {x} {y} {width} {height} {rgb:#x}"
        );
        accepted = accepted.saturating_add(u32::from(expected));
    }
    assert!(
        accepted > 100,
        "the stream reaches the accepting side too ({accepted})"
    );
}

/// A scene holds exactly its bound and refuses one rectangle more, naming both.
#[test]
fn sim_scene_bound_binds_then_recovers() {
    let rect = Rect::new(1.0, 1.0, 2.0, 2.0, 0x0012_3456);
    let full = Scene::new(vec![rect; Scene::MAX_RECTS]);
    assert_eq!(
        full.map(|scene| scene.rects().len()),
        Ok(Scene::MAX_RECTS),
        "the bound itself draws"
    );
    let over = Scene::new(vec![rect; Scene::MAX_RECTS.saturating_add(1)]);
    assert_eq!(
        over,
        Err(GpuError::TooManyRects {
            len: 4097,
            max: 4096
        }),
        "one past it is refused"
    );
    let after = Scene::new(vec![rect; 3]);
    assert_eq!(
        after.map(|scene| scene.rects().len()),
        Ok(3),
        "a refusal leaves no state behind"
    );
}
