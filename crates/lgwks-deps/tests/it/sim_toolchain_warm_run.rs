//! What a warm run does to the jobs after the warm step: which events take it,
//! what each hosted-rust job lands on, how the resolve step moves a pin, and
//! the dispatch form a bare run still starts from.
//!
//! Source: #1365. Requirement proved: only a dispatch on `main` that names a
//! toolchain warms; a warm run moves every nightly job of every workflow to the
//! warmed nightly and leaves a release job on its stable, the toolchains left
//! installed are the pin's alone, and the one pin a job builds on is the one it
//! resolved; a dispatch with no toolchain still starts CI, and no other
//! workflow's dispatch form feeds the warm a value of its own.

use std::collections::BTreeSet;
use std::fs;

use crate::ci_two_speed::step_body;
use crate::gh_expr::{Ctx, condition, put};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::warm_world::{
    HOSTED_ACTION, Scratch, WARM_ACTION, WARM_STEP, bash, callers, committed_channel, land,
    output_of, read, real_date, repo, step_if, verdict,
};

/// Seeds per sweep.
const SEEDS: u64 = 24;

/// The release toolchain `scripts/gate-lanes.toml` names under `[toolchain]`.
fn release_pin() -> Result<String, Failure> {
    let text = read("scripts/gate-lanes.toml")?;
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == "[toolchain]";
        } else if inside
            && trimmed.starts_with("release")
            && let Some(value) = trimmed.split('"').nth(1)
        {
            return Ok(value.to_owned());
        }
    }
    refuse("scripts/gate-lanes.toml names no release toolchain")
}

/// The installed-toolchain listing a CI image holds: the nightly, the release, a stray beta.
fn image_listing(nightly: &str, release: &str) -> String {
    format!(
        "{nightly}-aarch64-unknown-linux-gnu\n{release}-aarch64-unknown-linux-gnu\nbeta-aarch64-unknown-linux-gnu\n"
    )
}

/// A warm run moves every nightly job to the warmed nightly and no release job.
#[test]
fn sim_every_hosted_rust_job_of_a_warm_run_lands_on_the_warmed_nightly_or_its_release()
-> Result<(), Failure> {
    // Story: the Director dispatches a warm for a bump; every workflow's
    // hosted-rust job resolves, installs and prunes toolchains in a fresh
    // runner, and the one that lands on the wrong pin compiles cold or fails.
    let release = release_pin()?;
    // A nightly job names no toolchain: rust-toolchain.toml alone names the nightly.
    let nightly = committed_channel()?;
    let asked: BTreeSet<String> = callers()?.into_iter().map(|(_, value)| value).collect();
    let mut problems = Vec::new();
    let strangers: Vec<&String> = asked
        .iter()
        .filter(|value| !value.is_empty() && **value != release)
        .collect();
    if !strangers.is_empty() {
        problems.push(format!(
            "callers ask for {strangers:?}, not the release or no toolchain"
        ));
    }
    if !asked.contains("") || !asked.contains(&release) {
        problems.push(format!(
            "callers ask for {asked:?}; expected a nightly job and a release job"
        ));
    }
    verdict(&problems)?;
    replay_sweep("warm_landing", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let warm = format!("nightly-{}", real_date(rng));
        let mut problems = Vec::new();
        for ask in &asked {
            for warmed in [None, Some(warm.as_str())] {
                let listing = image_listing(&nightly, &release);
                let got = land("landing", &nightly, ask, warmed, &listing)?;
                let moves = warmed.is_some() && ask.is_empty();
                let want = if moves {
                    warm.as_str()
                } else if ask.is_empty() {
                    nightly.as_str()
                } else {
                    ask.as_str()
                };
                let label = format!("asked {ask}, warm {warmed:?}");
                if !got.ok {
                    problems.push(format!("{label}: a step failed: {}", got.said));
                }
                if got.pin != want {
                    problems.push(format!("{label}: landed on {:?}", got.pin));
                }
                if got.log.matches(&format!("default {want}\n")).count() != 1 {
                    problems.push(format!("{label}: the default was {:?}", got.log));
                }
                let exports = got
                    .env_file
                    .contains(&format!("RUSTUP_TOOLCHAIN={release}\n"));
                if exports != (*ask == release) {
                    problems.push(format!("{label}: RUSTUP_TOOLCHAIN set={exports}"));
                }
                if got.baked != (!moves).to_string() {
                    problems.push(format!("{label}: baked was {:?}", got.baked));
                }
                let left: Vec<&String> = got
                    .installed
                    .iter()
                    .filter(|name| !name.starts_with(&format!("{want}-")))
                    .collect();
                if !left.is_empty() {
                    problems.push(format!("{label}: left installed {left:?}"));
                }
                let channel = if warmed.is_some() {
                    warm.as_str()
                } else {
                    nightly.as_str()
                };
                if !got.file.contains(&format!("channel = \"{channel}\"\n")) {
                    problems.push(format!("{label}: the file is {:?}", got.file));
                }
                trace.record(&got.pin);
            }
        }
        verdict(&problems)
    })
}

