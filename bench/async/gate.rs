//! The fairness gate and the open-loop conservation gate: the tally comparison
//! both sides must pass, and the checks that stand in for it once the two sides
//! legitimately diverge past the knee.
//!
//! Moved from `main.rs` for #639; the behaviour it exercised is unchanged.

use std::time::Duration;

use crate::async_stats::float;
use crate::driver::DepthTrace;
use crate::engine::{Admission, Side};
use crate::openloop::Histogram;
use crate::support::Tally;
// ── The fairness gate ────────────────────────────────────────────────────────

/// Whether two tallies describe the same work, with the field that diverged when they do not.
///
/// A `bool` would let a caller print a ratio on unequal work; a `Result` carrying the
/// [`Mismatch`] makes the refusal name the exact field that diverged, which is what a
/// reader needs to know whether the run measured anything.
pub(crate) fn fair(left: &Tally, right: &Tally) -> Result<(), Mismatch> {
    let fields = [
        ("placed", left.placed, right.placed),
        ("completed", left.completed, right.completed),
        ("cancelled", left.cancelled, right.cancelled),
        ("aborted", left.aborted, right.aborted),
        ("refused", left.refused, right.refused),
        ("work units", left.work_units, right.work_units),
    ];
    let Some((field, facade, baseline)) = fields
        .into_iter()
        .find(|&(_, facade, baseline)| facade != baseline)
    else {
        return Ok(());
    };
    let refusal = Err(Mismatch {
        field,
        facade,
        baseline,
    });
    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "fair: returning an error to the caller");
    refusal
}

/// The one tally field on which the facade and the baseline did different work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mismatch {
    /// The field that diverged.
    pub(crate) field: &'static str,
    /// The facade's count.
    pub(crate) facade: u64,
    /// The baseline's count.
    pub(crate) baseline: u64,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: facade {} vs baseline {}",
            self.field, self.facade, self.baseline
        )
    }
}

impl std::error::Error for Mismatch {}

/// Why a gate refused a run: one variant per broken rule, each naming the run.
#[derive(Debug)]
pub(crate) enum GateRefusal {
    /// The two sides of a pair that admitted everything did different work.
    Unfair {
        /// The run the pair measured.
        label: String,
        /// The field that diverged.
        source: Mismatch,
    },
    /// The bodies and the accounting disagree about how much ran.
    WorkUnits {
        /// The run.
        label: String,
        /// Units the bodies recorded.
        work_units: u64,
        /// Units the accounting completed.
        completed: u64,
        /// What one unit is: bodies or tasks.
        noun: &'static str,
    },
    /// An arrival was lost or counted twice.
    Unaccounted {
        /// The run.
        label: String,
        /// Arrivals offered.
        offered: u64,
        /// Arrivals admitted.
        admitted: u64,
        /// Arrivals refused.
        refused: u64,
    },
    /// Admitted bodies did not all complete.
    Incomplete {
        /// The run.
        label: String,
        /// Bodies that completed.
        completed: u64,
        /// Bodies admitted.
        admitted: u64,
    },
    /// Admitted arrivals did not all reach a terminal state.
    NotTerminal {
        /// The run.
        label: String,
        /// Arrivals in a terminal state.
        terminal: u64,
        /// Arrivals admitted.
        admitted: u64,
    },
    /// Tasks were still in flight after the drain.
    InFlight {
        /// The run.
        label: String,
        /// Tasks left in flight.
        in_flight: u64,
    },
    /// A tier never had all its tasks in flight at once.
    NotConcurrent {
        /// The run.
        label: String,
        /// Tasks in flight at the peak.
        reached: u64,
        /// Tasks the tier placed.
        tier: usize,
        /// How long the tier had to admit them.
        within: Duration,
        /// The ceiling the engine admitted under.
        ceiling: usize,
    },
    /// An overload run cancelled or aborted a body, so work was dropped.
    Dropped {
        /// The run.
        label: String,
        /// Bodies cancelled.
        cancelled: u64,
        /// Bodies aborted.
        aborted: u64,
    },
    /// A warm-up round measured zero time, so the clock or the side is broken.
    WarmUpZero {
        /// The scenario.
        label: String,
    },
    /// The facade's tally changed between rounds of the same scenario.
    TallyDrift {
        /// The scenario and round.
        label: String,
        /// The tally of the first round.
        first: Tally,
        /// The tally of this round.
        then: Tally,
    },
    /// The gate accepted a side that stops draining.
    MutantAccepted {
        /// The mutant's tally.
        mutant: Tally,
        /// The honest side's tally.
        honest: Tally,
    },
    /// The gate refused the mutant on a field that does not count work.
    MutantWrongReason(Mismatch),
}

