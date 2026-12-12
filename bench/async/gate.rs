//! The fairness gate and the open-loop conservation gate: the tally comparison
//! both sides must pass, and the checks that stand in for it once the two sides
//! legitimately diverge past the knee.
//!
//! Moved from `main.rs` for #639; the behaviour it exercised is unchanged.

use std::fmt;
use std::time::Duration;

use crate::driver::DepthTrace;
use crate::engine::{Admission, Side};
use crate::openloop::Histogram;
use crate::support::Tally;

// ── The gate's refusals ──────────────────────────────────────────────────────

/// Why a run was refused: each variant names the counter that disagreed, so a
/// caller matches the case rather than reading a message. Each renders the
/// words the bench has always printed.
#[derive(Debug)]
pub(crate) enum GateError {
    /// Two tallies differ in `field`.
    Unfair {
        /// The tally field, as printed: `placed`, `completed`, `work units`.
        field: &'static str,
        /// The facade's count.
        facade: u64,
        /// The baseline's count.
        baseline: u64,
    },
    /// A refusal from the scenario or pair `label` names.
    Labelled {
        /// The scenario and round, or the pair.
        label: String,
        /// What was refused.
        cause: Box<GateError>,
    },
    /// The bodies' work counter disagrees with the completions.
    WorkUnits {
        /// The run.
        label: String,
        /// Work units the bodies recorded.
        work_units: u64,
        /// Bodies that completed.
        completed: u64,
        /// What a body is called in this run: `bodies` or `tasks`.
        noun: &'static str,
    },
    /// Admitted plus refused is not what was offered.
    Lost {
        /// The run.
        label: String,
        /// Arrivals offered.
        offered: u64,
        /// Arrivals admitted.
        admitted: u64,
        /// Arrivals refused.
        refused: u64,
    },
    /// Not every admitted body completed.
    Incomplete {
        /// The run.
        label: String,
        /// Bodies that completed.
        completed: u64,
        /// Bodies admitted.
        admitted: u64,
    },
    /// Not every admitted arrival reached a terminal state.
    NotTerminal {
        /// The run.
        label: String,
        /// Arrivals that completed, were cancelled or aborted.
        terminal: u64,
        /// Arrivals admitted.
        admitted: u64,
    },
    /// Tasks were still in flight after the drain.
    InFlight {
        /// The run.
        label: String,
        /// Tasks in flight at the end.
        in_flight: u64,
    },
    /// An overload run cancelled or aborted work.
    Dropped {
        /// The side.
        side: &'static str,
        /// Tasks cancelled.
        cancelled: u64,
        /// Tasks aborted.
        aborted: u64,
    },
    /// A warm-up round measured zero time.
    ZeroWarmup {
        /// The scenario.
        scenario: String,
    },
    /// The facade's own tally changed between rounds.
    Drifted {
        /// The scenario.
        scenario: String,
        /// The round it changed in.
        round: usize,
        /// The tallies of the first round and of this round, boxed so the
        /// error stays small on every path that never refuses.
        tallies: Box<(Tally, Tally)>,
    },
    /// The fairness gate accepted the deliberately unfair mutant.
    AcceptedMutant {
        /// The mutant's tally and the honest side's, boxed as above.
        tallies: Box<(Tally, Tally)>,
        /// The mutant's wall seconds.
        seconds: f64,
    },
    /// The gate refused the mutant for a reason that is not a work count.
    NotWorkCount {
        /// The refusal it gave.
        cause: Box<GateError>,
    },
    /// A results file could not be written.
    Write {
        /// The file.
        path: String,
        /// Why.
        cause: std::io::Error,
    },
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unfair {
                field,
                facade,
                baseline,
            } => {
                write!(f, "{field}: facade {facade} vs baseline {baseline}")
            }
            Self::Labelled {
                ref label,
                ref cause,
            } => write!(f, "{label}: {cause}"),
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
            Self::Lost {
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
            Self::Dropped {
                side,
                cancelled,
                aborted,
            } => write!(
                f,
                "{side} overload run ended with {cancelled} cancelled and {aborted} aborted \
                 tasks: a recovery that drops work is not a recovery"
            ),
            Self::ZeroWarmup { ref scenario } => {
                write!(f, "{scenario}: a warm-up round measured zero time")
            }
            Self::Drifted {
                ref scenario,
                round,
                ref tallies,
            } => write!(
                f,
                "{scenario} round {round}: the facade's own tally changed between rounds \
                 ({:?} then {:?}), so the rounds are not the same work",
                tallies.0, tallies.1
            ),
            Self::AcceptedMutant {
                ref tallies,
                seconds,
            } => {
                let (ref mutant, ref honest) = **tallies;
                write!(
                    f,
                    "the fairness gate ACCEPTED a side that placed {} tasks but performed {} work \
                 units against an honest {} / {} — a gate that passes an unfair comparison is \
                 not a gate (mutant took {seconds:.6}s)",
                    mutant.placed, mutant.work_units, honest.work_units, honest.placed
                )
            }
            Self::NotWorkCount { ref cause } => write!(
                f,
                "the gate refused the mutant for {:?}, which is not a work-count reason: a gate \
                 that refused for an unrelated cause would pass this check without ever checking \
                 work",
                cause.to_string()
            ),
            Self::Write {
                ref path,
                ref cause,
            } => write!(f, "writing {path}: {cause}"),
        }
    }
}

impl std::error::Error for GateError {}

/// Refuse with `refusal`, logged where the gate decides it.
pub(crate) fn refuse<T>(site: &'static str, refusal: GateError) -> Result<T, GateError> {
    lgwks_std::trace::debug!(%refusal, site, "a gate refuses the run");
    Err(refusal)
}