/// A value of the `if:` of the warm step under an event, a ref and an input.
fn warms(event: &str, git_ref: &str, input: Option<&str>) -> Result<bool, Failure> {
    let text = read(WARM_ACTION)?;
    let source = step_if(&text, WARM_STEP)?;
    let mut ctx = Ctx::new();
    put(&mut ctx, "github.event_name", event);
    put(&mut ctx, "github.ref", git_ref);
    if let Some(value) = input {
        put(&mut ctx, "github.event.inputs.toolchain", value);
    }
    condition(&source, &ctx)
}

/// Only a dispatch on `main` that names a toolchain takes the warm.
#[test]
fn sim_only_a_dispatch_on_main_that_names_a_toolchain_warms() -> Result<(), Failure> {
    // Story: an agent dispatches CI from its feature branch with a toolchain
    // to see what happens; the action says any run but main's keeps the file
    // as committed.
    const EVENTS: [&str; 10] = [
        "push",
        "pull_request",
        "merge_group",
        "workflow_dispatch",
        "schedule",
        "workflow_call",
        "repository_dispatch",
        "pull_request_target",
        "release",
        "issue_comment",
    ];
    const REFS: [&str; 7] = [
        "refs/heads/main",
        "refs/heads/mainline",
        "refs/heads/main-2",
        "refs/heads/feature",
        "refs/pull/1/merge",
        "refs/tags/main",
        "refs/heads/gh-readonly-queue/main/pr-1-abc",
    ];
    let mut problems = Vec::new();
    for event in EVENTS {
        for git_ref in REFS {
            for input in [None, Some(""), Some("nightly-2026-12-14")] {
                let want = event == "workflow_dispatch"
                    && git_ref == "refs/heads/main"
                    && input.is_some_and(|value| !value.is_empty());
                if warms(event, git_ref, input)? != want {
                    problems.push(format!(
                        "{event} on {git_ref} with {input:?}: warms is not {want}"
                    ));
                }
            }
        }
    }
    verdict(&problems)
}

