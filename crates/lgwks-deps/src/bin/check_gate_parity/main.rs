//! Asserts `scripts/gate-lanes.toml` and `.github/workflows/ci.yml` describe one gate.
//!
//! Issue #127 refused the claim "the script is the single definition of the
//! gate" while the workflow was free to invent its own commands. A second
//! hand-copied list drifts, and each side still looks green on its own terms.
//! This check makes the drift loud.
//!
//! Rules:
//!   1. Lane-id bijection. Every lane that names a `ci_step` claims a step of
//!      that name in ci.yml, and every gate step in ci.yml (everything but the
//!      toolchain pin, the checkout and the setup steps) is claimed by exactly
//!      one lane. A lane may instead name a `ci_job`, for a job whose `run:`
//!      steps are unnamed; that job must exist.
//!   2. Command agreement. For a shared lane (`surfaces = "local ci"`) that
//!      carries a `command`, every `&&`-separated part of that command is a
//!      segment of the step's run body. A shortened command is a different
//!      command and fails.
//!   3. Builtin agreement. A `builtin` lane that runs in CI must be invoked as
//!      `cargo run --locked -p lgwks_deps --bin ci-local -- --lane <id>`, so the
//!      text of the check exists once.
//!   4. Toolchain agreement. Every `toolchain:` pin in `ci.yml` and `pages.yml`
//!      is the manifest's `toolchain.release`; the nightly is named in
//!      `rust-toolchain.toml` alone (ADR 0066).
//!   5. Hosted runners only. No line of any workflow names `self-hosted` in any
//!      case, and a `runs-on:` expression reads only a matrix value: the
//!      repository is public, so a self-hosted runner would execute a fork's
//!      pull request on the machine that hosts it (province#9,
//!      INV-CI-RUNNER-CLASS-1).
//!   6. One home per moved test. Every `test(...)` selector of the `app-builds`
//!      lane is excluded by the `tests` lane and run by an `apps` row of ci.yml,
//!      so a test the split moved runs once, neither twice nor never (ADR 0028).
//!   7. No neutered lane. A step the gate runs does not end in success whatever
//!      its command did (`|| true`, `|| :`, `|| exit 0`, a final `; true`), and
//!      no job or step carries an `if:` that is always false or
//!      `continue-on-error: true` (#911 item 4). Rule 2 reads `||` as `&&` so
//!      a lane's parts still match; this rule is what refuses the escape.
//!   8. No other repository's reusable workflow. No job of any workflow `uses:`
//!      a `.github/workflows/` file of another repository: GitHub refuses a
//!      public repository's call to a private one before any job starts, which
//!      failed `logical_ci.yml` in 0 s on every run (ADR 0029).
//!   9. A sliced row runs its slice. A job that gives a suite `slice:` rows
//!      passes `--partition` in every step that runs that suite (#923), and
//!      its rows name each of `slice:1/M` to `slice:M/M` once.
//!  10. The wrapper ships with the toolchain: the hosted action installs `clippy`
//!      on every toolchain, for the `clippy-driver` the cargo config runs (`wrapper.rs`).
//!  11. Only the required row waits on the doc tests, whose cache key is their own (#1095).
//!  12. Every `curl` of every workflow and action has a `--max-time` (`bounded_fetch.rs`).
//!
//! Usage: `check-gate-parity [ROOT]`. Exit 0 when all rules hold.

mod bounded_fetch;
#[cfg(test)]
mod cache_budget;
mod command;
mod doc_path;
mod errexit;
mod lane_split;
mod lanes;
mod neuter;
mod partitions;
#[cfg(test)]
mod platform_gates;
mod reader;
mod runners;
mod shell;
#[cfg(test)]
mod sim_lane_split;
#[cfg(test)]
mod sim_partitions;
#[cfg(test)]
mod sim_pins;
mod workflow_calls;
mod wrapper;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lane_split::split_problems;
use lanes::{Manifest, read_manifest};
use reader::{Step, read_workflow};
use runners::self_hosted_problems;
use workflow_calls::foreign_workflow_problems;

/// The lane table, relative to the repository root.
const MANIFEST_REL: &str = "scripts/gate-lanes.toml";

