//! The `debug` command: the cargo-doctor-style report on a repository's
//! structured-debugging install.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lgwks_deps::repository_root;

use crate::{refuse, subject_path};

// ── debug ──────────────────────────────────────────────────────────────────

/// Parsed arguments for the debugger doctor.
pub(crate) struct DebugArgs {
    /// Repository to inspect. `None` means the process working directory.
    target: Option<PathBuf>,
    /// True when the doctor report is written as JSON.
    json: bool,
}

/// A check that must hold for the debugger to be default-on.
pub(crate) struct DebugSurface {
    /// `default = [...]` includes `trace`.
    default_includes_trace: bool,
    /// `trace = [...]` includes `dep:tracing`.
    trace_includes_tracing: bool,
    /// `trace-install = [...]`, the installer feature, includes
    /// `dep:tracing-subscriber` and `default` reaches it, so the bootstrap is
    /// on by default while an emit-only consumer leaves the subscriber out.
    install_includes_subscriber: bool,
    /// The `tracing` dependency is declared.
    tracing_declared: bool,
    /// The `tracing-subscriber` dependency is declared.
    subscriber_declared: bool,
}

impl DebugSurface {
    /// True when no caller has to select an optional feature to get debugging.
    const fn passes(&self) -> bool {
        self.default_includes_trace
            && self.trace_includes_tracing
            && self.install_includes_subscriber
            && self.tracing_declared
            && self.subscriber_declared
    }
}

/// Complete doctor report.
pub(crate) struct DebugReport {
    /// Repository root inspected by the doctor.
    root: PathBuf,
    /// Service name installed into the debugger.
    service_name: String,
    /// Filter directive installed into the debugger.
    filter: String,
    /// Output format installed into the debugger.
    format: lgwks_std::trace::DebugFormat,
    /// Manifest-level checks.
    surface: DebugSurface,
    /// True when the report should render as JSON.
    json: bool,
}

/// Why the debugger doctor could not reach a report: one variant per failure, so a caller matches the case.
#[derive(Debug)]
pub(crate) enum DebugError {
    /// A `--flag` the command does not take.
    UnknownOption(String),
    /// A second repository path; the doctor inspects one.
    SecondPath(String),
    /// The target is not inside a Cargo repository.
    Root(lgwks_deps::GateError),
    /// The debugger configuration from the environment did not validate.
    Configure(lgwks_std::trace::DebugInstallError),
    /// The debugger could not be installed for this process.
    #[cfg(feature = "debug-doctor")]
    Install(lgwks_std::trace::DebugInstallError),
    /// The standard library's manifest could not be read.
    Manifest {
        /// The manifest the doctor reads.
        path: PathBuf,
        /// Why the read failed.
        source: io::Error,
    },
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::UnknownOption(ref flag) => write!(f, "unknown option for `debug`: {flag}"),
            Self::SecondPath(ref value) => write!(
                f,
                "`debug` inspects one repository, and {value:?} is a second path"
            ),
            Self::Root(ref source) => write!(f, "{source}"),
            Self::Configure(ref source) => write!(f, "cannot configure debugger: {source}"),
            #[cfg(feature = "debug-doctor")]
            Self::Install(ref source) => write!(f, "cannot install debugger: {source}"),
            Self::Manifest {
                ref path,
                ref source,
            } => write!(f, "cannot read {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for DebugError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::UnknownOption(_) | Self::SecondPath(_) => None,
            Self::Root(ref source) => Some(source),
            Self::Configure(ref source) => Some(source),
            #[cfg(feature = "debug-doctor")]
            Self::Install(ref source) => Some(source),
            Self::Manifest { ref source, .. } => Some(source),
        }
    }
}

