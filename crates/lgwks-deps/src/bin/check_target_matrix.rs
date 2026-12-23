//! The declared target matrix, executed (#276, ADR 0003): one `cargo check` per
//! target and per crate, with each check's outcome printed and bounded.
//!
//! This was a shell script until 2026-10-22. It is Rust because the repository
//! holds Rust, and because the claim it makes — "the Rust-only surface builds
//! for every target we declare" — is now stated beside the decision that makes
//! the *default* set carry C: `hash`'s backend compiles C per target, so a
//! required check may not name the default set. The default set is checked too,
//! and a failure of it is exempt only when the exact cc-rs toolchain phrases
//! appear, which keeps the exemption from becoming a lid over a real regression.
//!
//! Usage: `check-target-matrix [--list] [TARGET ...]`: the named targets alone, or
//! with none named every declared target plus the host triple. `--list` prints each check's cargo
//! command and runs none.

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::process::{Command, ExitCode};

/// The targets the estate declares support for.
const DEFAULT_TARGETS: [&str; 6] = [
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "wasm32-wasip1",
    "x86_64-unknown-freebsd",
    "aarch64-linux-android",
    "aarch64-apple-ios",
];

/// The phrase a cc-rs refusal carries.
const CC_PREFIX: &str = "error occurred in cc-rs";
/// The half of the exemption that names the reason: no compiler for the target.
const CC_MISSING: [&str; 2] = ["failed to find tool", "did not execute successfully"];

/// Why the matrix could not run.
#[derive(Debug)]
enum MatrixError {
    /// An operating-system call refused.
    Io(std::io::Error),
    /// `rustc -vV` printed no host line.
    NoHostLine,
    /// rustup could not install a declared target.
    Unreachable {
        /// The target that could not be installed.
        target: String,
        /// What rustup said.
        cause: String,
    },
}

impl Display for MatrixError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io(ref cause) => write!(formatter, "{cause}"),
            Self::NoHostLine => formatter.write_str("rustc -vV printed no host line"),
            Self::Unreachable {
                ref target,
                ref cause,
            } => write!(formatter, "rustup could not install {target}: {cause}"),
        }
    }
}

impl Error for MatrixError {}

impl From<std::io::Error> for MatrixError {
    fn from(cause: std::io::Error) -> Self {
        Self::Io(cause)
    }
}

/// One check's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The target built the set.
    Pass,
    /// This runner has no C toolchain for the target, which the check names.
    Exempt,
    /// A failure that is not the declared exemption.
    Fail,
}

impl Verdict {
    /// The word the summary prints.
    fn label(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Exempt => "exempt",
            Self::Fail => "FAIL",
        }
    }
}

/// One check as the matrix runs it: a target, a crate and a feature set.
struct Check {
    /// What the check is, for the printed line.
    label: String,
    /// The cargo arguments, in order.
    arguments: Vec<String>,
    /// Whether a missing C toolchain is the declared exemption for it.
    exemptible: bool,
}

impl Check {
    /// Runs the check and returns its verdict with the compiler's output.
    fn run(&self) -> (Verdict, String) {
        let output = match Command::new("cargo")
            .args(["check", "--locked"])
            .args(&self.arguments)
            .env("RUSTFLAGS", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("CARGO_TERM_COLOR", "never")
            .output()
        {
            Ok(output) => output,
            Err(cause) => return (Verdict::Fail, format!("cargo did not run: {cause}")),
        };
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        if output.status.success() {
            return (Verdict::Pass, text);
        }
        if self.exemptible && is_exempt(&text) {
            return (Verdict::Exempt, text);
        }
        (Verdict::Fail, text)
    }
}

/// True when a failure is the declared C-toolchain exemption: a cc-rs refusal
/// whose cause is a compiler this runner does not have for the target.
fn is_exempt(text: &str) -> bool {
    text.contains(CC_PREFIX) && CC_MISSING.iter().any(|phrase| text.contains(phrase))
}

/// The lines of a failed check that name its cause: each error, each warning
/// (`build.warnings = "deny"` fails a check on a warning alone, run 49743768084)
/// and each `-->` location.
fn cause_lines(output: &str) -> impl Iterator<Item = &str> {
    output.lines().filter(|line| {
        line.starts_with("error")
            || line.starts_with("warning")
            || line.trim_start().starts_with("-->")
    })
}

/// The host triple, so the matrix always checks the machine it runs on.
fn host_triple() -> Result<String, MatrixError> {
    let output = Command::new("rustc").args(["-vV"]).output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let host = text
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::trim))
        .ok_or(MatrixError::NoHostLine)?;
    Ok(host.to_owned())
}

