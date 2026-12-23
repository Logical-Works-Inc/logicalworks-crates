//! The shipped `check-target-matrix`, driven over a fake `rustc`, `rustup` and `cargo`.
//!
//! Source: queue run 51161778286, where each of six CI rows named one target and the binary
//! checked the host after it, 94 s a row; the rows are now two, each naming several targets,
//! and a run that names targets checks those alone. The stories: an agent names a target
//! twice, or invents `--help` and the binary hands it to `rustup target add`; a developer on a
//! Mac runs `--list` to preview a run and the run checks one more target; a row of the CI
//! matrix is reordered and the aarch64 cells step silently stops matching it. Requirement
//! proved (ADR 0003, #276): a run checks the targets it names, each once, or every declared
//! target and the host once; `--list` prints what the run runs; the CI rows cover the declared
//! targets exactly once.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::gh_expr::{Ctx, condition, put};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::workflow_text::{code, indent, items, job_field, jobs_of, rows_of, unaliased};

/// A fake `rustc` that answers `-vV` with the host in `FAKE_HOST`.
const FAKE_RUSTC: &str = "#!/bin/sh\nif [ \"$1\" = \"-vV\" ]; then printf 'rustc 1.0.0\\nhost: %s\\n' \"${FAKE_HOST}\"; fi\nexit 0\n";

/// A fake `rustup` that logs its arguments and lists `FAKE_INSTALLED` as installed.
const FAKE_RUSTUP: &str = "#!/bin/sh\nprintf 'rustup %s\\n' \"$*\" >> \"${MATRIX_LOG}\"\nif [ \"$1 $2 $3\" = 'target list --installed' ]; then printf '%s\\n' ${FAKE_INSTALLED}; fi\nexit 0\n";

/// A fake `cargo` that logs its arguments and passes.
const FAKE_CARGO: &str = "#!/bin/sh\nprintf 'cargo %s\\n' \"$*\" >> \"${MATRIX_LOG}\"\nexit 0\n";

/// The hosts a run may be on: the declared first target, a Mac, and an x86_64 box.
const HOSTS: [&str; 3] = [
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-gnu",
];

/// What a run of the binary left.
struct Run {
    /// Whether it exited 0.
    passed: bool,
    /// Its stdout.
    out: String,
    /// The tool calls it made, in order.
    log: Vec<String>,
}

/// Runs the binary on `args` with `host` as the machine's triple and `installed` targets.
fn drive(case: &str, host: &str, installed: &str, args: &[&str]) -> Result<Run, Failure> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("matrix-run-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(root.join("bin"))?;
    for (name, text) in [
        ("rustc", FAKE_RUSTC),
        ("rustup", FAKE_RUSTUP),
        ("cargo", FAKE_CARGO),
    ] {
        let path = root.join("bin").join(name);
        fs::write(&path, text)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    let log = root.join("log");
    let out = Command::new(env!("CARGO_BIN_EXE_check-target-matrix"))
        .args(args)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .env("FAKE_HOST", host)
        .env("FAKE_INSTALLED", installed)
        .env("MATRIX_LOG", &log)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    let calls = match fs::read_to_string(&log) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(_) => Vec::new(),
    };
    fs::remove_dir_all(&root)?;
    Ok(Run {
        passed: out.status.success(),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        log: calls,
    })
}

/// The cargo calls of a log.
fn cargo_calls(log: &[String]) -> Vec<&str> {
    log.iter()
        .filter(|line| line.starts_with("cargo "))
        .map(String::as_str)
        .collect()
}

/// The target a cargo call checks.
fn target_of(call: &str) -> Option<&str> {
    let mut words = call.split_whitespace();
    words.find(|word| *word == "--target")?;
    words.next()
}

/// Each target of `calls` in the order it is first checked, with how often.
fn checked(calls: &[&str]) -> (Vec<String>, BTreeMap<String, usize>) {
    let mut order = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for call in calls {
        if let Some(target) = target_of(call) {
            if !counts.contains_key(target) {
                order.push(target.to_owned());
            }
            let seen = counts.entry(target.to_owned()).or_default();
            *seen = seen.saturating_add(1);
        }
    }
    (order, counts)
}

/// The commands `--list` prints for `args` on `host`, which runs no cargo or rustup.
fn listed(host: &str, args: &[&str]) -> Result<Vec<String>, Failure> {
    let mut all = vec!["--list"];
    all.extend_from_slice(args);
    // Tests preview at once, so each preview has a directory of its own.
    let nonce = lgwks_std::hex::encode(lgwks_std::random::bytes::<8>()?);
    let run = drive(&format!("list-{nonce}"), host, "", &all)?;
    if !run.passed || !run.log.is_empty() {
        return refuse(format!("--list {args:?} ran {:?}", run.log));
    }
    Ok(run.out.lines().map(str::to_owned).collect())
}