impl std::fmt::Display for GateRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Unfair { ref label, .. } => {
                write!(f, "{label}: the two sides did different work")
            }
            Self::WorkUnits {
                ref label,
                work_units,
                completed,
                noun,
            } => write!(
                f,
                "{label}: {work_units} work units for {completed} completed {noun} — the bodies \
                 and the accounting disagree about how much ran"
            ),
            Self::Unaccounted {
                ref label,
                offered,
                admitted,
                refused,
            } => write!(
                f,
                "{label}: offered {offered}, admitted {admitted} plus refused {refused} is {} — \
                 an arrival was lost or counted twice",
                admitted.saturating_add(refused)
            ),
            Self::Incomplete {
                ref label,
                completed,
                admitted,
            } => write!(
                f,
                "{label}: {completed} of {admitted} admitted bodies completed — work was lost or \
                 duplicated"
            ),
            Self::NotTerminal {
                ref label,
                terminal,
                admitted,
            } => write!(
                f,
                "{label}: {terminal} of {admitted} admitted arrivals reached a terminal state"
            ),
            Self::InFlight {
                ref label,
                in_flight,
            } => {
                write!(
                    f,
                    "{label}: {in_flight} tasks still in flight after the drain"
                )
            }
            Self::NotConcurrent {
                ref label,
                reached,
                tier,
                within,
                ceiling,
            } => write!(
                f,
                "{label}: reached {reached} of {tier} tasks in flight within {within:?} under a \
                 ceiling of {ceiling}"
            ),
            Self::Dropped {
                ref label,
                cancelled,
                aborted,
            } => write!(
                f,
                "{label}: {cancelled} cancelled and {aborted} aborted — the run dropped work"
            ),
            Self::WarmUpZero { ref label } => {
                write!(f, "{label}: a warm-up round measured zero time")
            }
            Self::TallyDrift {
                ref label,
                ref first,
                ref then,
            } => write!(
                f,
                "{label}: the facade's tally moved from {first:?} to {then:?} between rounds"
            ),
            Self::MutantAccepted {
                ref mutant,
                ref honest,
            } => write!(
                f,
                "the gate accepted a side that stops draining: mutant {mutant:?}, honest \
                 {honest:?}"
            ),
            Self::MutantWrongReason(ref reason) => write!(
                f,
                "the gate refused the mutant on {reason}, a field that does not count work"
            ),
        }
    }
}

impl std::error::Error for GateRefusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Unfair { ref source, .. } | Self::MutantWrongReason(ref source) => Some(source),
            Self::NotConcurrent { .. }
            | Self::Dropped { .. }
            | Self::WarmUpZero { .. }
            | Self::TallyDrift { .. }
            | Self::MutantAccepted { .. }
            | Self::WorkUnits { .. }
            | Self::Unaccounted { .. }
            | Self::Incomplete { .. }
            | Self::NotTerminal { .. }
            | Self::InFlight { .. } => None,
        }
    }
}

/// The floor of the p99 budget a knee is declared against.
///
/// A declared number rather than a discovered one, because "the knee" is only meaningful
/// against a service level: the same curve read against a 10 ms budget and a 1 s budget has
/// two different knees. 50 ms is the estate's standing budget for a request-shaped
/// interaction, and it is named on every table that uses it, so a reader can re-declare the
/// knee against another budget from the same rows.
///
/// It is a **floor**, not the whole rule: [`SideRun::p99_budget_nanos`] also allows one
/// further body's worth of queueing, because the sweep scales the body cost per bound and a
/// 50 ms ceiling would otherwise be smaller than one service time at the wide bounds.
pub(crate) const SLO_P99_NANOS: u64 = 50_000_000;

/// The same floor in whole milliseconds, which is the unit every table prints it in.
///
/// Derived from [`SLO_P99_NANOS`] rather than typed a second time: the table read
/// `50000000 ms` for a 50 ms budget when a message interpolated the nanosecond
/// constant beside a `ms` label, and a second literal would be the same defect
/// waiting for the next edit.
pub(crate) const SLO_P99_MILLIS: u64 = SLO_P99_NANOS.div_euclid(1_000_000);

/// The floor as every table prints it: the declared budget, in the unit its
/// label names.
///
/// A function rather than a bare const in the format string, so the printed
/// spelling is something a test can call: the defect this replaces printed the
/// nanosecond constant beside a `ms` label, and a test that only compared two
/// constants passed while the table still read `50000000 ms`.
pub(crate) fn floor_label() -> String {
    format!("{SLO_P99_MILLIS} ms")
}

