//! Statistics for the rig. No external dependency: the arithmetic here is small
//! enough to own, and owning it means the methodology is auditable in one file
//! rather than delegated to a benchmarking framework's defaults.
//!
//! # Why a paired design
//!
//! Comparing two independent sample sets on one machine measures the machine as
//! much as the code: thermal drift, frequency scaling, and background load all
//! move a multi-second run. Every comparison this rig reports is therefore
//! **paired** -- within one round, engine A and engine B are timed back to back
//! on the same input window, and the unit of analysis is the *ratio* `a_i / b_i`
//! for round `i`, not the two means independently. Drift that affects both legs
//! of a round cancels in the ratio.
//!
//! # Why the median and not the mean
//!
//! Benchmark timings are right-skewed: the tail is scheduler preemption and
//! nothing else. The mean is dragged by that tail and reports a number no
//! invocation ever achieved. The median is the typical round and is what the
//! confidence interval below is computed for.

/// A seeded xorshift64* generator.
///
/// Seeded and reproducible on purpose: a confidence interval that moves between
/// runs of the same data is a second source of noise in a document about noise.
/// A statistical RNG is exactly the case `INV-RANDOM-1` carves out --
/// this is not a security primitive, it decides which rounds a resample draws,
/// and the seed is printed alongside every interval it produces.
pub(crate) struct Rng(u64);

impl Rng {
    /// Seed the generator. A zero seed is remapped, since xorshift is absorbing
    /// at zero and would return zero forever.
    #[must_use]
    pub(crate) fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// The next raw 64-bit draw.
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A uniformly drawn item of `items`, or [`None`] when `items` is empty.
    pub(crate) fn pick(&mut self, items: &[f64]) -> Option<f64> {
        let index = narrow(self.next_u64().checked_rem(widen(items.len()))?);
        items.get(index).copied()
    }
}

/// `value` as a `u64`. Total: no target this rig builds for has a `usize` wider
/// than 64 bits.
pub(crate) fn widen(value: usize) -> u64 {
    let mut wide = [0_u8; size_of::<u64>()];
    for (slot, byte) in wide.iter_mut().zip(value.to_le_bytes()) {
        *slot = byte;
    }
    u64::from_le_bytes(wide)
}

/// `value` as a `usize`, or `usize::MAX` when it does not fit.
pub(crate) fn narrow(value: u64) -> usize {
    let mut native = [0_u8; size_of::<usize>()];
    let mut dropped = false;
    for (position, byte) in value.to_le_bytes().into_iter().enumerate() {
        match native.get_mut(position) {
            Some(slot) => *slot = byte,
            None => dropped |= byte != 0,
        }
    }
    if dropped {
        usize::MAX
    } else {
        usize::from_le_bytes(native)
    }
}

/// `value` as the nearest `f64`, which is what `value as f64` rounds to: the two
/// halves are exact in an `f64`, so the one rounding is the final addition.
pub(crate) fn float(value: u64) -> f64 {
    let [b0, b1, b2, b3, b4, b5, b6, b7] = value.to_le_bytes();
    let low = u32::from_le_bytes([b0, b1, b2, b3]);
    let high = u32::from_le_bytes([b4, b5, b6, b7]);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// The largest index `<= last` whose rank is at most `position`, and what is
/// left of `position` beyond it.
///
/// Found by walking the indices instead of casting `position.floor()` to an
/// integer: a float-to-integer cast has no checked form, and the walk is linear
/// in a slice the caller has just sorted.
fn floor_index(position: f64, last: usize) -> (usize, f64) {
    let mut lower = 0_usize;
    for (index, rank) in (1..=last).zip(1_u32..=u32::MAX) {
        if f64::from(rank) > position {
            break;
        }
        lower = index;
    }
    (lower, position - float(widen(lower)))
}

/// Sort in place, then return the value at quantile `fraction` by linear
/// interpolation between the two nearest order statistics.
///
/// Interpolation rather than nearest-rank: with a round count in the low tens,
/// nearest-rank makes p99 identical to the maximum, which reports the worst
/// single round as though it were a percentile.
///
/// `fraction` is clamped to `[0, 1]`. An empty slice yields `f64::NAN`.
#[must_use]
pub(crate) fn quantile(values: &mut [f64], fraction: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    let fraction = fraction.clamp(0.0, 1.0);
    let last = values.len().saturating_sub(1);
    let (lower, weight) = floor_index(fraction * float(widen(last)), last);
    // Both indices are `<= last` because `fraction <= 1`, and `position >= 0`.
    let upper = if weight > 0.0 {
        lower.saturating_add(1).min(last)
    } else {
        lower
    };
    let (Some(&low), Some(&high)) = (values.get(lower), values.get(upper)) else {
        return f64::NAN;
    };
    low + (high - low) * weight
}

/// The median, `quantile(0.5)`.
pub(crate) fn median(values: &mut [f64]) -> f64 {
    quantile(values, 0.5)
}

/// A percentile bootstrap confidence interval for the median.
///
/// Resamples `sample` with replacement `iterations` times, takes the median of
/// each resample, and returns the `(lower, upper)` order statistics at
/// `(1 - level) / 2` and `1 - (1 - level) / 2`.
///
/// The bootstrap is the right instrument here because the sampling distribution
/// of a median has no closed form that holds for the sample sizes this rig
/// produces. It assumes only that the rounds are exchangeable, which the paired
/// design is what buys.
#[must_use]
pub(crate) fn bootstrap_median_ci(
    sample: &[f64],
    iterations: usize,
    level: f64,
    seed: u64,
) -> (f64, f64) {
    let Some(&first) = sample.first() else {
        return (f64::NAN, f64::NAN);
    };
    if sample.len() == 1 {
        return (first, first);
    }
    let mut rng = Rng::new(seed);
    let mut medians = Vec::with_capacity(iterations);
    let mut resample = vec![0.0_f64; sample.len()];
    for _ in 0..iterations {
        for slot in &mut resample {
            let Some(drawn) = rng.pick(sample) else {
                return (f64::NAN, f64::NAN);
            };
            *slot = drawn;
        }
        medians.push(median(&mut resample));
    }
    let tail = (1.0 - level) / 2.0;
    let lo = quantile(&mut medians.clone(), tail);
    let hi = quantile(&mut medians, 1.0 - tail);
    (lo, hi)
}

/// Report a ratio's interval as "does it exclude 1.0?".
///
/// A ratio interval that contains `1.0` is an interval that does not distinguish
/// the two engines. Saying so plainly is the point: the alternative is quoting a
/// ratio whose interval spans parity and letting a reader assume it does not.
#[must_use]
pub(crate) fn distinguishes_parity(lower: f64, upper: f64) -> bool {
    !(lower <= 1.0 && upper >= 1.0)
}
