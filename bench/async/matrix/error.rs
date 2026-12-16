//! Why a matrix row refused its receipt, and the refusal of the whole matrix.

use std::fmt;
use std::io;

use lgwks_runtime::effect::{CounterError, DigestError, IdError};
use lgwks_runtime::journal::JournalError;
use tokio::task::JoinError;

/// One way a matrix row failed to produce a receipt worth printing.
#[derive(Debug)]
pub(crate) enum RowError {
    /// The bodies ran a different amount of work than the row placed.
    WorkUnits {
        /// Units the bodies recorded.
        ran: u64,
        /// Units the row expected.
        expected: u64,
    },
    /// The consumer task ended without a result.
    ConsumerSilent,
    /// The consumer task panicked.
    ConsumerPanicked(JoinError),
    /// The consumer saw a different number of messages than were sent.
    Received {
        /// Messages the consumer saw.
        seen: u64,
        /// Messages sent.
        expected: u64,
    },
    /// The consumer received a different number of bytes than were sent.
    Corrupted {
        /// Bytes received.
        bytes: usize,
        /// Bytes sent.
        expected: usize,
    },
    /// The bound was never full, so the row did not test saturation.
    NotSaturated {
        /// Bodies that entered.
        entered: u64,
        /// The bound.
        bound: usize,
    },
    /// A supervisor still had work in flight after its drain.
    Leaked {
        /// Which supervisor.
        who: &'static str,
        /// Tasks still in flight.
        in_flight: u64,
    },
    /// The terminal counts do not add up to what was spawned.
    Unaccounted {
        /// Terminal states counted.
        accounted: u64,
        /// Tasks spawned.
        spawned: u64,
    },
    /// A cancel reached no task.
    CancelLost,
    /// A cancelled supervisor still admitted work.
    SpentAdmitted {
        /// Tasks admitted after the cancel.
        extra: u64,
    },
    /// A tenant's work counter does not match its target.
    SharedCounter {
        /// The tenant.
        who: &'static str,
        /// Work the tenant counted.
        work: u64,
        /// Work the tenant placed.
        target: u64,
    },
    /// A tenant refused work it had room for.
    Contended {
        /// The tenant.
        who: &'static str,
        /// Tasks refused.
        refused: u64,
    },
    /// The supervisor refused work under a load it is sized for.
    RefusedUnderLoad {
        /// Tasks refused.
        refused: u64,
    },
    /// A fixed identity in the history row did not parse.
    Id(IdError),
    /// A fixed attempt counter in the history row did not parse.
    Counter(CounterError),
    /// A fixed digest in the history row did not parse.
    Digest(DigestError),
    /// The row's scratch directory could not be made.
    Scratch(io::Error),
    /// A journal step failed.
    Journal {
        /// The step: open, append, sync or reopen.
        step: &'static str,
        /// The journal's own error.
        source: JournalError,
    },
    /// The reopened journal holds a different number of records than were appended.
    History {
        /// Records appended.
        appended: usize,
        /// Records recovered.
        recovered: usize,
    },
}

impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::WorkUnits { ran, expected } => {
                write!(f, "the bodies ran {ran} work units, expected {expected}")
            }
            Self::ConsumerSilent => write!(f, "the consumer ended without a result"),
            Self::ConsumerPanicked(_) => write!(f, "the consumer panicked"),
            Self::Received { seen, expected } => {
                write!(f, "the consumer saw {seen} of {expected} messages")
            }
            Self::Corrupted { bytes, expected } => {
                write!(f, "the consumer received {bytes} of {expected} bytes")
            }
            Self::NotSaturated { entered, bound } => write!(
                f,
                "{entered} bodies entered a bound of {bound}: the row never saturated it"
            ),
            Self::Leaked { who, in_flight } => {
                write!(f, "{who} left {in_flight} tasks in flight after the drain")
            }
            Self::Unaccounted { accounted, spawned } => {
                write!(f, "{accounted} terminal states for {spawned} spawned tasks")
            }
            Self::CancelLost => write!(f, "the cancel reached no task"),
            Self::SpentAdmitted { extra } => {
                write!(f, "the cancelled supervisor admitted {extra} more tasks")
            }
            Self::SharedCounter { who, work, target } => {
                write!(
                    f,
                    "{who} counted {work} work units against a target of {target}"
                )
            }
            Self::Contended { who, refused } => {
                write!(f, "{who} refused {refused} tasks it had room for")
            }
            Self::RefusedUnderLoad { refused } => {
                write!(
                    f,
                    "the supervisor refused {refused} tasks under its sized load"
                )
            }
            Self::Id(_) => write!(f, "a fixed identity did not parse"),
            Self::Counter(_) => write!(f, "a fixed attempt counter did not parse"),
            Self::Digest(_) => write!(f, "a fixed digest did not parse"),
            Self::Scratch(_) => write!(f, "the scratch directory could not be made"),
            Self::Journal { step, .. } => write!(f, "the journal {step} step failed"),
            Self::History {
                appended,
                recovered,
            } => write!(f, "appended {appended} records and recovered {recovered}"),
        }
    }
}

impl std::error::Error for RowError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::ConsumerPanicked(ref source) => Some(source),
            Self::Id(ref source) => Some(source),
            Self::Counter(ref source) => Some(source),
            Self::Digest(ref source) => Some(source),
            Self::Scratch(ref source) => Some(source),
            Self::Journal { ref source, .. } => Some(source),
            Self::WorkUnits { .. }
            | Self::ConsumerSilent
            | Self::Received { .. }
            | Self::Corrupted { .. }
            | Self::NotSaturated { .. }
            | Self::Leaked { .. }
            | Self::Unaccounted { .. }
            | Self::CancelLost
            | Self::SpentAdmitted { .. }
            | Self::SharedCounter { .. }
            | Self::Contended { .. }
            | Self::RefusedUnderLoad { .. }
            | Self::History { .. } => None,
        }
    }
}

/// The matrix refused: one or more rows failed. The report, when one was asked for, is
/// still written, so the rows that passed stay on the record.
pub(crate) struct MatrixError {
    /// Each failed row and why.
    pub(crate) failures: Vec<(&'static str, RowError)>,
    /// The report of the rows that passed.
    pub(crate) report: Option<crate::Report>,
}

impl fmt::Debug for MatrixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MatrixError")
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for MatrixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} matrix rows refused:", self.failures.len())?;
        for failure in &self.failures {
            write!(f, " {}: {};", failure.0, failure.1)?;
        }
        Ok(())
    }
}

impl std::error::Error for MatrixError {}
