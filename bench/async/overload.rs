//! Overload and recovery: a baseline phase, twice-the-knee overload, then back
//! down, measuring the drain and the return to the baseline p99.
//!
//! Moved from `main.rs` for #639; the behaviour it exercised is unchanged.

use std::sync::Arc;

use lgwks_std::trace::info;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::async_stats::float;
use crate::driver::{Arrival, DepthTrace, count_arrival, intended_at, sample_queue, wait_until};
use crate::engine::{Admission, BaselineEngine, EngineBox, FacadeEngine, Side};
use crate::gate::{GateRefusal, work_units_match};
use crate::openloop::{Recorder, RecorderSet, period_nanos};
use crate::support::print_row;

// ── Overload and recovery ────────────────────────────────────────────────────

/// The length of an overload run's recovery phase: what the caller asked for, clamped.
fn recovery_window_of(shape: OverloadShape) -> Duration {
    shape.recovery_seconds.min(RECOVERY_LIMIT)
}

/// Which phase of the overload run is offering load.
///
/// An enum rather than a name compared at each use: a phase whose identity is a
/// string is a phase whose identity a typo can change, and the recovery reading
/// depends on telling the recovery phase from the other two.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PhaseLabel {
    /// Steady load below the knee: the p99 the run must come back to.
    Baseline,
    /// Twice the knee: the load that builds the queue.
    Overload,
    /// Back down below the knee: the drain and the return are measured here.
    Recovery,
}

impl PhaseLabel {
    /// The name the record carries.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Overload => "overload",
            Self::Recovery => "recovery",
        }
    }
}

/// One phase of the overload run: an offered rate and how long it holds.
#[derive(Clone, Copy)]
pub(crate) struct Phase {
    /// What this phase is.
    pub(crate) label: PhaseLabel,
    /// Arrivals per second this phase offers.
    pub(crate) offered_rate: u64,
    /// How long this phase offers load.
    pub(crate) window: Duration,
}

/// What one overload run measured.
#[derive(Debug)]
pub(crate) struct RecoveryRun {
    /// Which side ran.
    pub(crate) side: Side,
    /// The in-flight ceiling the run held.
    pub(crate) bound: usize,
    /// The p99 the side served at 0.5× the knee, before any overload.
    pub(crate) baseline_p99_nanos: u64,
    /// The offered rate the overload ran at.
    pub(crate) overload_rate: u64,
    /// Deepest queue the overload reached, in arrivals.
    pub(crate) overload_peak_queue: usize,
    /// Wall time from the overload's last arrival until nothing was in flight.
    pub(crate) drain: Duration,
    /// Wall time from the overload's last arrival until a whole window's p99 was back
    /// inside the baseline's.
    pub(crate) recovered: Duration,
    /// The p99 of the first window that was back inside the baseline.
    pub(crate) recovered_p99_nanos: u64,
    /// Arrivals the whole run offered.
    pub(crate) offered: u64,
    /// Arrivals the door admitted.
    pub(crate) admitted: u64,
    /// Arrivals the door refused.
    pub(crate) refused: u64,
    /// Admitted bodies that ran to completion.
    pub(crate) completed: u64,
    /// Work units the bodies' own counter holds.
    pub(crate) work_units: u64,
}

/// How long one recovery window offers load before its p99 is read.
///
/// A window has to be long enough to hold enough samples for a p99 to mean anything
/// and short enough that "back to baseline" is a time a reader can act on. 500 ms at
/// the recovery rate is several thousand samples on this host and is bounded above by
/// the run itself rather than by a timer.
const RECOVERY_WINDOW: Duration = Duration::from_millis(500);

/// The fewest samples a recovery window must hold before its p99 is read.
///
/// Below this a window's p99 is the maximum of a handful of samples, and a run that
/// reported it as a recovery would be reporting noise as a measurement.
const RECOVERY_MIN_SAMPLES: u64 = 64;

/// How long the recovery phase may run before the run reports it did not recover.
///
/// The overload left a queue behind; draining it is bounded work, and an unbounded
/// wait for a p99 that never returns would turn a slow host into a hung rig. It is
/// applied as a **clamp on the caller's recovery window** rather than as a timer of its
/// own, because a second timer beside the phase's own window would be a second place for
/// the two to disagree about when the phase ends.
const RECOVERY_LIMIT: Duration = Duration::from_secs(120);