/// The declared targets, in the order a bare run checks them, and the checks one target takes.
fn declared() -> Result<(Vec<String>, usize), Failure> {
    let all = listed(HOSTS[0], &[])?;
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    let (order, counts) = checked(&refs);
    let per = counts
        .values()
        .copied()
        .max()
        .ok_or("--list names no target")?;
    if order.len() < 6 || counts.values().any(|count| *count != per) {
        return refuse(format!("--list names {order:?} with checks {counts:?}"));
    }
    Ok((order, per))
}

/// The targets a run is expected to check: those named once each, or all and the host.
fn expected(named: &[&str], all: &[String], host: &str) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for target in named {
        if !order.iter().any(|seen| seen == target) {
            order.push((*target).to_owned());
        }
    }
    if named.is_empty() {
        order.extend(all.iter().cloned());
        if !order.iter().any(|seen| seen == host) {
            order.push(host.to_owned());
        }
    }
    order
}

/// Joins the declared targets and the host into the list rustup says is installed.
fn installed(all: &[String], host: &str) -> String {
    let mut words: Vec<&str> = all.iter().map(String::as_str).collect();
    words.push(host);
    words.join(" ")
}

#[test]
fn sim_a_run_checks_the_targets_it_names_or_every_declared_one_and_the_host_once()
-> Result<(), Failure> {
    // CI names several targets in a row; a developer names none: the checks are those targets'
    // alone, the host only when nothing is named, and each target takes its checks once.
    let (all, per) = declared()?;
    replay_sweep("matrix-run", 64, |rng: &mut Rng, trace: &mut Trace| {
        let &host = rng.pick_named("hosts", &HOSTS)?;
        let mut named: Vec<&str> = Vec::new();
        for _ in 0..rng.below(4) {
            let pick = rng.pick_named("declared", &all)?;
            if !named.contains(&pick.as_str()) {
                named.push(pick.as_str());
            }
        }
        let run = drive("family", host, &installed(&all, host), &named)?;
        let wanted = expected(&named, &all, host);
        let calls = cargo_calls(&run.log);
        let (order, counts) = checked(&calls);
        trace.record_number("targets", wanted.len());
        trace.record(host);
        if order != wanted || counts.values().any(|count| *count != per) {
            return refuse(format!(
                "host {host}, named {named:?}: checked {order:?} {counts:?}, wanted {wanted:?} x{per}"
            ));
        }
        let header = format!("host {host}, {} target(s)", wanted.len());
        if !run.passed || !run.out.contains(&header) || !run.out.contains("target matrix passed") {
            return refuse(format!("host {host}, named {named:?}: {:?}", run.out));
        }
        if run.log.iter().any(|line| line.contains("target add")) {
            return refuse(format!(
                "host {host}: an installed target was added: {:?}",
                run.log
            ));
        }
        Ok(())
    })
}

#[test]
fn a_target_named_twice_is_checked_once() -> Result<(), Failure> {
    // An agent pastes the target list twice, or a CI row repeats a word: the second naming
    // is a second build of the same checks and a header that counts the target twice.
    let (all, per) = declared()?;
    let (first, second) = match (all.first(), all.get(2)) {
        (Some(first), Some(second)) => (first.as_str(), second.as_str()),
        _ => return refuse("--list names fewer than three targets"),
    };
    let host = "aarch64-apple-darwin";
    let run = drive(
        "twice",
        host,
        &installed(&all, host),
        &[first, second, first],
    )?;
    let (order, counts) = checked(&cargo_calls(&run.log));
    if order != [first, second] || counts.values().any(|count| *count != per) {
        return refuse(format!(
            "naming {first} twice checked {order:?} {counts:?}, each should take {per} checks once"
        ));
    }
    if !run.out.contains("2 target(s)") {
        return refuse(format!("the header counts the repeat: {:?}", run.out));
    }
    Ok(())
}

