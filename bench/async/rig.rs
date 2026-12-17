//! The rig's plumbing: why a run stopped, the runtime each mode runs on, the
//! results file a mode hands back, and the flag and scratch-directory helpers.

use lgwks_runtime::rt::runtime::{Builder as RuntimeBuilder, Runtime};

/// Why a run of the rig stopped before it printed its result: one variant per cause, so
/// the exit names the case and keeps the cause beneath it as its `source`.
pub(crate) enum BenchError {
    /// A numeric flag's value did not parse.
    Flag {
        /// What the flag expects, as the refusal names it.
        expectation: &'static str,
        /// The parse failure itself.
        source: std::num::ParseIntError,
    },
    /// `--body-kind=` named a kind the rig does not have.
    BodyKind(String),
    /// A flag the rig does not know: refused rather than ignored.
    UnknownFlag(String),
    /// An argument that is not a `--flag`, or is not UTF-8, shown lossily.
    Argument(String),
    /// `--rounds=0`: a run with no rounds measures nothing.
    NoRounds,
    /// `--tier=` named a tier the in-flight run does not measure.
    Tier(usize),
    /// `--cpu-rounds` without `--body-kind=cpu`, which would run the timer door under
    /// the name of a CPU run.
    CpuRoundsNeedCpuBody,
    /// The trace subscriber could not be installed.
    Trace(lgwks_std::trace::DebugInstallError),
    /// The runtime or the scratch directory could not be built, or a report not written.
    Io(std::io::Error),
    /// Seeded worlds of the open-loop model did not replay to the same trace.
    NotReplayed(Vec<String>),
    /// A measured mode refused its own run.
    Mode(Box<dyn std::error::Error>),
}

impl std::fmt::Display for BenchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Flag { expectation, .. } => f.write_str(expectation),
            Self::BodyKind(ref given) => write!(
                f,
                "body-kind must be timer or cpu, not {given:?}: a mistyped kind that silently \
                 ran the timer door would report scheduler numbers as CPU numbers"
            ),
            Self::UnknownFlag(ref flag) => write!(f, "unknown flag --{flag}"),
            Self::Argument(ref given) => write!(
                f,
                "argument {given:?} is not a --flag: a stray word that silently ran the default \
                 suite would report a number for a run nobody asked for"
            ),
            Self::NoRounds => {
                f.write_str("rounds must be at least 1: a run with no rounds measures nothing")
            }
            Self::Tier(tier) => write!(
                f,
                "tier {tier} is not one the in-flight run measures: {:?}",
                crate::inflight::INFLIGHT_TIERS
            ),
            Self::CpuRoundsNeedCpuBody => f.write_str(
                "--cpu-rounds needs --body-kind=cpu: timer bodies park, they burn no rounds",
            ),
            Self::Trace(_) => f.write_str("the trace subscriber could not be installed"),
            Self::Io(_) => f.write_str("the rig could not reach the host"),
            Self::NotReplayed(ref failures) => write!(
                f,
                "seeded open-loop model: {} seeded world(s) did not replay: {}",
                failures.len(),
                failures.join("; ")
            ),
            Self::Mode(_) => f.write_str("the measured mode refused its run"),
        }
    }
}

// `main` returning `Err` prints the error's `Debug`, so `Debug` is the readable chain.
impl std::fmt::Debug for BenchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")?;
        let mut cause = std::error::Error::source(self);
        while let Some(error) = cause {
            write!(f, ": {error}")?;
            cause = error.source();
        }
        Ok(())
    }
}

impl std::error::Error for BenchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Flag { ref source, .. } => Some(source),
            Self::Trace(ref source) => Some(source),
            Self::Io(ref source) => Some(source),
            Self::Mode(ref source) => Some(source.as_ref()),
            Self::BodyKind(_)
            | Self::UnknownFlag(_)
            | Self::Argument(_)
            | Self::NoRounds
            | Self::Tier(_)
            | Self::CpuRoundsNeedCpuBody
            | Self::NotReplayed(_) => None,
        }
    }
}

impl From<std::io::Error> for BenchError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<lgwks_std::trace::DebugInstallError> for BenchError {
    fn from(error: lgwks_std::trace::DebugInstallError) -> Self {
        Self::Trace(error)
    }
}

/// A results file a mode built on the runtime. It is written after the runtime has
/// stopped, so no executor thread blocks on the disk inside a measured mode.
pub(crate) struct Report {
    /// Where the `--json` flag asked for the file.
    pub(crate) path: String,
    /// The JSON document itself.
    pub(crate) body: String,
}

impl Report {
    /// A report for `path`, holding `body`.
    pub(crate) fn new(path: &str, body: String) -> Self {
        Self {
            path: path.to_owned(),
            body,
        }
    }

    /// Write the file where `--json` asked, and say so.
    pub(crate) fn write(self) -> std::io::Result<()> {
        std::fs::write(&self.path, self.body)?;
        lgwks_std::trace::info!("wrote {}", self.path);
        Ok(())
    }
}

/// The runtime this rig measures on, and what a pinned worker count does and does not mean.
///
/// **What it is:** the scheduler pinned to `workers` threads, which bounds the parallelism
/// the *work* under test can reach — the generator, every arrival's body, the drain, and
/// Tokio's timer wheel all run on those threads and nowhere else.
///
/// **What it is not, and the reason the label matters:** this is not the estate's
/// 1–2 vCPU / 1–2 GB VPS profile. A thread count bounds how much of this host runs at
/// once; a vCPU count is a property of a machine whose cores, cache, memory bandwidth and
/// scheduler are all smaller. macOS exposes no cgroup, no `taskset`, no `taskpolicy` CPU
/// set and no `cpulimit` — all four were checked on the reference host and all four are
/// absent — so no run on this host can be presented as that profile's numbers. A run with
/// `workers = 2` is reported as *two worker threads on an Apple M5 Pro*, and the README
/// says so where the figure is published.
pub(crate) fn build_runtime(workers: Option<usize>) -> std::io::Result<Runtime> {
    match workers {
        Some(count) => {
            let Some(count) = std::num::NonZeroUsize::new(count) else {
                let refusal = Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "lgwks-bench-async: --workers=0 would build a runtime with no worker, \
                     which cannot make progress",
                ));
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "build_runtime: refusing a zero worker count");
                return refusal;
            };
            RuntimeBuilder::new().worker_threads(Some(count)).build()
        }
        None => Runtime::new(),
    }
}

/// Parses one numeric flag value, naming what the flag expects on a refusal.
pub(crate) fn number<T>(value: &str, expectation: &'static str) -> Result<T, BenchError>
where
    T: std::str::FromStr<Err = std::num::ParseIntError>,
{
    value.parse().map_err(|source| BenchError::Flag {
        expectation,
        source,
    })
}

/// A scratch directory of the rig's own under the host's temp root: an unguessable
/// name made by an exclusive `mkdir`, so another run or tenant cannot plant it first
/// (CWE-377). The name's entropy is the standard library's per-process random keys.
pub(crate) fn scratch_dir(label: &str) -> std::io::Result<std::path::PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    let root = std::env::temp_dir();
    let mut last = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    for attempt in 0_u32..16 {
        let mut hasher = std::hash::RandomState::new().build_hasher();
        hasher.write_u32(attempt);
        let dir = root.join(format!("{label}-{:016x}", hasher.finish()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last = error,
            Err(error) => {
                lgwks_std::trace::debug!(%error, dir = %dir.display(), "scratch_dir: the directory could not be created");
                return Err(error);
            }
        }
    }
    lgwks_std::trace::debug!(error = %last, "scratch_dir: every fresh name was taken");
    Err(last)
}