/// Extra service times of queueing the p99 budget allows on top of the floor.
///
/// One, and it is the standard queueing reading: below the knee an arrival waits less than
/// one body's time, above it the wait grows without bound. Stated as a multiple rather than
/// folded into the floor because it has to be re-readable at a different body cost — the
/// whole point of scaling the body per bound is that a budget in milliseconds alone cannot
/// mean the same thing at a 3.2 ms body and a 6.55 s one.
pub(crate) const BUDGET_EXTRA_BODIES: u64 = 1;

/// What one side did under one offered rate.
#[derive(Debug)]
pub(crate) struct SideRun {
    /// Which side ran.
    pub(crate) side: Side,
    /// The in-flight ceiling the run held.
    pub(crate) bound: usize,
    /// Arrivals per second the generator offered.
    pub(crate) offered_rate: u64,
    /// This run's declared service cost per body, in microseconds.
    ///
    /// Carried on the run rather than passed to the reporter because the capacity a
    /// bound's knee is read against is `bound / body_micros`: a record that printed
    /// p99s without the body cost would leave a reader unable to tell which curve the
    /// latency belonged to.
    pub(crate) body_micros: u64,
    /// How the door treats an arrival past the ceiling.
    pub(crate) admission: Admission,
    /// Arrivals the generator offered.
    pub(crate) offered: u64,
    /// Arrivals admitted to a slot.
    pub(crate) admitted: u64,
    /// Arrivals the ceiling refused.
    pub(crate) refused: u64,
    /// Arrivals whose body ran to completion.
    pub(crate) completed: u64,
    /// Arrivals that ended by observing cancellation.
    pub(crate) cancelled: u64,
    /// Arrivals the runtime dropped.
    pub(crate) aborted: u64,
    /// Work units the bodies recorded.
    pub(crate) work_units: u64,
    /// Tasks still in flight after the drain.
    pub(crate) in_flight_at_end: u64,
    /// The queue-depth trace; its peak is the peak queue.
    pub(crate) depth: DepthTrace,
    /// The generator's worst lag behind its own schedule.
    pub(crate) max_lag: Duration,
    /// Latencies from the intended start.
    pub(crate) histogram: Histogram,
    /// Wall time over which arrivals were offered.
    pub(crate) wall: Duration,
    /// Time spent draining after the window closed.
    pub(crate) drain: Duration,
    /// Resident set size sampled at the run's peak.
    pub(crate) rss_bytes: Option<u64>,
    /// How the RSS figure was read.
    pub(crate) rss_source: &'static str,
}

impl SideRun {
    /// Fraction of offered arrivals the ceiling refused.
    pub(crate) fn refusal_rate(&self) -> f64 {
        if self.offered == 0 {
            return 0.0;
        }
        float(self.refused) / float(self.offered)
    }

    /// Completions per second over the window and the drain together.
    pub(crate) fn throughput_per_second(&self) -> f64 {
        let seconds = self.wall.as_secs_f64() + self.drain.as_secs_f64();
        if seconds <= 0.0 {
            return 0.0;
        }
        float(self.completed) / seconds
    }

    /// The p99 budget this run's knee is read against, in nanoseconds.
    ///
    /// `max(SLO_P99_NANOS, (1 + BUDGET_EXTRA_BODIES) x body)`. Both halves are named on
    /// every run that prints one, because a knee declared against a budget the reader cannot
    /// see is a knee against an unpublished rule.
    pub(crate) fn p99_budget_nanos(&self) -> u64 {
        let by_bodies = self
            .body_micros
            .saturating_mul(1_000)
            .saturating_mul(1 + BUDGET_EXTRA_BODIES);
        SLO_P99_NANOS.max(by_bodies)
    }

    /// Whether this run refused nothing and stayed inside its declared p99 budget.
    ///
    /// One expression for both doors, and the refusal door is the interesting half: its
    /// declared overflow past the knee *is* the answer, so what bounds the knee there is the
    /// rate at which the ceiling first refuses rather than a queueing blowup. A run that
    /// refused anything is out of budget on either door, because the refusal is the last
    /// rung at which the engine was still inside its own declared envelope.
    pub(crate) fn within_slo(&self) -> bool {
        self.refused == 0 && self.histogram.quantile_nanos(0.99) <= self.p99_budget_nanos()
    }
}

