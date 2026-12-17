//! The command line: every switch and valued flag the rig takes, parsed once into
//! the [`Options`] the dispatch in `main.rs` reads.

use crate::inflight::INFLIGHT_TIERS;
use crate::rig::{BenchError, number};
use crate::saturation::DEFAULT_CAPACITY_TARGET;
use crate::support::{BodyKind, OVERLOAD_DEFAULT_BOUND, RecoveryLength, parse_body_kind};

/// A switch the command line can raise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flag {
    /// `--alloc-report`: count allocations around one round of each side.
    AllocReport,
    /// `--mutant-check`: the negative control, alone.
    MutantCheck,
    /// `--tiers`: the tier ladder.
    Tiers,
    /// `--matrix`: the workload matrix.
    Matrix,
    /// `--saturation`: the sweep under backpressure.
    Saturation,
    /// `--refusal`: the sweep under refusal.
    Refusal,
    /// `--inflight`: the in-flight tiers.
    Inflight,
    /// `--overload`: overload and recovery.
    Overload,
    /// `--alloc-attribution`: where the allocations go.
    AllocAttribution,
    /// `--sim-open-loop`: the seeded open-loop model.
    SimOpenLoop,
    /// `--flood-split`: the wall-clock half of the tenancy flood.
    FloodSplit,
}

impl Flag {
    /// The switch `--<name>` names, or [`None`] for a name the rig does not have.
    fn named(name: &str) -> Option<Self> {
        match name {
            "alloc-report" => Some(Self::AllocReport),
            "mutant-check" => Some(Self::MutantCheck),
            "tiers" => Some(Self::Tiers),
            "matrix" => Some(Self::Matrix),
            "saturation" => Some(Self::Saturation),
            "refusal" => Some(Self::Refusal),
            "inflight" => Some(Self::Inflight),
            "overload" => Some(Self::Overload),
            "alloc-attribution" => Some(Self::AllocAttribution),
            "sim-open-loop" => Some(Self::SimOpenLoop),
            "flood-split" => Some(Self::FloodSplit),
            _ => None,
        }
    }
}

/// What the command line asked for.
#[derive(Debug)]
pub(crate) struct Options {
    /// The switches raised, in the order they came.
    pub(crate) flags: Vec<Flag>,
    /// The paired-round count.
    pub(crate) rounds: usize,
    /// Where `--json=` asked for the record.
    pub(crate) json: Option<String>,
    /// The sweep's window, in seconds.
    pub(crate) window_seconds: u64,
    /// The one in-flight tier asked for.
    pub(crate) tier: Option<usize>,
    /// The offered rate the overload run drives past.
    pub(crate) knee: u64,
    /// The overload run's baseline phase, in seconds.
    pub(crate) baseline_seconds: u64,
    /// The overload run's overload phase, in seconds.
    pub(crate) overload_seconds: u64,
    /// How long the recovery phase lasts.
    pub(crate) recovery: RecoveryLength,
    /// The in-flight ceiling the overload run holds.
    pub(crate) overload_bound: usize,
    /// A body cost the caller pinned, in microseconds.
    pub(crate) body_micros: u64,
    /// What a body burns.
    pub(crate) body_kind: BodyKind,
    /// CPU rounds the caller pinned.
    pub(crate) cpu_rounds: u64,
    /// The offered rate a bound is sized to sustain.
    pub(crate) capacity_target: u64,
    /// The scheduler's thread count, or the discovered default.
    pub(crate) workers: Option<usize>,
}

impl Options {
    /// The defaults a bare run takes.
    fn new() -> Self {
        Self {
            flags: Vec::new(),
            rounds: 15,
            json: None,
            window_seconds: 2,
            tier: None,
            knee: 32_768,
            baseline_seconds: 4,
            overload_seconds: 30,
            recovery: RecoveryLength::SameAsBaseline,
            overload_bound: OVERLOAD_DEFAULT_BOUND,
            body_micros: 0,
            body_kind: BodyKind::Timer,
            cpu_rounds: 0,
            capacity_target: DEFAULT_CAPACITY_TARGET,
            workers: None,
        }
    }

    /// Whether `flag` was named.
    pub(crate) fn raised(&self, flag: Flag) -> bool {
        self.flags.contains(&flag)
    }