/// The shape of one overload-and-recovery run, shared by both of its functions.
///
/// One struct rather than six parameters repeated across two signatures: the two
/// functions that take it differ only in whether they drive one side or both, and a
/// six-name list duplicated in two signatures is two places for a phase window to drift.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OverloadShape {
    /// The in-flight ceiling, which is a parameter because the recovery time is a property
    /// of the ceiling a reader chose and not of the runtime.
    pub(crate) bound: usize,
    /// The rate the run treats as the knee: the recovery phase offers half of it and the
    /// overload phase twice it.
    pub(crate) knee_rate: u64,
    /// The service cost each body runs, resolved once by `body_for_bound`.
    pub(crate) body_micros: u64,
    /// How long the baseline phase offers 0.5x the knee.
    pub(crate) baseline_window: Duration,
    /// How long the overload phase offers 2x the knee.
    pub(crate) overload_window: Duration,
    /// How long the recovery phase offers 0.5x the knee again. Its own length, because the
    /// two phases measure different things: the baseline only has to hold enough samples
    /// for one p99, while the recovery has to outlast the queue the overload built. A 30 s
    /// overload at 2x the knee, dropped to 0.5x, drains its backlog at (capacity - 0.5x
    /// knee) a second — about 51 s at bound 64 — so a recovery window shorter than that
    /// reports a recovery that had not happened yet.
    pub(crate) recovery_seconds: Duration,
}

/// Everything one overload run carries from phase to phase: the engine, the counters
/// and the readings the phases hand to one another.
struct Run {
    /// Which side this run drives.
    side: Side,
    /// The in-flight ceiling.
    bound: usize,
    /// The rate the overload phase offers.
    overload_rate: u64,
    /// The engine under test.
    engine: EngineBox,
    /// The counter every body's work unit bumps.
    work: Arc<AtomicU64>,
    /// The recorder shards the bodies write their latency into.
    recorders: RecorderSet,
    /// The queue-depth trace of the arrivals so far.
    depth: DepthTrace,
    /// The service cost each body runs.
    body_micros: u64,
    /// Arrivals offered across all phases.
    offered: u64,
    /// Arrivals admitted across all phases.
    admitted: u64,
    /// Arrivals refused across all phases.
    refused: u64,
    /// The p99 the baseline phase read.
    baseline_p99: u64,
    /// The instant the overload stopped offering: every recovery reading is measured
    /// from here, so "back to baseline" includes the drain rather than starting after
    /// it.
    overload_stopped: Instant,
    /// Deepest queue the overload reached.
    overload_peak_queue: usize,
    /// How long the drain after the overload took.
    drain: Duration,
    /// How long until a whole window's p99 was back inside the baseline's.
    recovered: Duration,
    /// The p99 of that window, or `0` while none has been.
    recovered_p99: u64,
}

impl Run {
    /// A run of `side` at `bound`, with nothing offered yet.
    fn new(side: Side, shape: OverloadShape, overload_rate: u64) -> Self {
        let bound = shape.bound;
        let engine = match side {
            Side::Facade => EngineBox::Facade(FacadeEngine::new(bound, Admission::Backpressure)),
            Side::Baseline => {
                EngineBox::Baseline(BaselineEngine::new(bound, Admission::Backpressure))
            }
        };
        Self {
            side,
            bound,
            overload_rate,
            engine,
            work: Arc::new(AtomicU64::new(0)),
            recorders: RecorderSet::new(),
            depth: DepthTrace::new(),
            body_micros: shape.body_micros,
            offered: 0,
            admitted: 0,
            refused: 0,
            baseline_p99: 0,
            overload_stopped: Instant::now(),
            overload_peak_queue: 0,
            drain: Duration::ZERO,
            recovered: Duration::ZERO,
            recovered_p99: 0,
        }
    }