/// The workflow, relative to the repository root.
const WORKFLOW_REL: &str = ".github/workflows/ci.yml";

/// The Pages workflow, relative to the repository root. It installs its toolchain
/// through the same action as `ci.yml`, so its pin is held to the manifest too.
const PAGES_REL: &str = ".github/workflows/pages.yml";

/// The workflows only rules 5 and 7 read: logical_ci (ADR 0029), the consumer gate, the
/// cache budget (ADR 0041), the Linux test image (ADR 0115) and the Dependabot merge.
const OTHER_WORKFLOWS_REL: [&str; 5] = [
    ".github/workflows/dependabot-merge.yml",
    ".github/workflows/logical_ci.yml",
    ".github/workflows/consumer-gate.yml",
    ".github/workflows/cache-budget.yml",
    ".github/workflows/ci-image.yml",
];

/// Step-name prefixes that are setup, not gate.
const SKIP_STEP_PREFIXES: [&str; 7] = [
    "Pin Rust", "Checkout", "Install", "Set up", "Upload", "Download", "Cache",
];

/// Why the check could not run.
#[derive(Debug)]
enum ParityError {
    /// A file could not be read.
    Io {
        /// What was being read.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// The verdict could not be written to its handle.
    Write(io::Error),
}

impl fmt::Display for ParityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io {
                ref path,
                ref cause,
            } => write!(formatter, "{}: {cause}", path.display()),
            Self::Write(ref cause) => write!(formatter, "writing the verdict: {cause}"),
        }
    }
}

impl std::error::Error for ParityError {}

impl From<io::Error> for ParityError {
    fn from(cause: io::Error) -> Self {
        Self::Write(cause)
    }
}

/// Logs `error` at the site that produced it, then hands it back as the `Err`.
fn fail<T>(error: ParityError, site: &'static str) -> Result<T, ParityError> {
    lgwks_std::trace::debug!(error = ?error, site, "returning an error to the caller");
    Err(error)
}

/// Reads a file whole, naming it when it cannot be read.
fn read(path: &Path) -> Result<String, ParityError> {
    fs::read_to_string(path).or_else(|cause| {
        let path = path.to_path_buf();
        fail(ParityError::Io { path, cause }, "read")
    })
}

/// Collapses runs of whitespace to single spaces.
fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `&&`-separated parts of a lane command, normalised.
fn command_parts(command: &str) -> Vec<String> {
    command
        .split("&&")
        .map(normalise)
        .filter(|part| !part.is_empty())
        .collect()
}

/// The logical lines of a step body, normalised.
///
/// A `run: |` block keeps newlines and each line is its own command, except a
/// wrapped option line belongs to the command before it. The command segments
/// below start from it; rule 7 lexes the body whole (`shell`).
fn logical_lines(run: &str) -> Vec<String> {
    let mut logical: Vec<String> = Vec::new();
    let mut current = String::new();
    for raw in run.lines() {
        let line = normalise(raw);
        if line.is_empty() {
            continue;
        }
        if !current.is_empty() && (line.starts_with('-') || current.ends_with('\\')) {
            current = normalise(&format!("{} {line}", current.trim_end_matches('\\')));
            continue;
        }
        if !current.is_empty() {
            logical.push(current);
        }
        current = line;
    }
    if !current.is_empty() {
        logical.push(current);
    }
    logical
}