/// Parses `lgwks-deps debug` arguments.
pub(crate) fn parse_debug_args(args: &[String]) -> Result<DebugArgs, DebugError> {
    let mut target: Option<PathBuf> = None;
    let mut json = false;
    for argument in args {
        match argument.as_str() {
            "--json" => json = true,
            flag if flag.starts_with("--") => {
                let refusal = Err(DebugError::UnknownOption(flag.to_owned()));
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "parse_debug_args: returning an error to the caller");
                return refusal;
            }
            value => {
                if target.is_some() {
                    let refusal = Err(DebugError::SecondPath(value.to_owned()));
                    lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "parse_debug_args: returning an error to the caller");
                    return refusal;
                }
                target = Some(PathBuf::from(value));
            }
        }
    }
    Ok(DebugArgs { target, json })
}

/// Runs the debugger doctor and returns the report to render.
pub(crate) fn run_debug(args: &[String]) -> Result<DebugReport, DebugError> {
    let request = parse_debug_args(args)?;
    let start = subject_path(request.target.as_deref());
    let root = repository_root(&start).map_err(DebugError::Root)?;
    let mut config =
        lgwks_std::trace::DebugConfig::from_env("lgwks-deps").map_err(DebugError::Configure)?;
    if request.json {
        config = config.with_ansi(false);
    }
    let service_name = config.service_name().to_owned();
    let filter = config.filter().to_owned();
    let format = config.format();
    #[cfg(feature = "debug-doctor")]
    config.install().map_err(DebugError::Install)?;
    #[cfg(not(feature = "debug-doctor"))]
    drop(config);
    let surface = inspect_debug_surface(&root)?;
    let root_text = format!("{}", root.display());
    lgwks_std::trace::info!(
        service_name = service_name.as_str(),
        repository_root = root_text.as_str(),
        otel_schema_version = lgwks_std::trace::OTEL_SCHEMA_VERSION,
        default_debugger = surface.passes(),
        "debug doctor completed"
    );
    Ok(DebugReport {
        root,
        service_name,
        filter,
        format,
        surface,
        json: request.json,
    })
}

/// Inspects the standard-library manifest for the default debugger surface.
pub(crate) fn inspect_debug_surface(root: &Path) -> Result<DebugSurface, DebugError> {
    let manifest_path = root.join("crates/lgwks-std/Cargo.toml");
    let manifest =
        std::fs::read_to_string(&manifest_path).map_err(|source| DebugError::Manifest {
            path: manifest_path.clone(),
            source,
        })?;
    // The manifest's `default` and `trace` lists decide the surface; an absent
    // list declares nothing, so the answer is "no" rather than a guess.
    let trace_value = assignment_value(&manifest, "trace");
    let install_value = assignment_value(&manifest, "trace-install");
    Ok(DebugSurface {
        default_includes_trace: default_reaches(&manifest, "trace"),
        trace_includes_tracing: trace_value
            .as_ref()
            .is_some_and(|list| list.contains("\"dep:tracing\"")),
        install_includes_subscriber: default_reaches(&manifest, "trace-install")
            && install_value
                .as_ref()
                .is_some_and(|list| list.contains("\"dep:tracing-subscriber\"")),
        tracing_declared: dependency_declared(&manifest, "tracing"),
        subscriber_declared: dependency_declared(&manifest, "tracing-subscriber"),
    })
}

/// The quoted entries of a feature list, with the quotes removed.
fn feature_names(list: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = list;
    while let Some(open) = rest.find('"') {
        let after = match rest.get(open.saturating_add(1)..) {
            Some(tail) => tail,
            None => break,
        };
        let Some(close) = after.find('"') else {
            break;
        };
        if let Some(name) = after.get(..close) {
            names.push(name.to_owned());
        }
        rest = match after.get(close.saturating_add(1)..) {
            Some(tail) => tail,
            None => break,
        };
    }
    names
}