#[test]
fn a_flag_the_binary_does_not_know_is_never_handed_to_rustup_or_cargo_as_a_target()
-> Result<(), Failure> {
    // An agent invents `--help` or `-j4`: the binary read it as a target and ran
    // `rustup target add --help` and six `cargo check --target --help`.
    let (all, _) = declared()?;
    let host = "aarch64-unknown-linux-gnu";
    let named = all.first().ok_or("--list names no target")?.as_str();
    for flag in ["--help", "-h", "--version", "--lst", "--dry-run", "-j4", ""] {
        for args in [vec![flag], vec![named, flag]] {
            let run = drive("flag", host, &installed(&all, host), &args)?;
            let handed = run
                .log
                .iter()
                .find(|line| line.split(' ').any(|word| word == flag) && !flag.is_empty());
            if let Some(line) = handed {
                return refuse(format!("{args:?}: the flag reached a tool: {line}"));
            }
            if flag.is_empty() && run.passed {
                return refuse(format!(
                    "{args:?}: an empty target was checked: {:?}",
                    run.log
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn sim_list_prints_the_checks_the_run_makes() -> Result<(), Failure> {
    // A developer previews with `--list` and then runs: on a Mac or an x86_64 box the run
    // checks the host as well, and the preview never showed it.
    let (all, _) = declared()?;
    replay_sweep("matrix-list", 36, |rng: &mut Rng, trace: &mut Trace| {
        let &host = rng.pick_named("hosts", &HOSTS)?;
        let mut named: Vec<&str> = Vec::new();
        for _ in 0..rng.below(3) {
            let pick = rng.pick_named("declared", &all)?;
            if !named.contains(&pick.as_str()) {
                named.push(pick.as_str());
            }
        }
        let run = drive("preview", host, &installed(&all, host), &named)?;
        let ran: Vec<String> = cargo_calls(&run.log)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let preview = listed(host, &named)?;
        trace.record_number("ran", ran.len());
        trace.record(host);
        if preview != ran {
            return refuse(format!(
                "host {host}, named {named:?}: --list prints {} checks, the run makes {}",
                preview.len(),
                ran.len()
            ));
        }
        Ok(())
    })
}

/// The words of each item of the `targets:` list of the job `target-matrix`.
fn ci_rows() -> Result<Vec<String>, Failure> {
    let text = unaliased(&fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?)?;
    let lines = rows_of(&text);
    let job = jobs_of(&lines)
        .into_iter()
        .find(|job| job.name == "target-matrix")
        .ok_or("ci.yml has no target-matrix job")?;
    let at = (job.start..job.end)
        .find(|index| {
            lines
                .get(*index)
                .is_some_and(|line| indent(line) == 8 && code(line).trim() == "targets:")
        })
        .ok_or("target-matrix has no targets list")?;
    let rows: Vec<String> = items(&lines, at, 8)
        .into_iter()
        .map(|(_, item)| item)
        .collect();
    if job_field(&lines, &job, "runs-on").is_none() || rows.is_empty() {
        return refuse("target-matrix has no runner or no rows");
    }
    Ok(rows)
}

#[test]
fn the_ci_rows_cover_each_declared_target_once_and_the_aarch64_cells_run_on_its_row()
-> Result<(), Failure> {
    // A row is reordered or a target is typed into two rows: a target is checked twice, or
    // never, or the aarch64 cells step (`startsWith`) skips the row that holds its target.
    let (all, _) = declared()?;
    let rows = ci_rows()?;
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for word in rows.iter().flat_map(|row| row.split_whitespace()) {
        let count = seen.entry(word.to_owned()).or_default();
        *count = count.saturating_add(1);
    }
    let wanted: BTreeSet<&String> = all.iter().collect();
    let named: BTreeSet<&String> = seen.keys().collect();
    if wanted != named || seen.values().any(|count| *count != 1) {
        return refuse(format!(
            "the CI rows check {seen:?}, the binary declares {all:?}"
        ));
    }
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?;
    let held = text
        .lines()
        .find_map(|line| {
            line.trim_start()
                .strip_prefix("if: startsWith(matrix.targets")
        })
        .map(|rest| format!("startsWith(matrix.targets{rest}"))
        .ok_or("no aarch64 cells step")?;
    let host = "aarch64-unknown-linux-gnu";
    let mut running = Vec::new();
    for row in &rows {
        let mut ctx = Ctx::new();
        put(&mut ctx, "matrix.targets", row);
        if condition(&held, &ctx)? {
            running.push(row.as_str());
        }
    }
    let holders: Vec<&str> = rows
        .iter()
        .filter(|row| row.split_whitespace().any(|word| word == host))
        .map(String::as_str)
        .collect();
    if running != holders {
        return refuse(format!(
            "the cells step runs on {running:?}, {host} is in {holders:?}"
        ));
    }
    if text.contains("\"${MATRIX_TARGETS") {
        return refuse("a quoted MATRIX_TARGETS hands a whole row to the binary as one target");
    }
    Ok(())
}