/// Installs `target` when rustup does not have it yet, reporting whether it did.
fn ensure_target(target: &str) -> Result<bool, MatrixError> {
    let installed = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()?;
    let listed = String::from_utf8_lossy(&installed.stdout);
    if listed.lines().any(|line| line.trim() == target) {
        return Ok(false);
    }
    let added = Command::new("rustup")
        .args(["target", "add", target])
        .output()?;
    if added.status.success() {
        return Ok(true);
    }
    Err(MatrixError::Unreachable {
        target: target.to_owned(),
        cause: String::from_utf8_lossy(&added.stderr).trim().to_owned(),
    })
}

/// The checks for one target: required first, then the recorded ones.
fn checks_for(target: &str) -> Vec<Check> {
    let mut checks = Vec::new();
    let mut push = |crate_name: &str, features: &[&str], exemptible: bool| {
        // CI's builds deny warnings, so a check that lets one pass would call a
        // target green that CI refuses (run 47344169413, an import unused off Unix).
        let mut arguments = vec![
            "--config".to_owned(),
            "build.warnings=\"deny\"".to_owned(),
            "--target".to_owned(),
            target.to_owned(),
            "-p".to_owned(),
            crate_name.to_owned(),
        ];
        arguments.extend(features.iter().map(|feature| (*feature).to_owned()));
        checks.push(Check {
            label: format!(
                "{target} :: cargo check -p {crate_name} {}",
                features.join(" ")
            ),
            arguments,
            exemptible,
        });
    };
    // Required: the Rust-only surface, on every target. No `hash` backend, no
    // `http`, no grammar, so no C compiler is involved.
    push("lgwks_std", &["--no-default-features"], false);
    push(
        "lgwks_std",
        &["--no-default-features", "--features", "trace"],
        false,
    );
    push(
        "lgwks_std",
        &["--no-default-features", "--features", "random"],
        false,
    );
    // The gate crate's own default selection is empty and pure Rust, so this is
    // required: a storefront that needed C to build would not be a storefront.
    push("lgwks_deps", &[], false);
    // Recorded: the default sets. `lgwks_std`'s carries `hash`, whose backend
    // compiles C per target, and `lgwks_ast`'s carries the grammars. The cheaper
    // one runs first: once a target has shown it has no C compiler, the other is
    // exempt by the same reason, and spending a minute proving it again is how a
    // five-minute job became a six-minute one (run 39812986575).
    push("lgwks_ast", &[], true);
    push("lgwks_std", &[], true);
    checks
}

/// Why one target could not be run at all.
#[derive(Debug)]
struct TargetError {
    /// The target.
    target: String,
    /// What went wrong.
    cause: String,
}

impl Display for TargetError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.target, self.cause)
    }
}

impl Error for TargetError {}

/// What a completed matrix found.
struct Summary {
    /// Checks that failed and were not the declared exemption.
    failures: usize,
    /// Checks this runner had no C toolchain for.
    exempt: usize,
}

/// The targets a run checks, each once: the named ones, or with none named every
/// declared target and the host.
fn covered(named: &[String], host: &str) -> Vec<String> {
    let wanted: Vec<&str> = if named.is_empty() {
        DEFAULT_TARGETS.into_iter().chain([host]).collect()
    } else {
        named.iter().map(String::as_str).collect()
    };
    let mut all: Vec<String> = Vec::new();
    for target in wanted {
        if !all.iter().any(|held| held == target) {
            all.push(target.to_owned());
        }
    }
    all
}