/// The one accounting check both open-loop gates share: every completed body recorded
/// exactly its own work unit.
///
/// The same rule at both levels — an open-loop run and an in-flight tier — because it
/// is the same rule. Two copies of it is one place where the two gates can disagree
/// about what "the bodies and the accounting agree" means, and a gate that disagrees
/// with itself is a gate whose verdict depends on which level asked.
pub(crate) fn work_units_match(
    label: &str,
    completed: u64,
    work_units: u64,
    noun: &'static str,
) -> Result<(), GateRefusal> {
    if work_units == completed {
        return Ok(());
    }
    let refusal = Err(GateRefusal::WorkUnits {
        label: label.to_owned(),
        work_units,
        completed,
        noun,
    });
    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "work_units_match: returning an error to the caller");
    refusal
}

/// The conservation gate: what every open-loop run must satisfy, whatever it measured.
///
/// This is the fairness gate's job in a regime where the two sides are *expected* to
/// diverge: past the knee one side admits what the other refuses, and that difference
/// is the result. What may never differ is whether a side did the work it reported —
/// every arrival offered was admitted or refused, every admitted body completed, every
/// completed body recorded its work, and nothing was left in flight. A percentile
/// computed on a run that violates one of these is a number about a different program,
/// so the run aborts and names the field.
pub(crate) fn open_loop_conserved(label: &str, run: &SideRun) -> Result<(), GateRefusal> {
    let terminal = run
        .completed
        .saturating_add(run.cancelled)
        .saturating_add(run.aborted);
    let broken = if run.admitted.saturating_add(run.refused) != run.offered {
        Some(GateRefusal::Unaccounted {
            label: label.to_owned(),
            offered: run.offered,
            admitted: run.admitted,
            refused: run.refused,
        })
    } else if run.completed != run.admitted {
        Some(GateRefusal::Incomplete {
            label: label.to_owned(),
            completed: run.completed,
            admitted: run.admitted,
        })
    } else if terminal != run.admitted {
        Some(GateRefusal::NotTerminal {
            label: label.to_owned(),
            terminal,
            admitted: run.admitted,
        })
    } else {
        work_units_match(label, run.completed, run.work_units, "bodies")?;
        (run.in_flight_at_end != 0).then(|| GateRefusal::InFlight {
            label: label.to_owned(),
            in_flight: run.in_flight_at_end,
        })
    };
    match broken {
        Some(refusal) => {
            let refusal = Err(refusal);
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "open_loop_conserved: returning an error to the caller");
            refusal
        }
        None => Ok(()),
    }
}

/// The cross-side gate for a pair that admitted everything it was offered.
///
/// Below both knees the two sides did the same work, so the closed-loop gate applies in
/// full. Past a knee the sides legitimately differ — one refused what the other
/// admitted — and refusing the run for that would refuse the measurement, so the pair
/// is reported as a saturation point, with each side's own conservation gate already
/// enforced.
///
/// Returns whether the pair was gated as equal work, so a reader can tell a gated pair
/// from a saturation point without re-deriving it.
pub(crate) fn open_loop_pair_fair(
    label: &str,
    facade: &SideRun,
    baseline: &SideRun,
) -> Result<bool, GateRefusal> {
    if facade.refused != 0 || baseline.refused != 0 {
        return Ok(false);
    }
    let tally = |run: &SideRun| Tally {
        placed: run.admitted,
        completed: run.completed,
        cancelled: run.cancelled,
        aborted: run.aborted,
        refused: run.refused,
        work_units: run.work_units,
    };
    fair(&tally(facade), &tally(baseline)).map_err(|source| GateRefusal::Unfair {
        label: label.to_owned(),
        source,
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{SLO_P99_MILLIS, SLO_P99_NANOS, floor_label};

    /// The millisecond spelling of the floor is the nanosecond spelling, and the
    /// string the tables print is the millisecond one: the defect this guards
    /// printed `50000000 ms` for a 50 ms budget, and a test that compared only
    /// the constants still passed while the table was wrong.
    #[test]
    fn the_printed_floor_is_the_floor() {
        assert_eq!(SLO_P99_MILLIS, 50, "50 ms is the estate's budget");
        assert_eq!(
            SLO_P99_MILLIS.saturating_mul(1_000_000),
            SLO_P99_NANOS,
            "the millisecond spelling must be the same budget"
        );
        let printed = floor_label();
        assert_eq!(printed, "50 ms", "the tables print the floor in ms");
        assert!(
            !printed.contains("50000000"),
            "the nanosecond constant printed beside a ms label was the defect"
        );
    }
}