// ── The fairness gate ────────────────────────────────────────────────────────

/// Whether two tallies describe the same work, with a reason when they do not.
///
/// A `bool` would let a caller print a ratio on unequal work; a typed refusal
/// carries the exact field that diverged, which is what a reader needs to know
/// whether the run measured anything.
pub(crate) fn fair(left: &Tally, right: &Tally) -> Result<(), GateError> {
    let fields = [
        ("placed", left.placed, right.placed),
        ("completed", left.completed, right.completed),
        ("cancelled", left.cancelled, right.cancelled),
        ("aborted", left.aborted, right.aborted),
        ("refused", left.refused, right.refused),
        ("work units", left.work_units, right.work_units),
    ];
    for (field, facade, baseline) in fields {
        if facade != baseline {
            return refuse(
                "fair",
                GateError::Unfair {
                    field,
                    facade,
                    baseline,
                },
            );
        }
    }
    Ok(())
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
pub(crate) const SLO_P99_MILLIS: u64 = SLO_P99_NANOS / 1_000_000;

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
    pub(crate) side: Side,
    pub(crate) bound: usize,
    pub(crate) offered_rate: u64,
    /// This run's declared service cost per body, in microseconds.
    ///
    /// Carried on the run rather than passed to the reporter because the capacity a
    /// bound's knee is read against is `bound / body_micros`: a record that printed
    /// p99s without the body cost would leave a reader unable to tell which curve the
    /// latency belonged to.
    pub(crate) body_micros: u64,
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
        (self.refused as f64) / (self.offered as f64)
    }

    /// Completions per second over the window and the drain together.
    pub(crate) fn throughput_per_second(&self) -> f64 {
        let seconds = self.wall.as_secs_f64() + self.drain.as_secs_f64();
        if seconds <= 0.0 {
            return 0.0;
        }
        (self.completed as f64) / seconds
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
) -> Result<(), GateError> {
    if work_units == completed {
        return Ok(());
    }
    refuse(
        "work_units_match",
        GateError::WorkUnits {
            label: label.to_owned(),
            work_units,
            completed,
            noun,
        },
    )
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
pub(crate) fn open_loop_conserved(label: &str, run: &SideRun) -> Result<(), GateError> {
    admitted_and_completed(label, run.offered, run.admitted, run.refused, run.completed)?;
    let terminal = run
        .completed
        .saturating_add(run.cancelled)
        .saturating_add(run.aborted);
    if terminal != run.admitted {
        let label = label.to_owned();
        let admitted = run.admitted;
        return refuse(
            "open_loop_conserved",
            GateError::NotTerminal {
                label,
                terminal,
                admitted,
            },
        );
    }
    work_units_match(label, run.completed, run.work_units, "bodies")?;
    if run.in_flight_at_end != 0 {
        let label = label.to_owned();
        let in_flight = run.in_flight_at_end;
        return refuse(
            "open_loop_conserved",
            GateError::InFlight { label, in_flight },
        );
    }
    Ok(())
}

/// The two counts every conserving run shares: each offered arrival was
/// admitted or refused, and each admitted body completed.
///
/// One rule for the open-loop gate and the overload gate, so the two cannot
/// disagree about what conservation means.
pub(crate) fn admitted_and_completed(
    label: &str,
    offered: u64,
    admitted: u64,
    refused: u64,
    completed: u64,
) -> Result<(), GateError> {
    if admitted.saturating_add(refused) != offered {
        let label = label.to_owned();
        return refuse(
            "conserved",
            GateError::Lost {
                label,
                offered,
                admitted,
                refused,
            },
        );
    }
    if completed != admitted {
        let label = label.to_owned();
        return refuse(
            "conserved",
            GateError::Incomplete {
                label,
                completed,
                admitted,
            },
        );
    }
    Ok(())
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
) -> Result<bool, GateError> {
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
    fair(&tally(facade), &tally(baseline)).map_err(|cause| GateError::Labelled {
        label: label.to_owned(),
        cause: Box::new(cause),
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{GateError, SLO_P99_MILLIS, SLO_P99_NANOS, admitted_and_completed, floor_label};

    /// Conservation is two equalities, and each is its own refusal: an open
    /// loop that lost an offer (admitted + refused below offered), or one that
    /// admitted work it never finished, measured a run that did not happen. The
    /// passing case pins that equal counts are admitted, so neither check can
    /// flip to refuse a conserved run.
    #[test]
    fn sim_conservation_refuses_a_lost_offer_and_unfinished_work() {
        assert!(
            admitted_and_completed("ok", 10, 7, 3, 7).is_ok(),
            "a conserved run passes"
        );
        assert!(
            matches!(
                admitted_and_completed("lost", 10, 6, 3, 6),
                Err(GateError::Lost {
                    offered: 10,
                    admitted: 6,
                    refused: 3,
                    ..
                })
            ),
            "an offer neither admitted nor refused is lost"
        );
        assert!(
            matches!(
                admitted_and_completed("unfinished", 10, 7, 3, 5),
                Err(GateError::Incomplete {
                    completed: 5,
                    admitted: 7,
                    ..
                })
            ),
            "admitted work that never completed is refused"
        );
        assert!(
            matches!(
                admitted_and_completed("extra", 10, 7, 3, 8),
                Err(GateError::Incomplete {
                    completed: 8,
                    admitted: 7,
                    ..
                })
            ),
            "a completion with no admission is refused too"
        );
    }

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