/// The resolve step moves a dated nightly to the warm and moves nothing else.
#[test]
fn sim_the_resolve_step_moves_a_dated_nightly_alone_and_writes_one_line() -> Result<(), Failure> {
    // Story: a caller asks for stable, a release or a bare `nightly` while a
    // warm names a date; only the dated nightly follows the warm.
    const OTHERS: [&str; 7] = [
        "stable",
        "beta",
        "1.100.1",
        "1.100",
        "nightly",
        "Nightly-2026-12-14",
        "",
    ];
    let text = read(HOSTED_ACTION)?;
    let body = step_body(&text, "Resolve the toolchain")?;
    replay_sweep(
        "warm_resolve",
        SEEDS.saturating_mul(4),
        |rng: &mut Rng, trace: &mut Trace| {
            let dated = format!("nightly-{}", real_date(rng));
            let asked = if rng.coin() {
                dated
            } else {
                (*rng.pick_named("others", &OTHERS)?).to_owned()
            };
            let warm = if rng.coin() {
                format!("nightly-{}", real_date(rng))
            } else {
                String::new()
            };
            let committed = format!("nightly-{}", real_date(rng));
            let scratch = Scratch::new("resolve")?;
            fs::write(
                scratch.root.join("rust-toolchain.toml"),
                format!("[toolchain]\nchannel = \"{committed}\"\n"),
            )?;
            let out = scratch.root.join("out");
            fs::write(&out, "")?;
            let out_path = out.display().to_string();
            let ran = bash(
                &scratch.root,
                &body,
                &[
                    ("ASKED", &asked),
                    ("WARM", &warm),
                    ("GITHUB_OUTPUT", &out_path),
                ],
                None,
            )?;
            // No ask means the committed nightly, so a warm moves it like a dated ask.
            let nightly = asked.is_empty() || crate::warm_world::is_real_nightly(&asked);
            let want = if nightly && !warm.is_empty() {
                &warm
            } else if asked.is_empty() {
                &committed
            } else {
                &asked
            };
            let wrote = fs::read_to_string(&out)?;
            trace.record(&wrote);
            let mut problems = Vec::new();
            if !ran.ok || !ran.said.is_empty() {
                problems.push(format!(
                    "asked {asked:?}, warm {warm:?}: ran ok={} said {:?}",
                    ran.ok, ran.said
                ));
            }
            if wrote != format!("toolchain={want}\n") || output_of(&wrote, "toolchain") != *want {
                problems.push(format!("asked {asked:?}, warm {warm:?}: wrote {wrote:?}"));
            }
            verdict(&problems)
        },
    )
}

/// The lines of the `workflow_dispatch:` block of `text`, or none.
fn dispatch_block(text: &str) -> Vec<String> {
    let mut block = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim_end() == "  workflow_dispatch:" || line.starts_with("  workflow_dispatch: ") {
            inside = true;
        } else if inside {
            let indent = line.len().saturating_sub(line.trim_start().len());
            if !line.trim().is_empty() && !line.trim_start().starts_with('#') && indent <= 2 {
                break;
            }
            block.push(line.to_owned());
        }
    }
    block
}

/// One input of a dispatch form with its `key: value` rows.
struct Input {
    /// The input's name.
    name: String,
    /// What its keys say.
    rows: Vec<String>,
}

/// The inputs of a dispatch block.
fn dispatch_inputs(block: &[String]) -> Vec<Input> {
    let mut inputs: Vec<Input> = Vec::new();
    for line in block {
        let indent = line.len().saturating_sub(line.trim_start().len());
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "inputs:" {
            continue;
        }
        if indent == 6 && trimmed.ends_with(':') {
            inputs.push(Input {
                name: trimmed.trim_end_matches(':').to_owned(),
                rows: Vec::new(),
            });
        } else if indent >= 8
            && let Some(last) = inputs.last_mut()
        {
            last.rows.push(trimmed.to_owned());
        }
    }
    inputs
}