/// Whether the manifest's `default` feature set reaches `wanted`, following
/// feature names through the `[features]` table.
///
/// The doctor used to read the `default` list literally, which was true while
/// `lgwks_std` wrote `default = ["core", "trace"]`. Since ADR 0003 it writes
/// `default = ["full"]`, and a literal read would report the default debugger
/// as absent while every capability it names, `trace` among them, is on. A
/// check that answers the question by spelling is a check that lies the moment
/// a list names another list.
#[must_use]
pub(crate) fn default_reaches(text: &str, wanted: &str) -> bool {
    let mut queue = vec!["default".to_owned()];
    let mut visited: Vec<String> = Vec::new();
    while let Some(name) = queue.pop() {
        if visited.contains(&name) {
            continue;
        }
        visited.push(name.clone());
        let Some(list) = assignment_value(text, &name) else {
            continue;
        };
        for entry in feature_names(&list) {
            if entry == wanted {
                return true;
            }
            // `dep:crate` enables a dependency and `crate/feature` forwards to
            // one; neither names a feature of this crate.
            if entry.contains(':') || entry.contains('/') {
                continue;
            }
            queue.push(entry);
        }
    }
    false
}

/// Reads one TOML assignment value as text, including a multi-line array.
pub(crate) fn assignment_value(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key} =");
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let Some(value) = line.strip_prefix(&prefix) else {
            continue;
        };
        let mut collected = value.to_owned();
        let mut opens = value.matches('[').count();
        let mut closes = value.matches(']').count();
        while opens > closes {
            let Some(next) = lines.next() else {
                break;
            };
            collected.push(' ');
            collected.push_str(next);
            opens = opens.saturating_add(next.matches('[').count());
            closes = closes.saturating_add(next.matches(']').count());
        }
        return Some(collected);
    }
    None
}

/// True when a direct dependency assignment exists in a manifest.
pub(crate) fn dependency_declared(text: &str, name: &str) -> bool {
    let prefix = format!("{name} =");
    text.lines()
        .map(str::trim)
        .any(|line| line.starts_with(&prefix))
}

