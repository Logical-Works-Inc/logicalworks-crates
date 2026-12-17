//! The tick rig's statistics, held to the numbers they printed before the
//! lint-floor rewrite: the same quantile, the same resampler, the same seeds.
//!
//! `bench/src/stats.rs` is a module of the `lgwks-bench` binary, so the one
//! caller outside it is this file, which includes it by path exactly as the rigs
//! include `alloc_count.rs`. The oracle for each promise is the code the file held
//! before the rewrite, written out here with plain float indexing, or a fact that
//! needs no code at all (the maximum is the quantile at one).

#[path = "../src/stats.rs"]
mod stats;

use stats::{
    Rng, bootstrap_median_ci, distinguishes_parity, float, median, narrow, quantile, widen,
};

/// What a test fails with.
type TestResult = Result<(), String>;

/// A failure as the message a test fails with.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A seeded linear congruential generator with a rotate-and-fold output, kept
/// apart from the generator under test.
struct Lcg(u64);

impl Lcg {
    /// The next draw.
    fn draw(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0.rotate_right(29) ^ self.0.rotate_left(17)
    }

    /// A count below `bound`, which must not be zero.
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        let wide = u64::try_from(bound).map_err(text)?;
        let drawn = self.draw().checked_rem(wide).ok_or("an empty draw")?;
        usize::try_from(drawn).map_err(text)
    }

    /// A draw shifted right by a seeded amount, so magnitudes spread over every
    /// power of two.
    fn narrowed(&mut self) -> Result<u64, String> {
        let shift = u32::try_from(self.below(64)?).map_err(text)?;
        self.draw()
            .checked_shr(shift)
            .ok_or_else(|| "a shift past the word".to_owned())
    }

    /// A float in `[0, 1)` with 32 random bits.
    fn unit(&mut self) -> f64 {
        let [_, _, _, _, b4, b5, b6, b7] = self.draw().to_le_bytes();
        f64::from(u32::from_le_bytes([b4, b5, b6, b7])) / 4_294_967_296.0
    }

    /// A finite float over a wide range of magnitudes and both signs.
    fn value(&mut self) -> Result<f64, String> {
        let mantissa = self.unit() - 0.5;
        let exponent = i32::try_from(self.below(601)?).map_err(text)?.saturating_sub(300);
        Ok(mantissa * 10_f64.powi(exponent))
    }
}

/// The position of a float that is a whole number, as the cast it stands for read
/// it: a number that is not a number was index zero.
fn index_of(position: f64) -> Result<usize, String> {
    if position.is_nan() {
        return Ok(0);
    }
    format!("{:.0}", position.abs()).parse::<usize>().map_err(text)
}

/// The old quantile: float `floor` and `ceil` positions, then the float weight.
fn old_quantile(values: &mut [f64], fraction: f64) -> Result<f64, String> {
    if values.is_empty() {
        return Ok(f64::NAN);
    }
    values.sort_by(f64::total_cmp);
    let fraction = fraction.clamp(0.0, 1.0);
    let last = values.len().saturating_sub(1);
    let wide = f64::from(u32::try_from(last).map_err(text)?);
    let position = fraction * wide;
    let (lower, upper) = (position.floor(), position.ceil());
    let low = *values.get(index_of(lower)?).ok_or("the old index left the vector")?;
    let high = *values.get(index_of(upper)?).ok_or("the old index left the vector")?;
    let weight = position - lower;
    Ok(low + (high - low) * weight)
}

/// Whether two floats are the same number: both not a number, both zero of
/// either sign, or the same bits.
fn same(first: f64, second: f64) -> bool {
    (first.is_nan() && second.is_nan())
        || (first.abs().to_bits() == 0 && second.abs().to_bits() == 0)
        || first.to_bits() == second.to_bits()
}

/// A vector of `length` seeded values, with a few of the awkward ones mixed in.
fn vector(lcg: &mut Lcg, length: usize) -> Result<Vec<f64>, String> {
    let awkward = [
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        1.0,
        -1.0,
    ];
    let mut values = Vec::with_capacity(length);
    for _ in 0..length {
        if lcg.below(9)? == 0 {
            values.push(*awkward.get(lcg.below(awkward.len())?).ok_or("no awkward value")?);
        } else {
            values.push(lcg.value()?);
        }
    }
    Ok(values)
}

