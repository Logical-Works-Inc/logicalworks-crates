//! The consolidated `ci.yml`, held to what each person who meets it can observe.
//!
//! Source: the change that cut a queue run from 89 jobs to 44 and a pull request to 12
//! (the Director, 2026-12-22: "There cannot be 89 fucking jobs"). Each merge of two jobs
//! into one drops a name, an artifact, a filter or a step that something else reads. The
//! stories here: a ruleset that waits for a check no job names; a test group no row builds, so it runs
//! nowhere and every job stays green; a journey the workspace slices still run beside its
//! own row. `sim_ci_consolidation_flows` holds the artifacts and lane steps. Requirement
//! proved (INV-CI-SPEED-1): the workflow as GitHub reads it, aliases expanded, keeps these
//! promises under every `changes` answer and every event.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::replay::{Failure, refuse};
use crate::workflow_cond::matrix_rows;
use crate::workflow_text::{Job, Row, job_field, jobs_of, needs_of, rows_of, unaliased};

/// The workflow every promise here reads.
pub(crate) const WORKFLOW: &str = ".github/workflows/ci.yml";

/// The three checks the `main` ruleset requires, by the names a pull request shows.
const REQUIRED: [&str; 3] = [
    "Gate checks",
    "Clippy and scan",
    "Build and workspace tests",
];

/// The repository root: this crate sits at `crates/lgwks-deps`.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A repository file, whole.
pub(crate) fn read(rel: &str) -> Result<String, Failure> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// The committed workflow with each alias replaced by the block it names.
pub(crate) fn workflow() -> Result<String, Failure> {
    unaliased(&read(WORKFLOW)?)
}

/// The job `id` of the workflow's lines.
fn job_named(lines: &[&str], id: &str) -> Result<Job, Failure> {
    match jobs_of(lines).into_iter().find(|job| job.name == id) {
        Some(job) => Ok(job),
        None => refuse(format!("ci.yml has no job {id}")),
    }
}

/// The matrix rows of job `id`, one empty row for a job with no matrix.
pub(crate) fn rows_for(lines: &[&str], id: &str) -> Result<Vec<Row>, Failure> {
    let job = job_named(lines, id)?;
    Ok(matrix_rows(lines, &job)?)
}

/// The value of a matrix axis of `row`, or the empty text.
pub(crate) fn field<'row>(row: &'row Row, key: &str) -> &'row str {
    match row.get(key) {
        Some(value) => value.as_str(),
        None => "",
    }
}

/// The matrix rows of the two Linux jobs, each with the job it belongs to.
pub(crate) fn linux_rows(lines: &[&str]) -> Result<Vec<(String, Row)>, Failure> {
    let mut found = Vec::new();
    for id in ["tests_linux", "tests_linux_queue"] {
        for row in rows_for(lines, id)? {
            found.push((id.to_owned(), row));
        }
    }
    Ok(found)
}

fn each_required_check_is_the_plain_name_of_one_job() -> Result<(), Failure> {
    // A merge turns a job into a matrix, its check name gains a suffix, and the ruleset waits
    // forever for "Clippy and scan" while every row reports "Clippy and scan (x)".
    let text = workflow()?;
    let lines = rows_of(&text);
    let mut holders: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for job in jobs_of(&lines) {
        if let Some((_, name)) = job_field(&lines, &job, "name") {
            holders.entry(name).or_default().push(job.name.clone());
        }
    }
    for required in REQUIRED {
        let Some(holder) = holders.get(required) else {
            return refuse(format!(
                "no job is named {required:?}, which the ruleset requires"
            ));
        };
        let (1, Some(only)) = (holder.len(), holder.first()) else {
            return refuse(format!("{required:?} is the name of {holder:?}"));
        };
        let rows = rows_for(&lines, only)?;
        if rows.len() != 1 || required.contains("${{") {
            return refuse(format!("{required:?} is a matrix of {} checks", rows.len()));
        }
    }
    Ok(())
}

fn the_verdict_needs_every_other_job() -> Result<(), Failure> {
    // A job merged away leaves its id in `needs:` (the workflow fails to load), or a job added
    // beside the verdict is left out of it (it goes red and the required row stays green).
    let text = workflow()?;
    let lines = rows_of(&text);
    let jobs = jobs_of(&lines);
    let all: BTreeSet<String> = jobs.iter().map(|job| job.name.clone()).collect();
    if all.len() != jobs.len() {
        return refuse("two jobs share a key, so YAML keeps the last");
    }
    let verdict = job_named(&lines, "build_verdict")?;
    let waited: BTreeSet<String> = needs_of(&lines, &verdict).0.into_iter().collect();
    for job in &jobs {
        for need in needs_of(&lines, job).0 {
            if !all.contains(&need) {
                return refuse(format!("{} needs {need}, which is no job", job.name));
            }
            if need == "build_verdict" {
                return refuse(format!("{} waits on the verdict", job.name));
            }
        }
    }
    let mut others = all;
    others.remove("build_verdict");
    if let Some(stranger) = waited.difference(&others).next() {
        return refuse(format!("the verdict waits on {stranger}, which is no job"));
    }
    if let Some(loose) = others.difference(&waited).next() {
        return refuse(format!("{loose} can fail while the required row passes"));
    }
    Ok(())
}

/// The groups `lgwks_runtime`'s `it` modules name in their `lwc_it_group` cfg.
fn declared_groups() -> Result<BTreeSet<String>, Failure> {
    let text = read("crates/lgwks-runtime/tests/it/main.rs")?;
    let mut found = BTreeSet::new();
    let mut rest = text.as_str();
    while let Some((_, after)) = rest.split_once("lwc_it_group") {
        if let Some(value) = after.trim_start().strip_prefix('=')
            && let Some(quoted) = value.trim_start().strip_prefix('"')
            && let Some((name, _)) = quoted.split_once('"')
            && !name.is_empty()
            && name
                .chars()
                .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit())
        {
            found.insert(name.to_owned());
        }
        rest = after;
    }
    Ok(found)
}

