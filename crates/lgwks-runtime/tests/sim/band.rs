//! The seed bands every simulation family sweeps.
//!
//! A file of its own so a family that needs only the bands and the generator —
//! `sim_review_path`, its own binary for the saturation lane — includes exactly
//! that, and not the journal rig and network the rest of the substrate carries.

/// A seed band: the seeds one declared test sweeps.
///
/// A band rather than a single seed so that a test is a *sweep* and not a
/// point sample, and a band rather than every seed so that a failure names the
/// band and the offending seed is recovered from the recorded trace. The union
/// of the bands is a contiguous sweep of the whole space, so no seed is
/// quietly untested because of how the bands were cut.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Band {
    /// The first seed, inclusive.
    pub first: u64,
    /// How many seeds the band covers.
    pub count: u64,
}

impl Band {
    /// A band of `count` seeds starting at `first`.
    pub(crate) const fn new(first: u64, count: u64) -> Self {
        Self { first, count }
    }

    /// Every seed in the band.
    pub(crate) fn seeds(&self) -> impl Iterator<Item = u64> + '_ {
        self.first..self.first.saturating_add(self.count)
    }
}

/// How many seeds one numbered band holds.
const BAND_WIDTH: u64 = 8;

/// The `index`th band of eight seeds. Neighbouring indices never share a seed,
/// so two families registered on two numbers sweep different ones (#401).
pub(crate) const fn band_of(index: u64) -> Band {
    Band::new(index.saturating_mul(BAND_WIDTH), BAND_WIDTH)
}