/// The fractions a caller can hand `quantile`, in and out of range.
fn fractions(lcg: &mut Lcg) -> Vec<f64> {
    let mut all = vec![
        0.0,
        -0.0,
        1.0,
        0.5,
        0.95,
        0.99,
        1.0 - f64::EPSILON,
        1e-300,
        -1.0,
        2.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for _ in 0..24 {
        all.push(lcg.unit());
    }
    all
}

/// Timings a run reads quantiles from: every seeded vector and fraction answers
/// what the float-indexed code answered, and leaves the slice in the same order.
#[test]
fn sim_quantile_answers_what_the_float_indexed_quantile_answered() -> TestResult {
    let mut lcg = Lcg(0x51A7_0001);
    for round in 0..400_usize {
        let length = lcg.below(70)?.saturating_add(1);
        let values = vector(&mut lcg, length)?;
        for fraction in fractions(&mut lcg) {
            let mut mine = values.clone();
            let mut theirs = values.clone();
            let got = quantile(&mut mine, fraction);
            let want = old_quantile(&mut theirs, fraction)?;
            assert!(
                same(got, want),
                "round {round}, {length} values, fraction {fraction:?}: {got:?} against {want:?}"
            );
            assert_eq!(
                mine.iter().map(|value| value.to_bits()).collect::<Vec<_>>(),
                theirs.iter().map(|value| value.to_bits()).collect::<Vec<_>>(),
                "round {round}: the slice was left in a different order"
            );
        }
    }
    Ok(())
}

/// A quantile is a point between the order statistics: never outside the sample,
/// the ends are the extremes exactly, and a larger fraction never reads lower.
#[test]
fn sim_quantile_stays_inside_the_sample_and_never_reads_backwards() -> TestResult {
    let mut lcg = Lcg(0x51A7_0002);
    for round in 0..300_usize {
        let length = lcg.below(120)?.saturating_add(1);
        let mut values: Vec<f64> = Vec::new();
        for _ in 0..length {
            values.push(lcg.unit() * 1e6);
        }
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        let (smallest, largest) = (
            *sorted.first().ok_or("empty sorted")?,
            *sorted.last().ok_or("empty sorted")?,
        );
        assert!(
            same(quantile(&mut values.clone(), 0.0), smallest),
            "round {round}: quantile 0 is not the minimum"
        );
        assert!(
            same(quantile(&mut values.clone(), 1.0), largest),
            "round {round}: quantile 1 is not the maximum"
        );
        let mut previous = smallest;
        for step in 0..=40_u32 {
            let fraction = f64::from(step) / 40.0;
            let read = quantile(&mut values.clone(), fraction);
            assert!(
                read >= smallest && read <= largest,
                "round {round}: {read} at {fraction} left [{smallest}, {largest}]"
            );
            assert!(
                read >= previous,
                "round {round}: quantile fell from {previous} to {read} at {fraction}"
            );
            previous = read;
        }
    }
    Ok(())
}

/// A fraction that lands exactly on a sample reads that sample alone: its
/// neighbour is never touched, so a timing that overflows against its neighbour
/// (a saturated counter beside a zero, an infinity) cannot turn an exact order
/// statistic into not a number.
#[test]
fn sim_a_quantile_on_a_sample_never_reads_the_overflowing_neighbour() {
    for (values, fraction, want) in [
        (vec![f64::MIN, f64::MAX], 0.0, f64::MIN),
        (vec![f64::MAX, f64::MIN], 0.0, f64::MIN),
        (vec![f64::MIN, f64::MAX], 1.0, f64::MAX),
        (vec![0.0, f64::INFINITY], 0.0, 0.0),
        (vec![0.0, 5.0, f64::INFINITY], 0.5, 5.0),
        (vec![f64::NEG_INFINITY, 0.0], 1.0, 0.0),
        (vec![-f64::MAX, 1.0, f64::MAX], 0.5, 1.0),
    ] {
        let got = quantile(&mut values.clone(), fraction);
        assert!(
            same(got, want),
            "{values:?} at {fraction}: read {got:?}, the sample there is {want:?}"
        );
    }
}

/// A hundred thousand timings: the median of an odd count is the middle sample
/// exactly, the median of an even count is the midpoint of the two middle ones,
/// one sample is every quantile, and an empty set has none.
#[test]
fn sim_the_median_of_a_giant_vector_is_the_middle_and_empty_is_not_a_number() -> TestResult {
    let mut lcg = Lcg(0x51A7_0003);
    let mut odd: Vec<f64> = (0..100_001_u32).map(f64::from).collect();
    for at in (1..odd.len()).rev() {
        let other = lcg.below(at.saturating_add(1))?;
        odd.swap(at, other);
    }
    assert!(same(median(&mut odd), 50_000.0), "the odd median moved");
    let mut even: Vec<f64> = (0..100_000_u32).map(f64::from).collect();
    for at in (1..even.len()).rev() {
        let other = lcg.below(at.saturating_add(1))?;
        even.swap(at, other);
    }
    assert!(same(median(&mut even), 49_999.5), "the even median moved");
    let mut none: Vec<f64> = Vec::new();
    assert!(median(&mut none).is_nan(), "an empty set had a median");
    let mut one = vec![7.25];
    assert!(same(quantile(&mut one, 0.99), 7.25), "one sample is every quantile");
    Ok(())
}

/// The float of a count is the nearest float, which is what the decimal text of
/// the count parses to: at the edges of the 53-bit significand, at the top of
/// the range, and over seeded draws that sit near a power of two.
#[test]
fn sim_float_of_a_count_is_the_correctly_rounded_float() -> TestResult {
    let mut counts: Vec<u64> = vec![
        0,
        1,
        2,
        (1 << 53) - 1,
        1 << 53,
        (1 << 53) + 1,
        (1 << 53) + 2,
        (1 << 53) + 3,
        1 << 63,
        (1 << 63) + 1,
        u64::MAX - 1,
        u64::MAX,
        u64::from(u32::MAX),
        u64::from(u32::MAX) + 1,
    ];
    let mut lcg = Lcg(0x51A7_0004);
    for _ in 0..4000 {
        let shift = u32::try_from(lcg.below(64)?).map_err(text)?;
        let base = 1_u64.checked_shl(shift).ok_or("a shift past the word")?;
        let nudge = lcg.draw() % 5;
        counts.push(base.wrapping_add(nudge).wrapping_sub(2));
        counts.push(lcg.narrowed()?);
    }
    for count in counts {
        let want: f64 = count.to_string().parse().map_err(text)?;
        let got = float(count);
        assert!(
            same(got, want),
            "{count} read as {got:?}, the nearest float is {want:?}"
        );
    }
    Ok(())
}

/// The two width converters agree with the checked conversions at every edge:
/// widening a size is the number, narrowing a count that does not fit is the
/// largest size and never a wrapped one.
#[test]
fn sim_widen_and_narrow_are_the_checked_conversions() -> TestResult {
    let mut lcg = Lcg(0x51A7_0005);
    let mut sizes: Vec<usize> = vec![0, 1, 2, 255, 256, usize::MAX, usize::MAX - 1, 1 << 31];
    for _ in 0..1000 {
        sizes.push(usize::try_from(lcg.narrowed()?).map_err(text)?);
    }
    for size in sizes {
        let counted = widen(size);
        assert_eq!(
            counted,
            u64::try_from(size).map_err(text)?,
            "widening {size} changed it"
        );
        assert_eq!(narrow(counted), size, "narrowing {counted} lost {size}");
    }
    let ceiling = u64::try_from(usize::MAX).map_err(text)?;
    for count in [0_u64, 1, u64::MAX, u64::MAX - 1, 1 << 63, 1 << 32, ceiling] {
        let want = if count > ceiling {
            usize::MAX
        } else {
            usize::try_from(count).map_err(text)?
        };
        assert_eq!(narrow(count), want, "narrowing {count}");
    }
    Ok(())
}

/// The old generator: the same xorshift64* steps, written with its own names.
struct OldRng(u64);

impl OldRng {
    /// Seed it, with the same remap of zero.
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }

    /// The next raw draw.
    fn next_u64(&mut self) -> u64 {
        let mut word = self.0;
        word ^= word >> 12;
        word ^= word << 25;
        word ^= word >> 27;
        self.0 = word;
        word.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A uniform index below `bound`, or zero when `bound` is zero.
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        if bound == 0 {
            return Ok(0);
        }
        let wide = u64::try_from(bound).map_err(text)?;
        let drawn = self.next_u64().checked_rem(wide).ok_or("an empty draw")?;
        usize::try_from(drawn).map_err(text)
    }
}