    /// Offer one phase's arrivals until its window ends, and return how many it offered.
    async fn offer(&mut self, phase: Phase) -> u64 {
        let period = period_nanos(phase.offered_rate);
        let t0 = Instant::now();
        // **The arrival index restarts at every phase**, while the tallies do not.
        //
        // The schedule is `phase_t0 + index x period` and `phase_t0` is this phase's
        // start, so a *cumulative* index would place every arrival in a later phase that
        // far into its future: after a 30 s overload at 20,000/s the cumulative index was
        // 357,726, and the recovery phase — which offers at 5,000/s, so one arrival every
        // 200 us — scheduled its first arrival 71.5 s ahead. The phase offered exactly one
        // arrival in its five seconds, its window never reached `RECOVERY_MIN_SAMPLES`,
        // and the run reported "the p99 did not return to the baseline". The engine had
        // recovered; the rig had stopped offering.
        let mut phase_offered = 0_u64;
        while t0.elapsed() < phase.window {
            self.engine.reap();
            let Some(intended) = intended_at(t0, phase_offered, period) else {
                lgwks_std::trace::debug!(
                    "offer: the schedule passed the last instant the clock holds"
                );
                break;
            };
            wait_until(intended).await;
            phase_offered = phase_offered.saturating_add(1);
            self.offered = self.offered.saturating_add(1);
            let arrival = Arrival::mint(&self.work, &self.recorders, intended, self.body_micros);
            let placed = self.engine.admit(arrival).await;
            count_arrival(placed, &mut self.admitted, &mut self.refused);
            let Some(next_intended) = intended_at(t0, phase_offered, period) else {
                lgwks_std::trace::debug!(
                    "offer: the next arrival passed the last instant the clock holds"
                );
                break;
            };
            sample_queue(
                Instant::now(),
                next_intended,
                period,
                self.engine.in_flight(),
                &mut self.depth,
            );
            self.watch(phase.label, t0);
        }
        phase_offered
    }

    /// What each phase watches for after an arrival.
    fn watch(&mut self, label: PhaseLabel, t0: Instant) {
        match label {
            PhaseLabel::Overload => {
                self.overload_peak_queue = self.overload_peak_queue.max(self.depth.peak);
            }
            // The baseline phase has nothing to watch for: it is the reading the
            // other two are compared against.
            PhaseLabel::Baseline => {}
            PhaseLabel::Recovery => self.watch_recovery(t0),
        }
    }

    /// The recovery phase watches for the one fact it is measuring: a whole window has
    /// served a p99 inside the baseline's. The window is bounded by the phase's own end,
    /// which `RECOVERY_LIMIT` clamps, so a host that never recovers reports that rather
    /// than hanging.
    ///
    /// **It does not wait for an empty engine.** That condition was here and it is
    /// unsatisfiable by construction: the phase keeps offering load at `0.5x` the knee, so
    /// the engine is never idle and the check could never fire. The drain is measured
    /// separately and timed, immediately after the overload stops, and *including* the
    /// drain in this reading is the whole point of measuring recovery from
    /// `overload_stopped` — so requiring the engine to be empty as well made the one
    /// reading that should include the drain the one reading that excluded it.
    fn watch_recovery(&mut self, t0: Instant) {
        if self.recovered_p99 != 0 || t0.elapsed() < RECOVERY_WINDOW {
            return;
        }
        let window = Recorder::merged(self.recorders.shards());
        // A window below `RECOVERY_MIN_SAMPLES` has a p99 that is the maximum of a
        // handful of samples; reading it as "recovered" would report noise as a
        // measurement, so the window is discarded and the next one is read instead.
        let window_p99 = if window.count() >= RECOVERY_MIN_SAMPLES {
            window.quantile_nanos(0.99)
        } else {
            0
        };
        if window_p99 != 0 && window_p99 <= self.baseline_p99 {
            self.recovered_p99 = window_p99;
            self.recovered = Instant::now().saturating_duration_since(self.overload_stopped);
        }
        self.recorders.reset();
    }

    /// Read one finished phase: record what it measured and, after the overload, drain.
    async fn close(&mut self, phase: Phase, phase_offered: u64) {
        let p99 = Recorder::merged(self.recorders.shards()).quantile_nanos(0.99);
        match phase.label {
            PhaseLabel::Baseline => {
                self.baseline_p99 = p99;
                info!(
                    "  baseline  {} offered  {} admitted  p99 {:.3} ms",
                    phase_offered,
                    self.admitted,
                    float(p99) / 1_000_000.0
                );
            }
            PhaseLabel::Overload => {
                info!(
                    "  overload  {} offered  {} admitted  {} refused  p99 {:.3} ms  peak \
                     queue {}",
                    phase_offered,
                    self.admitted,
                    self.refused,
                    float(p99) / 1_000_000.0,
                    self.overload_peak_queue
                );
                // Drain from here, timed: the overload's queue is what has to go.
                self.overload_stopped = Instant::now();
                let drain_started = self.overload_stopped;
                self.engine.drain().await;
                self.drain = drain_started.elapsed();
            }
            PhaseLabel::Recovery => self.report_recovery(phase.window),
        }
        if phase.label != PhaseLabel::Recovery {
            self.recorders.reset();
        }
    }