/// The groups a row builds, from its comma-separated `it_group`.
fn groups_of(row: &Row) -> Vec<String> {
    field(row, "it_group")
        .split(',')
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_it_group_runs_on_linux_exactly_once_and_a_pull_request_runs_the_two_that_caught_defects()
-> Result<(), Failure> {
    // Two rows merge, a group name is lost in the merge: its modules compile into no build,
    // their tests run nowhere, and every job is green.
    let declared = declared_groups()?;
    if declared.len() < 8 {
        return refuse(format!("the `it` binary names {declared:?}"));
    }
    let text = workflow()?;
    let lines = rows_of(&text);
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (job, row) in linux_rows(&lines)? {
        let groups = groups_of(&row);
        if !groups.is_empty() && !field(&row, "build").contains("--test it") {
            return refuse(format!("{job}: a group row builds no `it` binary: {row:?}"));
        }
        for group in groups {
            let archive = field(&row, "archive");
            owners
                .entry(group)
                .or_default()
                .push(format!("{job}/{archive}"));
        }
    }
    for group in &declared {
        match owners.get(group) {
            Some(rows) if rows.len() == 1 => {}
            Some(rows) => return refuse(format!("group {group} runs in {rows:?}")),
            None => return refuse(format!("group {group} runs in no Linux row")),
        }
    }
    if let Some(unknown) = owners.keys().find(|group| !declared.contains(*group)) {
        return refuse(format!(
            "a Linux row builds group {unknown}, which no module names"
        ));
    }
    let pull: BTreeSet<String> = rows_for(&lines, "tests_linux")?
        .iter()
        .flat_map(groups_of)
        .collect();
    for caught in ["g3", "g4"] {
        if !pull.contains(caught) {
            return refuse(format!(
                "a pull request does not run {caught}, which caught defects"
            ));
        }
    }
    for row in rows_for(&lines, "tests_macos")? {
        if let Some(unknown) = groups_of(&row)
            .into_iter()
            .find(|group| !declared.contains(group))
        {
            return refuse(format!(
                "a macOS row builds group {unknown}, which no module names"
            ));
        }
    }
    Ok(())
}

/// The `test(...)` filter atoms of one expression, parentheses balanced.
fn atoms(expression: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = expression;
    while let Some((_, after)) = rest.split_once("test(") {
        let mut depth = 1_usize;
        let mut end = None;
        for (at, ch) in after.char_indices() {
            if ch == '(' {
                depth = depth.saturating_add(1);
            } else if ch == ')' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = Some(at);
                    break;
                }
            }
        }
        let Some(stop) = end else { break };
        if let Some(atom) = after.get(..stop) {
            found.insert(atom.to_owned());
        }
        rest = match after.get(stop..) {
            Some(tail) => tail,
            None => break,
        };
    }
    found
}

/// The filter atoms on each line of `text` that holds `needle`.
fn atoms_on(text: &str, needle: &str) -> Vec<BTreeSet<String>> {
    text.lines()
        .filter(|line| line.contains(needle))
        .map(atoms)
        .collect()
}

#[test]
fn the_app_journeys_are_cut_from_the_workspace_slices_and_run_once_in_the_apps_row()
-> Result<(), Failure> {
    // Four app rows merge into one and the filters are retyped: a journey left in the
    // exclusion runs in a slice and in the row (a nested cargo build twice), one left out of
    // both runs nowhere.
    let text = read(WORKFLOW)?;
    let slices: Vec<BTreeSet<String>> = text
        .lines()
        .filter_map(|line| line.split_once("not (package(lgwks_deps)"))
        .map(|(_, left)| atoms(left))
        .collect();
    let rows = atoms_on(&text, "apps_filter:");
    let step = atoms_on(&text, "APPS_FILTER:-");
    if slices.len() != 2 || rows.len() != 1 || step.len() != 1 {
        return refuse(format!(
            "{} exclusions, {} app rows, {} defaults are read",
            slices.len(),
            rows.len(),
            step.len()
        ));
    }
    let Some(expected) = rows.first() else {
        return refuse("no apps_filter");
    };
    if expected.len() != 3 {
        return refuse(format!("the apps row names {expected:?}"));
    }
    for (place, found) in slices.iter().chain(step.iter()).enumerate() {
        if found != expected {
            return refuse(format!(
                "filter {place} names {found:?}, the apps row {expected:?}"
            ));
        }
    }
    let modules = repo().join("crates/lgwks-deps/tests/it");
    for atom in expected {
        let Some(path) = atom.strip_prefix('=') else {
            for module in ["lgwks_e2e", "lgwks_json"] {
                if !modules.join(format!("{module}.rs")).is_file() {
                    return refuse(format!(
                        "{module} is no test module: its journeys run nowhere"
                    ));
                }
            }
            continue;
        };
        let (module, name) = path.split_once("::").ok_or("a named test has no module")?;
        let source = fs::read_to_string(modules.join(format!("{module}.rs")))?;
        if !source.contains(&format!("fn {name}(")) {
            return refuse(format!("{path} names no test, so a slice still runs it"));
        }
    }
    Ok(())
}

/// The merge rests on three check names: each is one job, and the last of them
/// waits for every other job.
#[test]
fn the_required_checks_are_single_jobs_and_the_verdict_waits_for_the_rest() -> Result<(), Failure> {
    each_required_check_is_the_plain_name_of_one_job()?;
    the_verdict_needs_every_other_job()
}
