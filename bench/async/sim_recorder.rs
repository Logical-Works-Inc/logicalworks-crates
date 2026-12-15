//! The latency recorder's own contract, apart from the open-loop schedule it serves.
//!
//! The open-loop family in `sim_openloop.rs` proves the schedule and the replay; this
//! family proves the instrument those runs read their percentiles from: every sample
//! lands in its bucket, a sample past the ceiling is counted rather than lost, and the
//! sharded path the live driver records through equals the single-shard path.

use crate::openloop::{Histogram, Recorder, RecorderSet, slot_of, slot_range, slot_value};

#[test]
fn sim_a_recorder_reports_the_percentiles_it_was_given() {
    // The recorder's own contract: every value it is handed must come back inside
    // its bucket, and the quantiles must be ordered. The tolerance is the
    // documented `1 / SUB_BUCKETS` quantization bound plus one nanosecond, not a
    // number picked to make this pass.
    let recorder = Recorder::new();
    let mut values: Vec<u64> = Vec::new();
    for index in 0..2_000_u64 {
        let value = 40_u64
            .saturating_add(index.saturating_mul(977))
            .saturating_add((index % 7) * 13);
        values.push(value);
        recorder.record(value);
    }
    let histogram = Histogram::of_one(&recorder);
    assert_eq!(histogram.count(), 2_000, "every recorded sample is counted");
    for value in &values {
        let slot = slot_of(*value);
        let (low, high) = slot_range(slot);
        assert!(
            *value >= low && *value <= high,
            "{value}ns landed in the bucket for [{low}, {high}]"
        );
        let reported = slot_value(slot);
        let error = reported.abs_diff(*value);
        assert!(
            error <= 1 + value / crate::openloop::SUB_BUCKETS as u64,
            "{value}ns reported as {reported}ns: the quantization bound is \
             1/SUB_BUCKETS plus a nanosecond, got an error of {error}ns"
        );
    }
    let (p50, p95, p99) = histogram.percentiles_nanos();
    assert!(
        p50 <= p95 && p95 <= p99,
        "quantiles are not ordered: {p50}, {p95}, {p99}"
    );
    assert!(
        p50 >= histogram.min_nanos() && p99 <= histogram.max_nanos(),
        "the quantiles fell outside the observed range: min {}ns, p50 {p50}ns, \
         p99 {p99}ns, max {}ns",
        histogram.min_nanos(),
        histogram.max_nanos()
    );
}

#[test]
fn sim_a_sample_past_the_ceiling_lands_in_the_top_bucket() {
    // The defect #639's first CPU sweep found: the value clamp mapped the
    // ceiling itself one slot past the bucket array, so a workload queueing
    // past 34 s aborted the run in the recorder instead of reporting the
    // queue. Every `u64` has a bucket, and a sample past the ceiling is
    // counted in `clamped` and lands in the top one.
    use crate::openloop::{CEILING_NANOS, SLOTS};
    assert_eq!(
        slot_of(u64::MAX),
        SLOTS - 1,
        "the largest sample must land in the top bucket, not past the array"
    );
    assert_eq!(
        slot_of(CEILING_NANOS),
        SLOTS - 1,
        "the ceiling itself must land in the top bucket, not past the array"
    );
    let recorder = Recorder::new();
    recorder.record(CEILING_NANOS.saturating_add(1));
    recorder.record(u64::MAX);
    recorder.record(1);
    let histogram = Histogram::of_one(&recorder);
    assert_eq!(histogram.count(), 3, "every sample is counted");
    assert_eq!(
        histogram.clamped(),
        2,
        "the two samples past the ceiling are counted as clamped"
    );
    assert_eq!(
        histogram.max_nanos(),
        CEILING_NANOS,
        "the maximum is the clamped ceiling, not a wrapped slot"
    );
    assert_eq!(
        histogram.quantile_nanos(1.0),
        slot_value(SLOTS - 1),
        "the top quantile reads the top bucket"
    );
}

#[test]
fn sim_a_sharded_recorder_equals_an_unsharded_one() {
    // The live driver records through 16 shards from every worker thread. A merge
    // that lost or double-counted a bucket would quietly move a p99, so the
    // sharded path is compared against the single-shard path on the same values.
    let set = RecorderSet::new();
    let mut sorted: Vec<u64> = Vec::new();
    for index in 0..4_096_u64 {
        let value = 1_u64.saturating_add((index % 97) * 1_003);
        set.take().record(value);
        sorted.push(value);
    }
    sorted.sort_unstable();
    let merged = Recorder::merged(set.shards());
    assert_eq!(
        merged.count(),
        4_096,
        "the merge lost or duplicated samples"
    );
    let want_median = sorted[sorted.len() / 2];
    let got_median = merged.quantile_nanos(0.50);
    assert!(
        got_median.abs_diff(want_median) <= want_median / crate::openloop::SUB_BUCKETS as u64 + 1,
        "the merged median {got_median}ns is not within the quantization bound of \
         the sorted median {want_median}ns"
    );
    assert_eq!(
        merged.min_nanos(),
        sorted[0],
        "the merge must report the exact minimum, not a bucketed one"
    );
    assert_eq!(
        merged.max_nanos(),
        sorted[sorted.len() - 1],
        "the merge must report the exact maximum, not a bucketed one"
    );
}