/// A bare dispatch still starts CI, and only CI's form carries the warm input.
#[test]
fn sim_a_bare_dispatch_still_starts_ci_and_only_ci_takes_the_warm_input() -> Result<(), Failure> {
    // Story: the Director runs `gh workflow run ci.yml --ref main` with no
    // input, as before the warm existed; another workflow's dispatch form
    // grows an input of the same name and the warm step meets its value.
    let mut problems = Vec::new();
    let ci = dispatch_inputs(&dispatch_block(&read(".github/workflows/ci.yml")?));
    let names: Vec<&str> = ci.iter().map(|input| input.name.as_str()).collect();
    if names != ["toolchain"] {
        problems.push(format!("ci.yml's dispatch form takes {names:?}"));
    }
    for input in &ci {
        let (name, rows) = (&input.name, &input.rows);
        let required = rows.iter().any(|row| row == "required: true");
        if required {
            problems.push(format!(
                "input {name} is required: a bare dispatch is refused"
            ));
        }
        if name == "toolchain" {
            if !rows.iter().any(|row| row == "default: \"\"") {
                problems.push(format!(
                    "toolchain does not default to the empty string: {rows:?}"
                ));
            }
            if !rows.iter().any(|row| row == "type: string") {
                problems.push(format!("toolchain is not a string input: {rows:?}"));
            }
        }
    }
    let mut files: Vec<_> = fs::read_dir(repo().join(".github/workflows"))?
        .map(|entry| entry.map(|found| found.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    for file in files {
        if file.file_name().is_some_and(|name| name == "ci.yml") {
            continue;
        }
        let other = dispatch_inputs(&dispatch_block(&fs::read_to_string(&file)?));
        if other.iter().any(|input| input.name == "toolchain") {
            problems.push(format!(
                "{} takes a `toolchain` dispatch input of its own",
                file.display()
            ));
        }
    }
    verdict(&problems)
}

/// Every step after the resolve reads the resolved toolchain, and none the asked one.
#[test]
fn sim_no_step_of_hosted_rust_reads_the_asked_toolchain_after_the_resolve_step()
-> Result<(), Failure> {
    // Story: a later edit wires one more step to `inputs.toolchain`; in a warm
    // run that step builds on the old nightly while its neighbours build on the
    // warmed one, and the dependency cache key the run saves is torn between them.
    let text = read(HOSTED_ACTION)?;
    let mut problems = Vec::new();
    let (mut asked_reads, mut resolved_reads) = (0_u32, 0_u32);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.contains("inputs.toolchain") {
            asked_reads = asked_reads.saturating_add(1);
            if !trimmed.starts_with("ASKED:") {
                problems.push(format!("`{trimmed}` reads the asked toolchain"));
            }
        }
        if trimmed.contains("steps.pin.outputs.toolchain") {
            resolved_reads = resolved_reads.saturating_add(1);
        }
        let consumes = trimmed.starts_with("PIN:") || trimmed.starts_with("toolchain: ${{");
        if consumes && !trimmed.contains("steps.pin.outputs.toolchain") {
            problems.push(format!("`{trimmed}` takes a toolchain from elsewhere"));
        }
    }
    if asked_reads != 1 {
        problems.push(format!(
            "{asked_reads} steps read `inputs.toolchain`, one was expected"
        ));
    }
    if resolved_reads < 4 {
        problems.push(format!(
            "only {resolved_reads} rows read the resolved toolchain"
        ));
    }
    verdict(&problems)
}

/// The value on the row after `key:` of the first non-comment line starting with it.
fn row_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.strip_prefix(key))
        .map(|rest| rest.trim().to_owned())
}

/// The warm reaches the jobs through two wires of plain YAML: the action's output and
/// the resolve step's input.
#[test]
fn sim_the_warm_step_s_output_is_the_one_the_resolve_step_reads() -> Result<(), Failure> {
    // Story: someone renames the step id, or the output, in one file; the
    // resolve step reads an empty string and a warm run silently builds the
    // old nightly in every job while the cache is saved under the new key.
    let warm = read(WARM_ACTION)?;
    let hosted = read(HOSTED_ACTION)?;
    let mut problems = Vec::new();
    let Some(id) = row_value(&warm, "id:") else {
        return refuse("the warm action's step has no id");
    };
    let wire = format!("${{{{ steps.{id}.outputs.toolchain }}}}");
    if row_value(&warm, "value:").as_deref() != Some(wire.as_str()) {
        problems.push(format!("the action's output is not {wire}"));
    }
    let rows: Vec<&str> = hosted.lines().map(str::trim).collect();
    if !rows.contains(&"id: pin") {
        problems.push("hosted-rust has no step with id `pin`".to_owned());
    }
    if !rows.contains(&"id: warm") {
        problems.push("hosted-rust has no step with id `warm`".to_owned());
    }
    if !rows.contains(&"WARM: ${{ steps.warm.outputs.toolchain }}") {
        problems.push("the resolve step does not read steps.warm.outputs.toolchain".to_owned());
    }
    verdict(&problems)
}