/// Runs the matrix for `targets`, writing every line to `out`.
fn run(out: &mut impl Write, targets: &[String]) -> Result<Summary, MatrixError> {
    let host = host_triple()?;
    let all = covered(targets, &host);
    writeln!(
        out,
        "cross-target matrix: host {host}, {} target(s)",
        all.len()
    )?;
    let mut summary = Summary {
        failures: 0,
        exempt: 0,
    };
    for target in &all {
        writeln!(out, "\n=== {target}")?;
        match ensure_target(target) {
            Ok(true) => writeln!(out, "  added {target}")?,
            Ok(false) => {}
            Err(cause) => {
                let error = TargetError {
                    target: target.clone(),
                    cause: cause.to_string(),
                };
                lgwks_std::trace::debug!(error = %error, "matrix: the target is unreachable here");
                writeln!(out, "  FAIL  {error}")?;
                summary.failures = summary.failures.saturating_add(1);
                continue;
            }
        }
        let mut no_c_toolchain = false;
        for check in checks_for(target) {
            if check.exemptible && no_c_toolchain {
                summary.exempt = summary.exempt.saturating_add(1);
                writeln!(out, "  exempt    0s  {}", check.label)?;
                writeln!(
                    out,
                    "          not attempted: this target has no C toolchain, established by the check above"
                )?;
                continue;
            }
            let started = std::time::Instant::now();
            let (verdict, output) = check.run();
            let seconds = started.elapsed().as_secs();
            writeln!(
                out,
                "  {:<6} {seconds:>4}s  {}",
                verdict.label(),
                check.label
            )?;
            match verdict {
                Verdict::Pass => {}
                Verdict::Exempt => {
                    summary.exempt = summary.exempt.saturating_add(1);
                    no_c_toolchain = true;
                    for line in cause_lines(&output) {
                        writeln!(out, "          {line}")?;
                    }
                    writeln!(
                        out,
                        "          not exercised here: no C toolchain for {target}; a new failure on this line is a regression"
                    )?;
                }
                Verdict::Fail => {
                    summary.failures = summary.failures.saturating_add(1);
                    for line in cause_lines(&output) {
                        writeln!(out, "          {line}")?;
                    }
                }
            }
        }
    }
    writeln!(
        out,
        "\n{} check(s) exempt for a missing C toolchain",
        summary.exempt
    )?;
    if summary.failures == 0 {
        writeln!(out, "target matrix passed")?;
    } else {
        writeln!(
            out,
            "target matrix failed: {} required or unexpected failure(s)",
            summary.failures
        )?;
    }
    Ok(summary)
}

/// Writes each check's cargo command for `targets` to `out`, running none.
fn list(out: &mut impl Write, targets: &[String]) -> Result<(), MatrixError> {
    // Named targets are the whole list, so only a bare list asks rustc for the host.
    let host = if targets.is_empty() {
        host_triple()?
    } else {
        String::new()
    };
    for target in covered(targets, &host) {
        for check in checks_for(&target) {
            writeln!(out, "cargo check --locked {}", check.arguments.join(" "))?;
        }
    }
    Ok(())
}

/// Whether `word` is spelled as rustc spells a target: lower-case letters, digits,
/// `_`, `.` and `-`, and no `-` first. Whether the target exists is rustup's answer.
fn spells_target(word: &str) -> bool {
    word.starts_with(|ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        && word
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || "_.-".contains(ch))
}

