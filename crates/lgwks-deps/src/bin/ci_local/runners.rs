//! The builtin lanes that run other programs and judge what they print: the
//! docs.rs feature sets and the debugger-doctor journey.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use lgwks_std::json::{self, Value};

use super::builtins::{crate_directories, is_file, pass, refuse};
use super::children::Launch;
use super::fixture::Fixture;
use super::lanes::{RUN_BOUND, flag};
use super::toml_subset::{Table, list, text};
use super::{Context, GateError, Verdict, read, tables_of};

/// The seeded sim of the docs.rs plans, mounted here so it runs in this
/// module's own path.
#[cfg(test)]
#[path = "sim_runners.rs"]
mod sim_runners;

/// A command line from string slices.
pub(super) fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// `command` run in `root` with `env`, under the gate's bound.
pub(super) fn launch<'run>(
    command: &'run [String],
    root: &'run Path,
    env: &'run BTreeMap<String, String>,
) -> Launch<'run> {
    Launch {
        argv: command,
        root,
        env,
        stdin: None,
        bound: RUN_BOUND,
    }
}

/// The `cargo doc` a manifest's `[package.metadata.docs.rs]` asks for, with its
/// label; `None` when the manifest declares no docs.rs table or no name.
///
/// docs.rs builds on nightly with the `--cfg docsrs` the lane sets, and the
/// crate roots turn on `doc_cfg` under that cfg, which stable refuses. The plan
/// names no toolchain: `rust-toolchain.toml` pins the dated nightly, and a
/// `+nightly` here outranked it and asked for an undated nightly a hosted
/// runner never installs (ADR 0066).
fn doc_plan(tables: &[Table]) -> Option<(String, Vec<String>)> {
    let docs = tables
        .iter()
        .find(|table| table.path == "package.metadata.docs.rs")?;
    let name = tables
        .iter()
        .find(|table| table.path == "package")
        .and_then(|table| text(table, "name"))?;
    let mut command = argv(&["cargo", "doc", "--no-deps", "--locked", "-p", name]);
    if flag(docs, "all-features") == Some(true) {
        command.push("--all-features".to_owned());
        return Some((format!("{name}: all-features"), command));
    }
    let features = match list(docs, "features") {
        Some(found) => found.join(","),
        None => String::new(),
    };
    let label = if features.is_empty() {
        "(defaults only)".to_owned()
    } else {
        features.clone()
    };
    if !features.is_empty() {
        command.push("--features".to_owned());
        command.push(features);
    }
    Some((format!("{name}: {label}"), command))
}

/// The docs.rs plan of every crate under `root` that declares one.
///
/// # Errors
///
/// [`GateError`] when a crate's manifest cannot be read.
fn doc_plans(root: &Path) -> Result<Vec<(String, Vec<String>)>, GateError> {
    let mut plans = Vec::new();
    for directory in crate_directories(root)? {
        let manifest = directory.join("Cargo.toml");
        if is_file(&manifest)?
            && let Some(plan) = doc_plan(&tables_of(&manifest)?)
        {
            plans.push(plan);
        }
    }
    Ok(plans)
}

/// Every `[package.metadata.docs.rs]` names a feature set that builds, on the
/// workspace's pinned nightly, the toolchain family docs.rs uses. A runner's
/// first nightly run compiles the whole dependency graph once (the step is
/// cancelled at the job cap when the host is loaded); its target directory
/// keeps the result, so later runs only document the workspace crates (70 s on
/// a warm runner, run 39225993584).
pub(super) fn docsrs_metadata(context: &Context<'_>) -> Result<Verdict, GateError> {
    let commands = doc_plans(context.root)?;
    if commands.is_empty() {
        return Ok(pass("no crate declares [package.metadata.docs.rs]"));
    }
    let mut env = context.env.clone();
    env.insert(
        "RUSTDOCFLAGS".to_owned(),
        "-D warnings --cfg docsrs".to_owned(),
    );
    let mut log = vec![format!("cargo doc plans: {}", commands.len())];
    for planned in &commands {
        let shown = planned.1.join(" ");
        log.push(format!("  {}: {shown}", planned.0));
        let code = context
            .children
            .run(&launch(&planned.1, context.root, &env), context.out);
        if code != 0 {
            log.push(format!("failed (exit {code}): {shown}"));
            return Ok(refuse(log.join("\n")));
        }
    }
    Ok(pass(&log.join("\n")))
}

/// A JSON object's boolean under `section` and `key`, if it is one.
fn flag_at(report: &Value, section: &str, key: &str) -> Option<bool> {
    report
        .get(section)
        .and_then(|inner| inner.get(key))
        .and_then(Value::as_bool)
}

/// The first `limit` characters of `text`, for a failure message.
pub(super) fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// The checks the success journey must report as passed.
const REQUIRED_CHECKS: [&str; 5] = [
    "default_includes_trace",
    "trace_includes_tracing",
    "trace_includes_tracing_subscriber",
    "tracing_declared",
    "tracing_subscriber_declared",
];

/// Writes `contents` to `path`, naming the file when it cannot be written.
fn write_file(path: &Path, contents: &str) -> Result<(), GateError> {
    fs::write(path, contents).map_err(|cause| GateError::Io {
        path: path.to_path_buf(),
        cause,
    })
}