/// Splits a step body into comparable command segments: `&&` and `||` are the
/// separators within a logical line.
fn step_segments(run: &str) -> Vec<String> {
    logical_lines(run)
        .iter()
        .flat_map(|line| {
            line.replace("||", "&&")
                .split("&&")
                .map(normalise)
                .collect::<Vec<_>>()
        })
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Whether a step is part of the gate rather than setup.
fn is_gate_step(step: &Step) -> bool {
    !SKIP_STEP_PREFIXES
        .iter()
        .any(|prefix| step.name.starts_with(prefix))
}

/// Every `toolchain: "<version>"` pin in the workflow text.
fn toolchain_pins(workflow: &str) -> Vec<String> {
    let mut pins = Vec::new();
    for (start, _) in workflow.match_indices("toolchain:") {
        let Some(rest) = workflow.get(start.saturating_add("toolchain:".len())..) else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with(['"', '\'']) {
            continue;
        }
        let Some(body) = rest.get(1..) else {
            continue;
        };
        if let Some(end) = body.find(['"', '\''])
            && let Some(version) = body.get(..end)
            && !version.is_empty()
        {
            pins.push(version.to_owned());
        }
    }
    pins
}

/// The rule-4 violations of one workflow: it pins a toolchain other than
/// `toolchain.release`, the stable release jobs build on (ADR 0066). The nightly
/// every other job builds on is named in `rust-toolchain.toml` alone, which
/// hosted-rust reads, so a Dependabot bump of that one file moves every job.
///
/// Every pin, not any pin: one job left on another toolchain builds a different
/// compiler's output while the manifest names another.
fn pin_problems(manifest: &Manifest, workflow: &str, text: &str) -> Vec<String> {
    let release = manifest.release.as_str();
    let drifted: BTreeSet<String> = toolchain_pins(text)
        .into_iter()
        .filter(|pin| pin.as_str() != release)
        .collect();
    if drifted.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "{workflow} pins {drifted:?}, but a workflow may pin only toolchain.release {release:?}; \
         the nightly is named in rust-toolchain.toml alone"
    )]
}

/// The rule violations between the lane table and the workflow. Empty means they agree.
fn check_parity(manifest_text: &str, workflow_text: &str) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let manifest = read_manifest(manifest_text);
    let jobs = read_workflow(workflow_text);

    let mut steps_by_name: BTreeMap<&str, &Step> = BTreeMap::new();
    let mut gate_steps: BTreeMap<&str, &Step> = BTreeMap::new();
    for job in &jobs {
        for step in &job.steps {
            steps_by_name.insert(step.name.as_str(), step);
            if is_gate_step(step) {
                gate_steps.insert(step.name.as_str(), step);
            }
        }
    }
    let job_names: BTreeSet<&str> = jobs.iter().map(|job| job.name.as_str()).collect();

    let mut claimed_steps: BTreeMap<String, String> = BTreeMap::new();
    let mut claimed_jobs: BTreeMap<String, String> = BTreeMap::new();
    for lane in &manifest.lanes {
        if !lane.surfaces.iter().any(|surface| surface == "ci") {
            continue;
        }
        if lane.ci_step.is_none() && lane.ci_job.is_none() {
            problems.push(format!(
                "{}: ci lane names neither ci_step nor ci_job",
                lane.id
            ));
            continue;
        }
        if let Some(ci_step) = lane.ci_step.as_deref() {
            let Some(step) = steps_by_name.get(ci_step) else {
                problems.push(format!(
                    "{}: ci_step {ci_step:?} is not a step in ci.yml",
                    lane.id
                ));
                continue;
            };
            if let Some(owner) = claimed_steps.get(ci_step) {
                problems.push(format!(
                    "{}: ci_step {ci_step:?} is already claimed by {owner}",
                    lane.id
                ));
            }
            claimed_steps.insert(ci_step.to_owned(), lane.id.clone());
            if lane.builtin.is_some() {
                let expected = format!(
                    "cargo run --locked -p lgwks_deps --bin ci-local -- --lane {}",
                    lane.id
                );
                if !normalise(&step.run).contains(&expected) {
                    let shown: String = normalise(&step.run).chars().take(80).collect();
                    problems.push(format!(
                        "{}: builtin must run as {expected:?}, step runs {shown:?}",
                        lane.id
                    ));
                }
            } else if let Some(command) = lane.command.as_deref()
                && lane.surfaces.iter().any(|surface| surface == "local")
            {
                let segments = step_segments(&step.run);
                let commands = command::run_commands(&step.run);
                for part in command_parts(command) {
                    if !segments.contains(&part) && !commands.contains(&part) {
                        let shown: Vec<&String> = segments.iter().take(4).collect();
                        problems.push(format!(
                            "{}: command part {part:?} is not a command of ci.yml step {ci_step:?} \
                             (which runs {shown:?})",
                            lane.id
                        ));
                    }
                }
            }
        }
        if let Some(ci_job) = lane.ci_job.as_deref() {
            if job_names.contains(ci_job) {
                claimed_jobs.insert(ci_job.to_owned(), lane.id.clone());
            } else {
                problems.push(format!(
                    "{}: ci_job {ci_job:?} is not a job in ci.yml",
                    lane.id
                ));
            }
        }
    }

    for (name, step) in &gate_steps {
        if claimed_steps.contains_key(*name) || claimed_jobs.contains_key(&step.job) {
            continue;
        }
        problems.push(format!(
            "ci.yml step {name:?} is not claimed by any lane in {MANIFEST_REL}"
        ));
    }

    problems.extend(pin_problems(&manifest, "ci.yml", workflow_text));
    problems.extend(self_hosted_problems("ci.yml", workflow_text));
    problems.extend(foreign_workflow_problems("ci.yml", workflow_text));
    problems.extend(partitions::problems("ci.yml", workflow_text));
    problems.extend(split_problems(manifest_text, workflow_text));
    problems.extend(neuter::problems(&jobs, &claimed_steps));
    problems
}