    /// Say whether the recovery phase saw the p99 come back.
    fn report_recovery(&self, window: Duration) {
        if self.recovered_p99 == 0 {
            info!(
                "  recovery  drained in {:.3} ms  p99 did NOT return to the baseline \
                 {:.3} ms within the {} s phase — reported as not recovered rather \
                 than as a number",
                self.drain.as_secs_f64() * 1_000.0,
                float(self.baseline_p99) / 1_000_000.0,
                window.as_secs()
            );
        } else {
            info!(
                "  recovery  drained in {:.3} ms  p99 back to baseline after {:.3} ms \
                 ({} ms inside)",
                self.drain.as_secs_f64() * 1_000.0,
                self.recovered.as_secs_f64() * 1_000.0,
                float(self.recovered_p99) / 1_000_000.0
            );
        }
    }

    /// Drain what is left, refuse a run that lost or duplicated a body, and report.
    async fn finish(mut self) -> Result<RecoveryRun, GateRefusal> {
        self.engine.drain().await;
        let (completed, cancelled, aborted) = self.engine.terminals();
        if cancelled != 0 || aborted != 0 {
            let refusal = Err(GateRefusal::Dropped {
                label: format!("{} overload run", self.side.as_str()),
                cancelled,
                aborted,
            });
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "overload_run: returning an error to the caller");
            return refusal;
        }
        let run = RecoveryRun {
            side: self.side,
            bound: self.bound,
            baseline_p99_nanos: self.baseline_p99,
            overload_rate: self.overload_rate,
            overload_peak_queue: self.overload_peak_queue,
            drain: self.drain,
            recovered: self.recovered,
            recovered_p99_nanos: self.recovered_p99,
            offered: self.offered,
            admitted: self.admitted,
            refused: self.refused,
            completed,
            work_units: self.work.load(Ordering::SeqCst),
        };
        // The same conservation gate as every other run, on the same counters.
        RecoveryRun::conserved(&run)?;
        Ok(run)
    }
}

/// Drive one side through a baseline phase, an overload phase and a recovery phase,
/// and report what it took to come back.
///
/// The phases are the issue's: a steady baseline at 0.5× the knee, then 2× the knee
/// long enough to build a queue, then back down to 0.5×. Two readings come out: how
/// long the drain took, and how long until a whole window's p99 was back inside the
/// baseline's. The conservation counters come from the same gate as every other run,
/// so "nothing was lost or duplicated while it recovered" is checked rather than
/// assumed.
async fn overload_run(side: Side, shape: OverloadShape) -> Result<RecoveryRun, GateRefusal> {
    let half = shape.knee_rate.div_euclid(2).max(1);
    let twice = shape.knee_rate.saturating_mul(2);
    let recovery_window = recovery_window_of(shape);
    let phases = [
        Phase {
            label: PhaseLabel::Baseline,
            offered_rate: half,
            window: shape.baseline_window,
        },
        Phase {
            label: PhaseLabel::Overload,
            offered_rate: twice,
            window: shape.overload_window,
        },
        Phase {
            label: PhaseLabel::Recovery,
            offered_rate: half,
            window: recovery_window,
        },
    ];

    info!(
        "\n{} at bound {}: baseline {} s at {half}/s, overload {} s at {twice}/s, \
         recovery {} s at {half}/s",
        side.as_str(),
        shape.bound,
        shape.baseline_window.as_secs(),
        shape.overload_window.as_secs(),
        recovery_window.as_secs()
    );

    let mut run = Run::new(side, shape, twice);
    for phase in phases {
        let phase_offered = run.offer(phase).await;
        run.close(phase, phase_offered).await;
    }
    run.finish().await
}

impl RecoveryRun {
    /// Every arrival was admitted or refused, every admitted body completed, and the
    /// bodies' own work counter agrees — the property "nothing was lost or duplicated
    /// while it recovered" is a check on, not a claim about, the run.
    fn conserved(run: &RecoveryRun) -> Result<(), GateRefusal> {
        let broken = if run.admitted.saturating_add(run.refused) != run.offered {
            Some(GateRefusal::Unaccounted {
                label: run.side.as_str().to_owned(),
                offered: run.offered,
                admitted: run.admitted,
                refused: run.refused,
            })
        } else if run.completed != run.admitted {
            Some(GateRefusal::Incomplete {
                label: run.side.as_str().to_owned(),
                completed: run.completed,
                admitted: run.admitted,
            })
        } else {
            None
        };
        if let Some(refusal) = broken {
            let refusal = Err(refusal);
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "conserved: returning an error to the caller");
            return refusal;
        }
        work_units_match(
            "overload and recovery",
            run.completed,
            run.work_units,
            "bodies",
        )
    }
}