/// The confidence interval's seed is printed beside it: the same seed must draw
/// the same stream and the same resample positions as before, and a zero seed is
/// the same remapped one.
#[test]
fn sim_the_rng_stream_and_its_picks_are_the_published_ones() -> TestResult {
    let mut lcg = Lcg(0x51A7_0006);
    let mut seeds = vec![0_u64, 1, 0x5EED_1234, u64::MAX];
    for _ in 0..60 {
        seeds.push(lcg.draw());
    }
    for seed in seeds {
        let (mut mine, mut theirs) = (Rng::new(seed), OldRng::new(seed));
        let length = lcg.below(40)?.saturating_add(1);
        let sample = vector(&mut lcg, length)?;
        for step in 0..200_usize {
            if step % 2 == 0 {
                assert_eq!(
                    mine.next_u64(),
                    theirs.next_u64(),
                    "seed {seed:#x} step {step}: the stream moved"
                );
            } else {
                let picked = mine.pick(&sample).ok_or("an empty sample")?;
                let at = theirs.below(sample.len())?;
                let want = *sample.get(at).ok_or("the old pick left the sample")?;
                assert!(
                    same(picked, want),
                    "seed {seed:#x} step {step}: picked {picked:?}, the old index gave {want:?}"
                );
            }
        }
    }
    let mut empty = Rng::new(9);
    assert!(empty.pick(&[]).is_none(), "an empty sample had a pick");
    Ok(())
}