/// Runs the check over `root`, writing its verdict to the two handles.
fn execute(root: &Path, out: &mut impl Write, err: &mut impl Write) -> Result<u8, ParityError> {
    let manifest_text = read(&root.join(MANIFEST_REL))?;
    let workflow_text = read(&root.join(WORKFLOW_REL))?;
    let pages_text = read(&root.join(PAGES_REL))?;
    let manifest = read_manifest(&manifest_text);
    let mut problems = check_parity(&manifest_text, &workflow_text);
    problems.extend(doc_path::problems(&workflow_text));
    problems.extend(pin_problems(&manifest, "pages.yml", &pages_text));
    problems.extend(foreign_workflow_problems("pages.yml", &pages_text));
    problems.extend(wrapper::committed_problems(root)?);
    problems.extend(bounded_fetch::committed_problems(root)?);
    for rel in OTHER_WORKFLOWS_REL {
        problems.extend(foreign_workflow_problems(rel, &read(&root.join(rel))?));
    }
    // Rule 5 reads every workflow file, listed or not; `check_parity` already read ci.yml.
    for rel in bounded_fetch::workflow_files(root)? {
        if rel != WORKFLOW_REL {
            problems.extend(self_hosted_problems(&rel, &read(&root.join(&rel))?));
        }
    }
    if !problems.is_empty() {
        writeln!(err, "gate parity refused: {} problem(s)", problems.len())?;
        for problem in &problems {
            writeln!(err, "  - {problem}")?;
        }
        return Ok(1);
    }
    let shared = manifest
        .lanes
        .iter()
        .filter(|lane| {
            lane.surfaces.iter().any(|surface| surface == "local")
                && lane.surfaces.iter().any(|surface| surface == "ci")
        })
        .count();
    writeln!(
        out,
        "gate parity: {} lane(s) declared, {} required, {shared} shared between local and ci; \
         lane ids, commands and toolchain agree",
        manifest.lanes.len(),
        manifest.required
    )?;
    Ok(0)
}