/// Says on stderr why nothing was checked, and returns the exit code for it.
fn refuse(cause: &str) -> ExitCode {
    let stderr = io::stderr();
    let mut err = stderr.lock();
    let _reported = writeln!(err, "check-target-matrix: {cause}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let given: Vec<String> = std::env::args().skip(1).collect();
    let listing = given.first().is_some_and(|first| first == "--list");
    let arguments: Vec<String> = given.into_iter().skip(usize::from(listing)).collect();
    if let Some(word) = arguments.iter().find(|word| !spells_target(word)) {
        return refuse(&format!(
            "{word:?} is no target; usage: check-target-matrix [--list] [TARGET ...]"
        ));
    }
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if listing {
        return match list(&mut out, &arguments) {
            Ok(()) => ExitCode::SUCCESS,
            Err(cause) => {
                lgwks_std::trace::debug!(error = %cause, "matrix: the list could not be written");
                refuse(&cause.to_string())
            }
        };
    }
    let summary = match run(&mut out, &arguments) {
        Ok(summary) => summary,
        Err(cause) => {
            lgwks_std::trace::debug!(error = %cause, "matrix: the run could not start");
            return refuse(&cause.to_string());
        }
    };
    if summary.failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_TARGETS, Verdict, cause_lines, checks_for, covered, is_exempt};

    /// Source: queue run 51161778286. Each of six rows named one target and
    /// checked the host after it, 94 s a row. Requirement proved: a row checks
    /// the targets it names alone, and a run that names none checks each
    /// declared target and the host once.
    #[test]
    fn a_named_target_is_the_whole_run_and_the_host_is_checked_once() {
        let named = ["wasm32-wasip1".to_owned()];
        assert_eq!(covered(&named, "aarch64-unknown-linux-gnu"), named);
        assert_eq!(covered(&[], "aarch64-unknown-linux-gnu"), DEFAULT_TARGETS);
        let mac = covered(&[], "aarch64-apple-darwin");
        assert_eq!(mac.len(), DEFAULT_TARGETS.len().saturating_add(1));
        assert_eq!(mac.last().map(String::as_str), Some("aarch64-apple-darwin"));
    }

    /// The exemption needs both halves: a cc-rs refusal *and* a missing tool.
    #[test]
    fn only_a_cc_toolchain_refusal_is_exempt() {
        let missing = "error occurred in cc-rs: failed to find tool \"x86_64-linux-musl-gcc\": No such file or directory";
        assert!(is_exempt(missing), "a missing compiler is the exemption");
        let real = "error[E0432]: unresolved import `lgwks_std::hash`";
        assert!(!is_exempt(real), "a Rust error is never exempt");
        let partial = "error occurred in cc-rs: command failed";
        assert!(
            !is_exempt(partial),
            "a cc-rs failure with no missing tool is not the exemption"
        );
    }

    /// A denied warning fails a check with no error of its own, so the report
    /// names the warning and where it is, and drops cargo's progress lines.
    #[test]
    fn a_failure_reports_its_warnings_errors_and_locations() {
        let output = "    Checking lgwks_deps v14.0.0\nwarning: unused import: `std::os::fd`\n  --> src/lib.rs:3:5\n\nerror: warnings are denied by `build.warnings` configuration\n";
        assert_eq!(
            cause_lines(output).collect::<Vec<_>>(),
            [
                "warning: unused import: `std::os::fd`",
                "  --> src/lib.rs:3:5",
                "error: warnings are denied by `build.warnings` configuration",
            ],
            "the cause of a denied warning reaches the log"
        );
    }

    /// The required checks name no C-carrying set; the recorded ones do.
    #[test]
    fn the_required_checks_are_the_rust_only_surface() {
        let checks = checks_for("wasm32-wasip1");
        let required: Vec<&str> = checks
            .iter()
            .filter(|check| !check.exemptible)
            .map(|check| check.label.as_str())
            .collect();
        assert_eq!(required.len(), 4, "four required checks per target");
        for label in required {
            assert!(
                label.contains("--no-default-features") || label.contains("lgwks_deps"),
                "a required check may not name a set that compiles C: {label}"
            );
        }
        assert_eq!(
            checks.iter().filter(|check| check.exemptible).count(),
            2,
            "the two default sets are the recorded checks"
        );
    }

    /// Every check carries the target it was built for.
    #[test]
    fn every_check_names_its_target() {
        for check in checks_for("aarch64-apple-ios") {
            assert!(
                check
                    .arguments
                    .iter()
                    .any(|argument| argument == "aarch64-apple-ios"),
                "{} does not name its target",
                check.label
            );
        }
        assert_eq!(Verdict::Pass.label(), "pass");
        assert_eq!(Verdict::Fail.label(), "FAIL");
    }
}
