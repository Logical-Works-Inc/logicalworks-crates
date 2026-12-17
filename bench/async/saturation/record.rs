//! The saturation sweep's results file: one row per point, one row per bound, and the
//! header that carries the settings the sweep ran under.

use lgwks_std::trace::info;

use super::{MAX_OFFERED_RATE, SweepRun};
use crate::gate::{BUDGET_EXTRA_BODIES, SLO_P99_NANOS, SideRun};
use crate::support::{BodyKind, worker_and_core_cells};

/// Write the sweep's results rows, if a path was given.
///
/// A write failure is reported rather than propagated: the measurement has already
/// been made and printed, and refusing the whole run because the record could not be
/// filed would throw away the numbers in order to complain about the filing.
pub(crate) fn write_sweep_json(
    json: Option<&str>,
    sweep: &SweepRun,
    bounds: &[String],
    rows: &[String],
) {
    let Some(path) = json else {
        return;
    };
    let SweepRun {
        admission,
        window,
        capacity_target,
        body_override,
        body_kind,
        cpu_ns_per_round,
        cpu_rounds_override,
        workers,
    } = *sweep;
    let (workers, cores) = worker_and_core_cells(workers);
    let kind = match body_kind {
        BodyKind::Timer => "timer",
        BodyKind::Cpu => "cpu",
    };
    let body = format!(
        "{{\"tool\":\"lgwks-bench-async-saturation\",\"door\":\"{}\",\
          \"window_seconds\":{},\"capacity_target_per_second\":{capacity_target},\
          \"body_micros_override\":{body_override},\"body_kind\":\"{kind}\",\
          \"cpu_ns_per_round\":{cpu_ns_per_round:.3},\"cpu_rounds_override\":{cpu_rounds_override},\
          \"max_offered_rate\":{MAX_OFFERED_RATE},\
          \"runtime_workers\":{},\"host_cores_visible\":{},\
          \"declared_capacity_note\":\"a point's declared capacity is bound * 1000000 / \
          body_micros arrivals per second, and the body cost is derived per bound to reach \
          capacity_target_per_second; the measured knee is read from the points, not from \
          this arithmetic\",\"slo_p99_floor_nanos\":{SLO_P99_NANOS},\
          \"slo_extra_bodies\":{BUDGET_EXTRA_BODIES},\
          \"bounds\":[\n{}\n],\"points\":[\n{}\n]}}",
        admission.as_str(),
        window.as_secs(),
        workers,
        cores,
        bounds.join(",\n"),
        rows.join(",\n")
    );
    match std::fs::write(path, body) {
        Ok(()) => info!("wrote {path}"),
        Err(error) => info!("could not write {path}: {error}"),
    }
}

/// One sweep point as a results-file row.
pub(crate) fn sweep_json(run: &SideRun) -> String {
    let (p50, p95, p99) = run.histogram.percentiles_nanos();
    let rss = match run.rss_bytes {
        Some(bytes) => bytes.to_string(),
        None => "null".to_owned(),
    };
    format!(
        "{{\"bound\":{},\"side\":\"{}\",\"door\":\"{}\",\"offered_rate\":{},\"body_micros\":{},\
          \"offered\":{},\
          \"admitted\":{},\"refused\":{},\"completed\":{},\"cancelled\":{},\"aborted\":{},\
          \"work_units\":{},\"refusal_rate\":{},\"p50_nanos\":{p50},\"p95_nanos\":{p95},\
          \"p99_nanos\":{p99},\"max_nanos\":{},\"mean_nanos\":{},\"peak_queue\":{},\
          \"mean_queue\":{},\"max_lag_millis\":{},\"drain_millis\":{},\
          \"throughput_per_second\":{},\"p99_budget_nanos\":{},\"within_slo\":{},\"min_nanos\":{},\
          \"clamped_samples\":{},\"rss_bytes\":{rss},\"rss_source\":\"{}\"}}",
        run.bound,
        run.side.as_str(),
        run.admission.as_str(),
        run.offered_rate,
        run.body_micros,
        run.offered,
        run.admitted,
        run.refused,
        run.completed,
        run.cancelled,
        run.aborted,
        run.work_units,
        run.refusal_rate(),
        run.histogram.max_nanos(),
        run.histogram.mean_nanos(),
        run.depth.peak,
        run.depth.mean(),
        run.max_lag.as_millis(),
        run.drain.as_millis(),
        run.throughput_per_second(),
        run.p99_budget_nanos(),
        run.within_slo(),
        run.histogram.min_nanos(),
        run.histogram.clamped(),
        run.rss_source
    )
}