/// The old resampler, with the old quantile and the old index draw.
fn old_bootstrap(
    sample: &[f64],
    iterations: usize,
    level: f64,
    seed: u64,
) -> Result<(f64, f64), String> {
    let Some(&first) = sample.first() else {
        return Ok((f64::NAN, f64::NAN));
    };
    if sample.len() == 1 {
        return Ok((first, first));
    }
    let mut rng = OldRng::new(seed);
    let mut medians = Vec::with_capacity(iterations);
    let mut resample = vec![0.0_f64; sample.len()];
    for _ in 0..iterations {
        for slot in &mut resample {
            let at = rng.below(sample.len())?;
            *slot = *sample.get(at).ok_or("the old draw left the sample")?;
        }
        medians.push(old_quantile(&mut resample, 0.5)?);
    }
    let tail = (1.0 - level) / 2.0;
    let low = old_quantile(&mut medians.clone(), tail)?;
    let high = old_quantile(&mut medians, 1.0 - tail)?;
    Ok((low, high))
}

/// The interval a run prints for a seed: what the old resampler printed over
/// seeded samples, levels and iteration counts, the same not-a-number answers for
/// the empty and the zero-resample cases, and an interval inside the sample.
#[test]
fn sim_the_bootstrap_interval_is_the_one_the_old_resampler_printed() -> TestResult {
    let mut lcg = Lcg(0x51A7_0007);
    for round in 0..60_usize {
        let length = lcg.below(30)?.saturating_add(2);
        let sample = vector(&mut lcg, length)?;
        let iterations = lcg.below(300)?.saturating_add(1);
        let level = *[0.5, 0.9, 0.95, 0.99].get(lcg.below(4)?).ok_or("no level")?;
        let seed = lcg.draw();
        let got = bootstrap_median_ci(&sample, iterations, level, seed);
        let want = old_bootstrap(&sample, iterations, level, seed)?;
        assert!(
            same(got.0, want.0) && same(got.1, want.1),
            "round {round}, seed {seed:#x}: {got:?} against {want:?}"
        );
    }
    for round in 0..60_usize {
        let length = lcg.below(30)?.saturating_add(2);
        let sample: Vec<f64> = (0..length).map(|_| lcg.unit() * 100.0).collect();
        let mut sorted = sample.clone();
        sorted.sort_by(f64::total_cmp);
        let (smallest, largest) = (
            *sorted.first().ok_or("empty sample")?,
            *sorted.last().ok_or("empty sample")?,
        );
        let seed = lcg.draw();
        let (low, high) = bootstrap_median_ci(&sample, 200, 0.95, seed);
        assert!(
            smallest <= low && low <= high && high <= largest,
            "round {round}: [{low}, {high}] is not inside [{smallest}, {largest}]"
        );
    }
    let nothing = bootstrap_median_ci(&[], 100, 0.95, 1);
    assert!(nothing.0.is_nan() && nothing.1.is_nan(), "an empty sample had an interval");
    let one = bootstrap_median_ci(&[3.5], 100, 0.95, 1);
    assert!(same(one.0, 3.5) && same(one.1, 3.5), "one sample is its own interval");
    let none_drawn = bootstrap_median_ci(&[1.0, 2.0], 0, 0.95, 1);
    assert!(
        none_drawn.0.is_nan() && none_drawn.1.is_nan(),
        "no resamples read as an interval: {none_drawn:?}"
    );
    Ok(())
}

/// An interval that contains one does not tell the engines apart; one that
/// stands on either side does; the edges at exactly one are inside.
#[test]
fn sim_parity_is_spanned_by_an_interval_that_touches_one() {
    assert!(!distinguishes_parity(0.9, 1.1), "a spanning interval distinguished");
    assert!(!distinguishes_parity(1.0, 1.0), "a point at one distinguished");
    assert!(!distinguishes_parity(1.0, 2.0), "an interval from one distinguished");
    assert!(!distinguishes_parity(0.5, 1.0), "an interval to one distinguished");
    assert!(distinguishes_parity(1.01, 1.5), "an interval above one did not");
    assert!(distinguishes_parity(0.5, 0.99), "an interval below one did not");
    assert!(
        distinguishes_parity(f64::NAN, f64::NAN),
        "a not-a-number interval claimed to span parity"
    );
}