/// Handles the cargo-doctor-style debugger command.
pub(crate) fn handle_debug(
    args: &[String],
    out: &mut impl io::Write,
    err: &mut impl io::Write,
) -> io::Result<ExitCode> {
    let report = match run_debug(args) {
        Ok(report) => report,
        Err(error) => return refuse(&error.to_string(), err),
    };
    if report.json {
        print_debug_json(&report, out)?;
    } else if report.surface.passes() {
        print_debug_human(&report, "OK", out)?;
    } else {
        print_debug_human(&report, "REFUSED", err)?;
    }
    Ok(if report.surface.passes() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

/// Prints the human debugger report.
pub(crate) fn print_debug_human(
    report: &DebugReport,
    status: &str,
    writer: &mut impl io::Write,
) -> io::Result<()> {
    writeln!(
        writer,
        "{status}  {} — lgwks_std debugger bootstrap is default-on",
        report.root.display()
    )?;
    writeln!(writer, "SERVICE  {}", report.service_name)?;
    writeln!(writer, "FILTER   {}", report.filter)?;
    writeln!(writer, "FORMAT   {}", report.format.as_str())?;
    writeln!(writer, "SCHEMA   {}", lgwks_std::trace::OTEL_SCHEMA_VERSION)?;
    debug_check_line(
        writer,
        report.surface.default_includes_trace,
        "default feature includes trace",
    )?;
    debug_check_line(
        writer,
        report.surface.trace_includes_tracing,
        "trace includes tracing facade",
    )?;
    debug_check_line(
        writer,
        report.surface.install_includes_subscriber,
        "default feature reaches trace-install, which includes the subscriber",
    )?;
    debug_check_line(
        writer,
        report.surface.tracing_declared,
        "tracing dependency declared",
    )?;
    debug_check_line(
        writer,
        report.surface.subscriber_declared,
        "tracing-subscriber dependency declared",
    )
}

/// Prints one debugger check.
pub(crate) fn debug_check_line(
    writer: &mut impl io::Write,
    pass: bool,
    label: &str,
) -> io::Result<()> {
    let mark = if pass { "yes" } else { "no" };
    writeln!(writer, "CHECK    {mark:<3} {label}")
}

/// Prints the JSON debugger report.
pub(crate) fn print_debug_json(report: &DebugReport, out: &mut impl io::Write) -> io::Result<()> {
    let payload = lgwks_std::json::json!({
        "command": "debug",
        "admitted": report.surface.passes(),
        "root": format!("{}", report.root.display()),
        "service_name": report.service_name.as_str(),
        "filter": report.filter.as_str(),
        "format": report.format.as_str(),
        "otel": {
            "schema_version": lgwks_std::trace::OTEL_SCHEMA_VERSION
        },
        "checks": {
            "default_includes_trace": report.surface.default_includes_trace,
            "trace_includes_tracing": report.surface.trace_includes_tracing,
            "trace_includes_tracing_subscriber": report.surface.install_includes_subscriber,
            "tracing_declared": report.surface.tracing_declared,
            "tracing_subscriber_declared": report.surface.subscriber_declared
        }
    });
    let rendered = lgwks_std::json::to_string_pretty(&payload).map_err(io::Error::other)?;
    writeln!(out, "{rendered}")
}

/// The debugger doctor's own tests.
#[cfg(test)]
mod tests {
    use super::{DebugReport, DebugSurface, default_reaches, print_debug_json};

    /// `lgwks debug --json` names the OpenTelemetry schema by its version, the
    /// field an operator's pipeline reads, and carries no compiled-in URL.
    /// Source: OpenTelemetry names a schema by its semantic-convention version
    /// (opentelemetry.io/docs/specs/otel/schemas); #946 dropped the URL.
    #[test]
    fn the_json_report_names_the_schema_by_its_version() -> std::io::Result<()> {
        let report = DebugReport {
            root: std::path::PathBuf::from("repo"),
            service_name: "svc".to_owned(),
            filter: "info".to_owned(),
            format: lgwks_std::trace::DebugFormat::Json,
            surface: DebugSurface {
                default_includes_trace: true,
                trace_includes_tracing: true,
                install_includes_subscriber: true,
                tracing_declared: true,
                subscriber_declared: true,
            },
            json: true,
        };
        let mut out = Vec::new();
        print_debug_json(&report, &mut out)?;
        let text = String::from_utf8_lossy(&out);
        let expected = format!(
            "\"schema_version\": \"{}\"",
            lgwks_std::trace::OTEL_SCHEMA_VERSION
        );
        assert!(
            text.contains(&expected),
            "the report names the version: {text}"
        );
        assert!(
            !text.contains("schema_url"),
            "the report carries no URL key: {text}"
        );
        Ok(())
    }

    /// A `default` that names a feature which enables `trace` is default-on.
    ///
    /// Derived from issue #732: the default feature set must carry every
    /// capability, and `lgwks_std` states that as one name. The requirement it
    /// proves is "the doctor reads the default set as cargo resolves it".
    #[test]
    fn a_default_naming_a_feature_that_enables_trace_reaches_it() {
        let manifest = "default = [\"full\"]\n\nfull = [\"core\", \"trace\", \"hash\"]\n";
        assert!(default_reaches(manifest, "trace"));
    }

    /// A manifest whose default never reaches `trace` is reported as such.
    #[test]
    fn a_default_that_never_reaches_trace_is_not_claimed() {
        let manifest = "default = [\"core\"]\n\ncore = []\n\ntrace = [\"dep:tracing\"]\n";
        assert!(!default_reaches(manifest, "trace"));
    }

    /// A forwarding entry (`crate/feature`) names no feature of this crate, so
    /// following it must not claim a capability this crate does not own.
    #[test]
    fn a_forwarded_entry_is_not_followed_as_a_local_feature() {
        let manifest = "default = [\"lgwks_std/trace\"]\n";
        assert!(!default_reaches(manifest, "trace"));
    }
}