/// Drive the overload-and-recovery run on both sides at one bound.
pub(crate) async fn overload_and_recovery(
    shape: OverloadShape,
    json: Option<&str>,
) -> Result<Option<crate::Report>, GateRefusal> {
    let OverloadShape {
        bound,
        knee_rate,
        body_micros: _,
        baseline_window,
        overload_window,
        recovery_seconds: _,
    } = shape;
    info!(
        "overload and recovery — {baseline_window:?} baseline, {overload_window:?} at 2x the knee, \
         then {:?} back down",
        recovery_window_of(shape)
    );
    info!("drain time and time-to-baseline-p99 are both measured, and the conservation gate");
    info!("checks that nothing was lost or duplicated on either side of the transition\n");

    let mut rows = Vec::new();
    for side in Side::ALL {
        let run = overload_run(side, shape).await?;
        print_row(&[
            side.as_str().to_owned(),
            bound.to_string(),
            format!("{:.3} ms", float(run.baseline_p99_nanos) / 1_000_000.0),
            run.overload_rate.to_string(),
            run.overload_peak_queue.to_string(),
            format!("{:.1} ms", run.drain.as_secs_f64() * 1_000.0),
            format!("{:.1} ms", run.recovered.as_secs_f64() * 1_000.0),
            run.offered.to_string(),
            run.admitted.to_string(),
            run.completed.to_string(),
        ]);
        rows.push(run);
    }

    if let Some(path) = json {
        let body = format!(
            "{{\"tool\":\"lgwks-bench-async-overload\",\"bound\":{bound},\
              \"knee_offered_rate\":{knee_rate},\"baseline_window_ms\":{},\
              \"overload_window_ms\":{},\"recovery_window_ms\":{},\
              \"runs\":[\n{}\n]}}",
            baseline_window.as_millis(),
            overload_window.as_millis(),
            recovery_window_of(shape).as_millis(),
            rows.iter()
                .map(recovery_json)
                .collect::<Vec<_>>()
                .join(",\n")
        );
        return Ok(Some(crate::Report::new(path, body)));
    }
    Ok(None)
}

/// One overload run as a results-file row.
fn recovery_json(run: &RecoveryRun) -> String {
    format!(
        "{{\"side\":\"{}\",\"bound\":{},\"baseline_p99_nanos\":{},\"overload_offered_rate\":{},\
          \"overload_peak_queue\":{},\"drain_millis\":{},\"recovered_millis\":{},\"phase\":\"{}\",\
          \"recovered_p99_nanos\":{},\"offered\":{},\"admitted\":{},\"refused\":{},\
          \"completed\":{},\"work_units\":{}}}",
        run.side.as_str(),
        run.bound,
        run.baseline_p99_nanos,
        run.overload_rate,
        run.overload_peak_queue,
        run.drain.as_millis(),
        run.recovered.as_millis(),
        PhaseLabel::Recovery.as_str(),
        run.recovered_p99_nanos,
        run.offered,
        run.admitted,
        run.refused,
        run.completed,
        run.work_units
    )
}

#[cfg(test)]
mod tests {
    /// The overload mode returns its report and `main` runs it through `block_on_report`,
    /// which writes the file once the runtime has stopped. Run through `block_on_mode`,
    /// whose body must return `()`, the rig did not compile on main (E0271, #1287).
    #[test]
    fn the_overload_report_is_written_after_the_runtime_stops()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("lgwks-overload-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("overload.json");
        let named = path.to_str().ok_or("temp path is not UTF-8")?.to_owned();
        let run = crate::block_on_report(Some(1), || async move {
            Ok::<_, std::io::Error>(Some(crate::Report::new(
                &named,
                "{\"mode\":\"overload\"}".to_owned(),
            )))
        });
        let written = run.and_then(|()| std::fs::read_to_string(&path).map_err(Into::into));
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(
            written?, "{\"mode\":\"overload\"}",
            "the report lands whole at its --json path"
        );
        Ok(())
    }
}