    /// Take one argument. A stray word or a flag the rig does not know is refused
    /// rather than ignored, because a mistyped `--saturaton` or `—saturation` that
    /// silently ran the default suite would report a number for a run nobody asked
    /// for (`sim_a_switch_typed_with_the_wrong_dashes_does_not_quietly_run_the_default_suite`).
    fn apply(&mut self, arg: &str) -> Result<(), BenchError> {
        if let Some(value) = arg.strip_prefix("--rounds=") {
            self.rounds = number(value, "rounds must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--json=") {
            self.json = Some(value.to_owned());
        } else if let Some(value) = arg.strip_prefix("--window=") {
            self.window_seconds = number(value, "window must be a number of seconds")?;
        } else if let Some(value) = arg.strip_prefix("--tier=") {
            self.tier = Some(number(value, "tier must be a number")?);
        } else if let Some(value) = arg.strip_prefix("--knee=") {
            self.knee = number(value, "knee must be an offered rate")?;
        } else if let Some(value) = arg.strip_prefix("--baseline-seconds=") {
            self.baseline_seconds = number(value, "baseline-seconds must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--overload-seconds=") {
            self.overload_seconds = number(value, "overload-seconds must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--recovery-seconds=") {
            self.recovery =
                RecoveryLength::Seconds(number(value, "recovery-seconds must be a number")?);
        } else if let Some(value) = arg.strip_prefix("--body-micros=") {
            self.body_micros = number(value, "body-micros must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--body-kind=") {
            self.body_kind =
                parse_body_kind(value).ok_or_else(|| BenchError::BodyKind(value.to_owned()))?;
        } else if let Some(value) = arg.strip_prefix("--cpu-rounds=") {
            self.cpu_rounds = number(value, "cpu-rounds must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--capacity-target=") {
            self.capacity_target = number(value, "capacity-target must be a rate")?;
        } else if let Some(value) = arg.strip_prefix("--bound=") {
            self.overload_bound = number(value, "bound must be a number")?;
        } else if let Some(value) = arg.strip_prefix("--workers=") {
            self.workers = Some(number(value, "workers must be a number")?);
        } else if let Some(name) = arg.strip_prefix("--") {
            let flag = Flag::named(name).ok_or_else(|| BenchError::UnknownFlag(name.to_owned()))?;
            self.flags.push(flag);
        } else {
            lgwks_std::trace::debug!(arg, "cli: refusing an argument that is not a flag");
            return Err(BenchError::Argument(arg.to_owned()));
        }
        Ok(())
    }
}

/// Parse the arguments after the program name. The first refusal ends the parse.
///
/// # Errors
///
/// A [`BenchError`] naming the first flag that is unknown or whose value does not
/// read, or `--cpu-rounds` without `--body-kind=cpu`: rounds without the CPU door
/// would run the timer door under the name of a CPU run; [`BenchError::NoRounds`] for
/// `--rounds=0`; [`BenchError::Argument`] for a word that is not a flag or not UTF-8;
/// [`BenchError::Tier`] for an `--inflight` tier the rig does not measure.
pub(crate) fn parse(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Options, BenchError> {
    let mut options = Options::new();
    for arg in args {
        let arg = arg
            .into_string()
            .map_err(|raw| BenchError::Argument(raw.to_string_lossy().into_owned()))?;
        options.apply(&arg)?;
    }
    if options.rounds == 0 {
        lgwks_std::trace::debug!("cli: refusing a run with no rounds");
        return Err(BenchError::NoRounds);
    }
    if let Some(tier) = options
        .tier
        .filter(|tier| options.raised(Flag::Inflight) && !INFLIGHT_TIERS.contains(tier))
    {
        lgwks_std::trace::debug!(
            tier,
            "cli: refusing a tier the in-flight run does not measure"
        );
        return Err(BenchError::Tier(tier));
    }
    if options.cpu_rounds > 0 && options.body_kind == BodyKind::Timer {
        let refusal = BenchError::CpuRoundsNeedCpuBody;
        lgwks_std::trace::debug!(error = ?refusal, "cli: refusing an argument");
        return Err(refusal);
    }
    Ok(options)
}
