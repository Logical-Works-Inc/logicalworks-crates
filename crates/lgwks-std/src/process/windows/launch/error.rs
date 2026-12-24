//! Why a process was not started in a job: the one error of a launch, plain or
//! in a sandbox.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// Why a process was not started in a job. Nothing it names is running, except
/// where [`LaunchError::Os`] says that a stop was refused.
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
    /// The caller chose a stream; all three are pipes here.
    StreamChosen,
    /// Windows made the process outside its job. It was stopped before it ran
    /// an instruction.
    NotInJob,
    /// Windows made the process outside its sandbox. It was stopped before it
    /// ran an instruction.
    NotConfined,
    /// The operating system refused a step. When the step is stopping a process
    /// that was not let run, that process may still exist, suspended.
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
            Self::Argument { why } | Self::Environment { why } => formatter.write_str(why),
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
            Self::Os { action, .. } => write!(formatter, "{action} failed"),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Os { ref source, .. } = *self {
            Some(source)
        } else {
            None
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
            | LaunchError::StreamChosen => io::ErrorKind::InvalidInput,
            LaunchError::NotInJob | LaunchError::NotConfined => io::ErrorKind::Other,
            LaunchError::Os { ref source, .. } => source.kind(),
        };
        Self::new(kind, error)
    }
}
