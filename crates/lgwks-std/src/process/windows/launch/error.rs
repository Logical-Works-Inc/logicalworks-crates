//! Why a process was not started in a job: the one error of a launch, plain or
//! in a sandbox.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// Why a process was not started in a job. Nothing of it runs. Nothing of it is left
/// either, except where [`LaunchError::NotStopped`] says so.
///
/// ```no_run
/// use lgwks_std::process::{Command, LaunchError};
/// let refused = Command::new("git").spawn_in_job();
/// assert!(matches!(refused, Err(LaunchError::Program { .. })));
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum LaunchError {
    /// The program is not one this start runs.
    Program {
        /// The program, as the caller named it.
        path: PathBuf,
        /// What is wrong with it.
        why: &'static str,
    },
    /// The arguments do not fit a command line. Their text is not repeated.
    Argument {
        /// What is wrong with them.
        why: &'static str,
    },
    /// The variables do not fit an environment. Their text is not repeated.
    Environment {
        /// What is wrong with them.
        why: &'static str,
    },
    /// The directory to start in holds a zero character.
    Directory {
        /// The directory, as the caller named it.
        path: PathBuf,
    },
    /// A limit of the job is zero, a memory limit is under one page (4096 bytes), or
    /// a limit is more than Windows can hold.
    Limit {
        /// What is wrong with it.
        why: &'static str,
    },
    /// The caller chose a stream; all three are pipes here.
    StreamChosen,
    /// Windows made the process outside its job. It was stopped before it ran
    /// an instruction.
    NotInJob,
    /// Windows made the process outside its sandbox. It was stopped before it
    /// ran an instruction.
    NotConfined,
    /// A process was made, was not let run because of `cause`, and could not be
    /// stopped. It may still exist, suspended. In a sandbox it ends with the
    /// sandbox.
    NotStopped {
        /// Why it was not let run.
        cause: Box<LaunchError>,
        /// Why it was not stopped.
        source: io::Error,
    },
    /// The operating system refused a step.
    Os {
        /// The step.
        action: &'static str,
        /// Its error.
        source: io::Error,
    },
}

impl fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Program { ref path, why } => {
                write!(formatter, "{} was not started: {why}", path.display())
            }
            Self::Argument { why } | Self::Environment { why } | Self::Limit { why } => {
                formatter.write_str(why)
            }
            Self::Directory { ref path } => {
                write!(formatter, "{} holds a zero character", path.display())
            }
            Self::StreamChosen => {
                formatter.write_str("a stream was chosen, and a start in a job pipes all three")
            }
            Self::NotInJob => {
                formatter.write_str("Windows made the process outside its job, so it was stopped")
            }
            Self::NotConfined => formatter
                .write_str("Windows made the process outside its sandbox, so it was stopped"),
            Self::NotStopped { ref source, .. } => write!(
                formatter,
                "a process that was not let run could not be stopped ({source})"
            ),
            Self::Os { action, .. } => write!(formatter, "{action} failed"),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            // The first cause: the message holds the other one.
            Self::NotStopped { ref cause, .. } => Some(cause.as_ref()),
            Self::Os { ref source, .. } => Some(source),
            Self::Program { .. }
            | Self::Argument { .. }
            | Self::Environment { .. }
            | Self::Directory { .. }
            | Self::Limit { .. }
            | Self::StreamChosen
            | Self::NotInJob
            | Self::NotConfined => None,
        }
    }
}

impl From<LaunchError> for io::Error {
    /// The nearest kind, with the whole [`LaunchError`] as the payload.
    fn from(error: LaunchError) -> Self {
        let kind = match error {
            LaunchError::Program { .. }
            | LaunchError::Argument { .. }
            | LaunchError::Environment { .. }
            | LaunchError::Directory { .. }
            | LaunchError::Limit { .. }
            | LaunchError::StreamChosen => io::ErrorKind::InvalidInput,
            LaunchError::NotInJob | LaunchError::NotConfined => io::ErrorKind::Other,
            LaunchError::NotStopped { ref source, .. } | LaunchError::Os { ref source, .. } => {
                source.kind()
            }
        };
        Self::new(kind, error)
    }
}