fn main() -> ExitCode {
    let root = match std::env::args_os().nth(1) {
        Some(argument) => PathBuf::from(argument),
        None => PathBuf::from("."),
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let stderr = io::stderr();
    let mut err = stderr.lock();
    match execute(&root, &mut out, &mut err) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            if writeln!(err, "{error}").is_err() {
                return ExitCode::from(2);
            }
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MANIFEST_REL, PAGES_REL, WORKFLOW_REL, check_parity, pin_problems, self_hosted_problems,
        step_segments,
    };
    use std::error::Error;
    use std::path::{Path, PathBuf};

    type TestResult = Result<(), Box<dyn Error>>;

    /// The repository this crate sits in.
    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// The committed lane table and workflow.
    fn files() -> Result<(String, String), Box<dyn Error>> {
        Ok((
            std::fs::read_to_string(root().join(MANIFEST_REL))?,
            std::fs::read_to_string(root().join(WORKFLOW_REL))?,
        ))
    }

    /// The `release = "..."` pin of a lane table, refused when it names none.
    fn pinned(manifest: &str) -> Result<String, Box<dyn Error>> {
        let release = super::read_manifest(manifest).release;
        if release.is_empty() {
            return Err("the manifest pins no release".into());
        }
        Ok(release)
    }

    #[test]
    fn the_repository_currently_agrees() -> TestResult {
        let (manifest, workflow) = files()?;
        assert_eq!(
            check_parity(&manifest, &workflow),
            Vec::<String>::new(),
            "the gate agrees"
        );
        Ok(())
    }

    #[test]
    fn a_required_checker_removed_from_ci_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let mutated = workflow.replace(
            "      - name: Check formatting",
            "      - name: Skipped formatting",
        );
        let problems = check_parity(&manifest, &mutated);
        assert!(
            !problems.is_empty(),
            "renaming a gate step must break parity"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("Check formatting")),
            "{problems:?}"
        );
        Ok(())
    }

    #[test]
    fn a_required_checker_removed_from_the_manifest_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let mutated = manifest.replacen("ci_step = \"Check formatting\"\n", "", 1);
        let problems = check_parity(&mutated, &workflow);
        assert!(
            !problems.is_empty(),
            "dropping a lane's ci_step must break parity"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("Check formatting")),
            "{problems:?}"
        );
        Ok(())
    }

    /// `manifest` with `from` replaced by `to`, refusing a substitution that
    /// found nothing.
    ///
    /// A control whose mutation is a no-op proves nothing: when the format lane
    /// gained a second command, the old anchor stopped matching and the test
    /// failed at its assertion instead of saying the fixture had drifted.
    fn substituted(manifest: &str, from: &str, to: &str) -> String {
        let mutated = manifest.replacen(from, to, 1);
        assert_ne!(
            mutated, manifest,
            "the fixture text the control mutates must exist: {from}"
        );
        mutated
    }

    /// The `command = ...` line of lane `id`, read from the lane table itself.
    ///
    /// A control that carried its own copy of the line broke on every edit to
    /// the lane (#639); one that reads the line mutates whatever the lane says.
    fn command_line<'m>(manifest: &'m str, id: &str) -> Result<&'m str, Box<dyn Error>> {
        let anchor = format!("id = \"{id}\"\n");
        let (_, rest) = manifest
            .split_once(&anchor)
            .ok_or_else(|| format!("the lane table has no lane `{id}`"))?;
        let line = rest
            .lines()
            .take_while(|line| *line != "[[lane]]")
            .find(|line| line.starts_with("command = "))
            .ok_or_else(|| format!("lane `{id}` has no command"))?;
        Ok(line)
    }

    #[test]
    fn a_substituted_command_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let format = command_line(&manifest, "format")?;
        let shortened = substituted(&manifest, format, "command = \"cargo fmt --all\"");
        let problems = check_parity(&shortened, &workflow);
        assert!(
            !problems.is_empty(),
            "a substituted command must break parity"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("cargo fmt --all")),
            "{problems:?}"
        );
        let wholesale = substituted(
            &manifest,
            format,
            "command = \"cargo clippy --workspace --all-targets --locked -- -D warnings\"",
        );
        assert!(
            !check_parity(&wholesale, &workflow).is_empty(),
            "a wholesale substitution must break parity"
        );
        Ok(())
    }

    #[test]
    fn folded_commands_keep_option_continuations_together() {
        let step = "cargo clippy --locked --manifest-path crates/lgwks-std/Cargo.toml\n\
                    --all-targets --all-features -- -D warnings &&\n\
                    cargo fmt --all -- --check";
        assert_eq!(
            step_segments(step),
            vec![
                "cargo clippy --locked --manifest-path crates/lgwks-std/Cargo.toml --all-targets --all-features -- -D warnings",
                "cargo fmt --all -- --check",
            ],
            "a wrapped option line belongs to the command before it"
        );
    }

    #[test]
    fn a_builtin_must_route_through_the_coordinator() -> TestResult {
        let (manifest, workflow) = files()?;
        let mutated = workflow.replace(
            "cargo run --locked -p lgwks_deps --bin ci-local -- --lane unwrap-scan",
            "grep -rn '\\.unwrap()' crates",
        );
        let problems = check_parity(&manifest, &mutated);
        assert!(
            !problems.is_empty(),
            "a pasted builtin body must break parity"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("unwrap-scan")),
            "{problems:?}"
        );
        Ok(())
    }

    #[test]
    fn a_toolchain_mismatch_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let pin = pinned(&manifest)?;
        let mutated = manifest.replacen(
            &format!("release = \"{pin}\""),
            "release = \"0.0.0-mismatch\"",
            1,
        );
        assert_ne!(
            mutated, manifest,
            "the mutation must actually change the manifest"
        );
        let problems = check_parity(&mutated, &workflow);
        assert!(!problems.is_empty(), "a toolchain drift must break parity");
        assert!(
            problems.iter().any(|problem| problem.contains("toolchain")),
            "{problems:?}"
        );
        Ok(())
    }

    #[test]
    fn one_drifted_job_pin_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let pin = pinned(&manifest)?;
        let mutated = workflow.replacen(
            &format!("toolchain: \"{pin}\""),
            "toolchain: \"0.0.0-drifted\"",
            1,
        );
        assert_ne!(mutated, workflow, "the mutation must change the workflow");
        assert!(
            mutated.contains(&format!("toolchain: \"{pin}\"")),
            "the other jobs still agree"
        );
        let problems = check_parity(&manifest, &mutated);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("0.0.0-drifted")),
            "{problems:?}"
        );
        Ok(())
    }

    /// #1282: the nightly is named in rust-toolchain.toml alone, so a workflow
    /// that pins it is refused by name, and one that pins nothing is clean.
    #[test]
    fn a_workflow_that_pins_the_nightly_is_refused_by_name() -> TestResult {
        let (manifest, workflow) = files()?;
        let (read, release) = (super::read_manifest(&manifest), pinned(&manifest)?);
        let toolchain = std::fs::read_to_string(root().join("rust-toolchain.toml"))?;
        let channel = toolchain.split('"').nth(1).ok_or("no channel")?;
        let mutated = workflow.replacen(&format!("\"{release}\""), &format!("\"{channel}\""), 1);
        assert_eq!(
            pin_problems(&read, "ci.yml", &mutated),
            vec![format!(
                "ci.yml pins {{\"{channel}\"}}, but a workflow may pin only toolchain.release \
                 \"{release}\"; the nightly is named in rust-toolchain.toml alone"
            )]
        );
        let stripped = workflow.replace("toolchain: \"", "tool-chain: \"");
        assert!(pin_problems(&read, "ci.yml", &stripped).is_empty());
        Ok(())
    }

    /// province#9, the Director's order of 2026-11-03: "lwc is public, so it must
    /// never route to the self-hosted mac-pool group (fork-PR risk)". The
    /// committed workflows route nowhere else, and one job moved back to the
    /// Mac's runner labels is refused by its line.
    #[test]
    fn a_job_routed_to_a_self_hosted_runner_is_refused() -> TestResult {
        let (manifest, workflow) = files()?;
        let pages = std::fs::read_to_string(root().join(PAGES_REL))?;
        assert_eq!(
            self_hosted_problems("pages.yml", &pages),
            Vec::<String>::new(),
            "the Pages job is hosted"
        );
        let hosted = "    runs-on: ubuntu-24.04-arm\n";
        let routed =
            workflow.replacen(hosted, "    runs-on: [self-hosted, macOS, ARM64, lwc]\n", 1);
        assert_ne!(
            routed, workflow,
            "the fixture text the control mutates must exist"
        );
        let problems = check_parity(&manifest, &routed);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems
                .iter()
                .all(|problem| problem.starts_with("ci.yml:") && problem.contains("self-hosted")),
            "{problems:?}"
        );
        let indented = self_hosted_problems(
            "pages.yml",
            "jobs:\n  deploy:\n    runs-on:   [self-hosted]\n",
        );
        assert_eq!(
            indented,
            vec![
                "pages.yml:3 routes a job to a self-hosted runner; every job is hosted".to_owned()
            ],
            "the line is named whatever its indentation"
        );
        Ok(())
    }

    #[test]
    fn an_unclaimed_gate_step_fails() -> TestResult {
        let (manifest, workflow) = files()?;
        let mutated = workflow.replace(
            "      - name: Check formatting",
            "      - name: Check formatting\n      - name: Check spelling\n        run: codespell",
        );
        let problems = check_parity(&manifest, &mutated);
        assert!(
            !problems.is_empty(),
            "an unclaimed gate step must break parity"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("Check spelling")),
            "{problems:?}"
        );
        Ok(())
    }
}