/// Drive the public debugger doctor through success and fail-closed paths.
pub(super) fn debug_e2e(context: &Context<'_>) -> Result<Verdict, GateError> {
    let mut env: BTreeMap<String, String> = context.env.clone();
    env.insert("LGWKS_LOG".to_owned(), "info".to_owned());
    env.insert("LGWKS_LOG_FORMAT".to_owned(), "json".to_owned());
    let command = argv(&[
        "cargo",
        "run",
        "--quiet",
        "--locked",
        "-p",
        "lgwks_deps",
        "--bin",
        "lgwks-deps",
        "--",
        "debug",
        ".",
        "--json",
    ]);
    if let Err(refusal) = success_journey(context, &env, &command) {
        return Ok(refusal);
    }
    match fail_closed_journey(context, &env, command)? {
        Some(refusal) => Ok(refusal),
        None => Ok(pass(
            "successful end-to-end journey result: debug_json_exit=0 admitted=true lifecycle=installed+completed; \
             fail_closed_exit=2 missing=trace_includes_tracing_subscriber",
        )),
    }
}

/// The doctor on the real tree: it must admit, with every required check, and
/// say so on its lifecycle events. A refusal is the verdict to report.
fn success_journey(
    context: &Context<'_>,
    env: &BTreeMap<String, String>,
    command: &[String],
) -> Result<(), Verdict> {
    let success = context
        .children
        .capture(&launch(command, context.root, env));
    if success.code != 0 {
        let refusal = Err(refuse(format!(
            "debug success journey failed: exit={} stdout={:?} stderr={:?}",
            success.code,
            clip(&success.stdout, 400),
            clip(&success.stderr, 400)
        )));
        lgwks_std::trace::debug!(
            code = success.code,
            "success_journey: the debug journey failed"
        );
        return refusal;
    }
    let report: Value = match json::from_str(&success.stdout) {
        Ok(report) => report,
        Err(error) => {
            lgwks_std::trace::debug!("success_journey: returning an error to the caller");
            return Err(refuse(format!(
                "debug success journey did not return JSON: {error}"
            )));
        }
    };
    let missing: Vec<&str> = REQUIRED_CHECKS
        .iter()
        .copied()
        .filter(|name| flag_at(&report, "checks", name) != Some(true))
        .collect();
    let admitted = report.get("admitted").and_then(Value::as_bool);
    if admitted != Some(true) || !missing.is_empty() {
        lgwks_std::trace::debug!("success_journey: returning an error to the caller");
        return Err(refuse(format!(
            "debug success journey missing admitted checks: admitted={admitted:?} missing={missing:?}"
        )));
    }
    if !success.stderr.contains("debugger installed")
        || !success.stderr.contains("debug doctor completed")
    {
        lgwks_std::trace::debug!("success_journey: returning an error to the caller");
        return Err(refuse(
            "debug success journey did not emit install and completion lifecycle events".to_owned(),
        ));
    }
    Ok(())
}

/// The doctor on a tree whose `trace` feature lost `tracing-subscriber`: it must
/// refuse and name that edge. `Some` is the refusal to report; `None` means the
/// doctor held the line.
fn fail_closed_journey(
    context: &Context<'_>,
    env: &BTreeMap<String, String>,
    command: Vec<String>,
) -> Result<Option<Verdict>, GateError> {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-debug-e2e")?;
    let manifest_dir = fixture.path().join("crates").join("lgwks-std");
    fs::create_dir_all(&manifest_dir).map_err(|cause| GateError::Io {
        path: manifest_dir.clone(),
        cause,
    })?;
    write_file(
        &fixture.path().join("Cargo.lock"),
        "# debugger e2e fixture\n",
    )?;
    let manifest = read(&context.root.join("crates/lgwks-std/Cargo.toml"))?;
    let refused_manifest = manifest
        .replace(", \"dep:tracing-subscriber\"", "")
        .replace("    \"dep:tracing-subscriber\",\n", "");
    if refused_manifest == manifest {
        return Ok(Some(refuse(
            "debug fail-closed fixture could not remove dep:tracing-subscriber from trace"
                .to_owned(),
        )));
    }
    write_file(&manifest_dir.join("Cargo.toml"), &refused_manifest)?;
    let mut fail_command = command;
    let place = fail_command.len().saturating_sub(2);
    if let Some(slot) = fail_command.get_mut(place) {
        *slot = fixture.path().display().to_string();
    }
    let refused = context
        .children
        .capture(&launch(&fail_command, context.root, env));
    if refused.code != 2 {
        return Ok(Some(refuse(format!(
            "debug fail-closed journey did not refuse: exit={} stdout={:?} stderr={:?}",
            refused.code,
            clip(&refused.stdout, 400),
            clip(&refused.stderr, 400)
        ))));
    }
    let refused_report: Value = match json::from_str(&refused.stdout) {
        Ok(report) => report,
        Err(error) => {
            return Ok(Some(refuse(format!(
                "debug fail-closed journey did not return JSON: {error}"
            ))));
        }
    };
    if refused_report.get("admitted").and_then(Value::as_bool) != Some(false) {
        return Ok(Some(refuse(format!(
            "debug fail-closed journey admitted a broken trace surface: {refused_report:?}"
        ))));
    }
    if flag_at(
        &refused_report,
        "checks",
        "trace_includes_tracing_subscriber",
    ) != Some(false)
    {
        return Ok(Some(refuse(
            "debug fail-closed journey did not name the missing tracing-subscriber feature edge"
                .to_owned(),
        )));
    }
    Ok(None)
}
