//! The shipped `check-gate-parity` over copies of the tree that a tidying agent, a
//! merge conflict or a hurried person leaves behind once rule 4 says "a workflow
//! may pin only `[toolchain] release`, and each release job must pin it".
//!
//! Source: #1282 (PR #1365). `hosted-rust` resolves a job's missing `toolchain` to
//! the nightly in `rust-toolchain.toml`, so a release job whose pin does not take
//! effect builds the stable's proof on the nightly and goes green, and a second
//! nightly named anywhere but that file goes stale on the next bump. Requirement
//! proved: a release pin counts only when the step that carries it runs before any
//! build and cannot be switched off; a pin to a nightly is refused in every
//! spelling a line-split reader can miss and in every file the runner reads (a new
//! workflow, a `.yaml` or `.YML` workflow, a composite action).

use std::error::Error;
use std::fs;
use std::ops::Range;

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_gate::{Outcome, Tree};
use crate::toolchain_box::{TestResult, another, nightly, read};

/// A job that ships, its workflow, and the short name the gate's refusal gives it.
const RELEASE_SITES: [(&str, &str, &str); 3] = [
    (".github/workflows/ci.yml", "package_smoke", "ci.yml"),
    (".github/workflows/ci.yml", "docs", "ci.yml"),
    (".github/workflows/pages.yml", "deploy", "pages.yml"),
];

/// Ways a step is kept from running, or from failing the job, that leave its text
/// (and so its `toolchain:` line) in place.
const SWITCHES: [&str; 5] = [
    "if: false",
    "if: ${{ false }}",
    "if: failure()",
    "if: github.event_name == 'never'",
    "continue-on-error: true",
];

/// Writes `text` as `rel` in the copy, creating its directory.
fn put(tree: &Tree, rel: &str, text: &str) -> TestResult {
    let target = tree.root.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(target, text)?;
    Ok(())
}

/// Puts `rel` back as committed.
fn reset(tree: &Tree, rel: &str) -> TestResult {
    put(tree, rel, &read(rel)?)
}

/// Rewrites `rel` through `edit` and says whether anything changed, so an edit that
/// found no place to land is never mistaken for one the gate let through.
fn edited(
    tree: &Tree,
    rel: &str,
    edit: impl FnOnce(&str) -> String,
) -> Result<bool, Box<dyn Error>> {
    let before = fs::read_to_string(tree.root.join(rel))?;
    tree.edit(rel, edit)?;
    Ok(fs::read_to_string(tree.root.join(rel))? != before)
}

/// The failure line for `label` unless `verdict` is a refusal (exit 1) whose
/// stderr holds every one of `needles`.
fn unrefused(label: &str, verdict: &Outcome, needles: &[&str]) -> Option<String> {
    let named = needles.iter().all(|word| verdict.stderr.contains(word));
    (verdict.code != Some(1) || !named).then(|| {
        format!(
            "{label}: code {:?}, wanted a refusal naming {needles:?}, stderr {:?}",
            verdict.code, verdict.stderr
        )
    })
}

/// Edits `file` through `edit`, takes the gate's verdict, puts the file back, and
/// returns the failure line unless the verdict is a refusal naming `needles`. An
/// edit that changed nothing is an error, never a pass.
fn probe(
    tree: &Tree,
    file: &str,
    label: &str,
    needles: &[&str],
    edit: impl FnOnce(&str) -> String,
) -> Result<Option<String>, Box<dyn Error>> {
    let landed = edited(tree, file, edit)?;
    let verdict = tree.parity()?;
    reset(tree, file)?;
    if !landed {
        return Err(format!("{label}: the edit found nothing to change").into());
    }
    Ok(unrefused(label, &verdict, needles))
}

/// Ends a journey: the copy, as it now stands, passes (the control a refusal is
/// judged against), and no refusal above was missed.
fn settle(tree: Tree, what: &str, mut missed: Vec<String>) -> TestResult {
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(verdict.code, Some(0), "{what}: {}", verdict.stderr);
    missed.sort_unstable();
    missed.dedup();
    assert!(
        missed.is_empty(),
        "what the gate let through:\n{}",
        missed.join("\n")
    );
    Ok(())
}

/// The release the lane table names.
fn release() -> Result<String, Box<dyn Error>> {
    let lanes = read("scripts/gate-lanes.toml")?;
    lanes
        .lines()
        .skip_while(|line| line.trim() != "[toolchain]")
        .find_map(|line| line.strip_prefix("release = \""))
        .and_then(|rest| rest.split('"').next())
        .map(str::to_owned)
        .ok_or_else(|| "the lane table names no release".into())
}

/// The indent of `line`, in spaces.
fn indent(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

/// The lines of `text`, owned.
fn lines_of(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// The lines, written as a file again.
fn joined(lines: &[String]) -> String {
    format!("{}\n", lines.join("\n"))
}

/// The key text of a step line: past its indent and a leading `- `.
fn key_text(line: &str) -> &str {
    let trimmed = line.trim_start();
    match trimmed.strip_prefix("- ") {
        Some(rest) => rest,
        None => trimmed,
    }
}

/// The lines of job `job`: from its `  <job>:` key to the next line that is not
/// part of it.
fn job_span(lines: &[String], job: &str) -> Option<Range<usize>> {
    let key = format!("  {job}:");
    let start = lines.iter().position(|line| line.trim_end() == key)?;
    let end = match lines
        .iter()
        .enumerate()
        .skip(start.saturating_add(1))
        .find(|entry| !entry.1.is_empty() && !entry.1.starts_with("   "))
    {
        Some(entry) => entry.0,
        None => lines.len(),
    };
    Some(start..end)
}

/// Where each step of the job begins and ends.
fn step_spans(lines: &[String], job: &Range<usize>) -> Vec<Range<usize>> {
    let opens_step = |at: &usize| {
        lines
            .get(*at)
            .is_some_and(|line| line.trim_start().starts_with("- "))
    };
    let Some(steps_at) = job
        .clone()
        .find(|at| lines.get(*at).is_some_and(|line| line.trim() == "steps:"))
    else {
        return Vec::new();
    };
    let Some(first) = (steps_at.saturating_add(1)..job.end).find(opens_step) else {
        return Vec::new();
    };
    let Some(head) = lines.get(first) else {
        return Vec::new();
    };
    let pad = indent(head);
    let opens: Vec<usize> = (first..job.end)
        .filter(|at| opens_step(at) && lines.get(*at).is_some_and(|line| indent(line) == pad))
        .collect();
    let mut ends: Vec<usize> = opens.iter().skip(1).copied().collect();
    ends.push(job.end);
    opens
        .into_iter()
        .zip(ends)
        .map(|pair| pair.0..pair.1)
        .collect()
}

/// The line of the `uses: ./.github/actions/hosted-rust` inside `span`.
fn uses_line(lines: &[String], span: &Range<usize>) -> Option<usize> {
    span.clone().find(|at| {
        lines
            .get(*at)
            .is_some_and(|line| key_text(line).trim_end() == "uses: ./.github/actions/hosted-rust")
    })
}

/// The job's step spans, the index of its hosted-rust step among them, and that
/// step's `uses:` line.
fn hosted(lines: &[String], job: &str) -> Option<(Vec<Range<usize>>, usize, usize)> {
    let span = job_span(lines, job)?;
    let spans = step_spans(lines, &span);
    let (index, uses) = spans
        .iter()
        .enumerate()
        .find_map(|entry| uses_line(lines, entry.1).map(|uses| (entry.0, uses)))?;
    Some((spans, index, uses))
}

/// The file with a line `switch` in the job's hosted-rust step, at the step's own
/// column, so the step still reads the `toolchain:` it carries.
fn switched_off(text: &str, job: &str, switch: &str) -> String {
    let mut lines = lines_of(text);
    let Some((_, _, uses)) = hosted(&lines, job) else {
        return text.to_owned();
    };
    let Some(line) = lines.get(uses) else {
        return text.to_owned();
    };
    let dash = if line.trim_start().starts_with("- ") {
        2
    } else {
        0
    };
    let pad = " ".repeat(indent(line).saturating_add(dash));
    lines.insert(uses.saturating_add(1), format!("{pad}{switch}"));
    joined(&lines)
}

/// The file with the job's hosted-rust step and the step after it exchanged.
fn pinned_last(text: &str, job: &str) -> String {
    let mut lines = lines_of(text);
    let Some((spans, index, _)) = hosted(&lines, job) else {
        return text.to_owned();
    };
    let (Some(pin), Some(next)) = (spans.get(index), spans.get(index.saturating_add(1))) else {
        return text.to_owned();
    };
    let (Some(pin_lines), Some(next_lines)) = (
        lines.get(pin.clone()).map(<[String]>::to_vec),
        lines.get(next.clone()).map(<[String]>::to_vec),
    ) else {
        return text.to_owned();
    };
    lines.splice(pin.start..next.end, next_lines.into_iter().chain(pin_lines));
    joined(&lines)
}

#[test]
fn sim_a_release_step_that_never_runs_is_not_a_release_pin() -> TestResult {
    // Story: an agent that wants a job quiet adds `if: false` (or `failure()`, or
    // `continue-on-error`) to the step that pins the stable. The line
    // `toolchain: "1.100.1"` is still there for the gate to read, but the step
    // never installs the stable, so the package smoke, the docs gates and the
    // Pages deploy build on the nightly in `rust-toolchain.toml` and go green. The
    // gate must refuse each, naming the workflow and the job.
    let tree = Tree::new("adv-switched-off")?;
    let mut silent = Vec::new();
    replay_sweep("switched-off", 2, |rng: &mut Rng, trace| {
        let mut order: Vec<(&str, &str, &str, &str)> = Vec::new();
        for site in RELEASE_SITES {
            for switch in SWITCHES {
                order.push((site.0, site.1, site.2, switch));
            }
        }
        // A seeded rotation, so the order the cases run in is the seed's.
        let turn = usize::try_from(rng.below(15))?;
        let span = order.len();
        order.rotate_left(turn.min(span));
        for (file, job, short, switch) in order {
            let landed = edited(&tree, file, |text| switched_off(text, job, switch))?;
            let verdict = tree.parity()?;
            reset(&tree, file)?;
            trace.record(&format!("{file} {job} {switch} {:?}", verdict.code));
            if !landed {
                return refuse(format!("{file} {job}: the edit found no hosted-rust step"));
            }
            silent.extend(unrefused(
                &format!("{file} {job} with `{switch}`"),
                &verdict,
                &[short],
            ));
        }
        Ok(())
    })?;
    settle(tree, "the committed tree passes", silent)
}

#[test]
fn sim_a_release_job_that_builds_before_it_pins_the_release_is_refused() -> TestResult {
    // Story: a merge conflict resolves by putting the pin step under the step that
    // runs cargo. The pin is in the file, in the right `with:`, in the right job;
    // the smoke and the doc build run first, on the image's nightly, and only then
    // is the stable installed for nobody. The gate must name the job.
    let tree = Tree::new("adv-pinned-last")?;
    let mut silent = Vec::new();
    for &(file, job, short) in RELEASE_SITES.iter().take(2) {
        let label = format!("{file} {job} pinned last");
        silent.extend(probe(&tree, file, &label, &[short], |text| {
            pinned_last(text, job)
        })?);
    }
    settle(tree, "the committed tree passes", silent)
}

/// One way of writing a pin into a new workflow.
struct Spelling {
    /// What it is, for the failure message.
    label: &'static str,
    /// The `on:` block's body, under `on:`.
    on: &'static str,
    /// Keys of the job before `steps:`.
    job: &'static str,
    /// What follows the hosted-rust step's `uses:` line; `{x}` is the nightly.
    with: &'static str,
}

/// The spelling every other one is a variation of.
const PLAIN: Spelling = Spelling {
    label: "plain",
    on: "  workflow_dispatch:\n",
    job: "",
    with: "        with:\n          toolchain: \"{x}\"\n          cache-key: sim\n",
};

/// The spellings of a pin that the readers of YAML accept and a line-split reader
/// can miss.
const SPELLINGS: [Spelling; 4] = [
    Spelling {
        label: "a space before the colon",
        with: "        with:\n          toolchain : \"{x}\"\n",
        ..PLAIN
    },
    Spelling {
        label: "a quoted key",
        with: "        with:\n          \"toolchain\": \"{x}\"\n",
        ..PLAIN
    },
    Spelling {
        label: "a quoted key in a flow mapping",
        with: "        with: {\"toolchain\": \"{x}\", cache-key: sim}\n",
        ..PLAIN
    },
    Spelling {
        label: "the value on the next line",
        with: "        with:\n          toolchain:\n            {x}\n",
        ..PLAIN
    },
];

/// A workflow `zz-sim` whose one job runs hosted-rust the way `spelling` says.
fn side_workflow(spelling: &Spelling, nightly_name: &str) -> String {
    let fill = |text: &str| text.replace("{x}", nightly_name);
    format!(
        "name: zz-sim\non:\n{}jobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n{}    steps:\n      - uses: actions/checkout@v7.0.1\n      - uses: ./.github/actions/hosted-rust\n{}",
        fill(spelling.on),
        fill(spelling.job),
        fill(spelling.with)
    )
}

#[test]
fn sim_a_pin_to_a_nightly_is_refused_whatever_yaml_spelling_writes_it() -> TestResult {
    // Story: Dependabot's stale branch, a copied snippet or an agent that "cannot
    // find where the date lives" names a second nightly in a workflow: with a space
    // before the colon, as a quoted key, in a flow mapping, or on the line after.
    // Each installs a toolchain nobody bumps. A control that spells the release the
    // plain way passes.
    let current = read("rust-toolchain.toml")?;
    let tree = Tree::new("adv-spellings")?;
    let mut missed = Vec::new();
    replay_sweep("spellings", 3, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("the draw {stale} is the committed channel"));
        }
        for spelling in &SPELLINGS {
            let text = side_workflow(spelling, &stale);
            put(&tree, ".github/workflows/zz-sim.yml", &text)?;
            let verdict = tree.parity()?;
            trace.record(&format!("{} {:?}", spelling.label, verdict.code));
            missed.extend(unrefused(spelling.label, &verdict, &[&stale]));
        }
        Ok(())
    })?;
    let text = side_workflow(&PLAIN, &release()?);
    put(&tree, ".github/workflows/zz-sim.yml", &text)?;
    settle(tree, "a new workflow that pins the release passes", missed)
}

// An edit of a workflow file that takes the job it is aimed at.
type Edit = fn(&str, &str) -> String;

/// The span of the job's hosted-rust step.
fn hosted_span(lines: &[String], job: &str) -> Option<Range<usize>> {
    let (spans, index, _) = hosted(lines, job)?;
    spans.get(index).cloned()
}

/// The file with the job's hosted-rust step replaced by a `run:` step whose script
/// only spells the lines of one.
fn scripted(text: &str, job: &str, pin: &str) -> String {
    let mut lines = lines_of(text);
    let Some(span) = hosted_span(&lines, job) else {
        return text.to_owned();
    };
    let Some(first) = lines.get(span.start) else {
        return text.to_owned();
    };
    let pad = " ".repeat(indent(first));
    let fake = [
        format!("{pad}- name: Pretend to pin the release"),
        format!("{pad}  run: |"),
        format!("{pad}    uses: ./.github/actions/hosted-rust"),
        format!("{pad}    with:"),
        format!("{pad}      toolchain: \"{pin}\""),
    ];
    lines.splice(span, fake);
    joined(&lines)
}

/// The file with a block scalar of list-looking lines among the hosted-rust step's
/// own `with:` children, above its pin.
fn listed(text: &str, job: &str) -> String {
    let mut lines = lines_of(text);
    let Some(mut span) = hosted_span(&lines, job) else {
        return text.to_owned();
    };
    let found = span.find(|at| {
        lines
            .get(*at)
            .is_some_and(|line| key_text(line).trim_end() == "with:")
    });
    let Some(at) = found else {
        return text.to_owned();
    };
    let below = at.saturating_add(1);
    let Some(child) = lines.get(below).map(|line| indent(line)) else {
        return text.to_owned();
    };
    let pad = " ".repeat(child);
    let added = [
        format!("{pad}components: |"),
        format!("{pad}  - clippy"),
        format!("{pad}  - rustfmt"),
    ];
    lines.splice(below..below, added);
    joined(&lines)
}

/// The file with a matrix whose `include:` is a list, in the job's keys above its
/// `steps:`; a job that already has a `strategy:` is left as it is.
fn matrixed(text: &str, job: &str) -> String {
    let mut lines = lines_of(text);
    let Some(mut span) = job_span(&lines, job) else {
        return text.to_owned();
    };
    let has_strategy = span.clone().any(|at| {
        lines
            .get(at)
            .is_some_and(|line| line.trim_start().starts_with("strategy:"))
    });
    let found = span.find(|at| lines.get(*at).is_some_and(|line| line.trim() == "steps:"));
    let (false, Some(at)) = (has_strategy, found) else {
        return text.to_owned();
    };
    let Some(pad) = lines.get(at).map(|line| " ".repeat(indent(line))) else {
        return text.to_owned();
    };
    let added = [
        format!("{pad}strategy:"),
        format!("{pad}  matrix:"),
        format!("{pad}    include:"),
        format!("{pad}      - note: a"),
    ];
    lines.splice(at..at, added);
    joined(&lines)
}

#[test]
fn sim_a_pin_written_inside_a_script_is_not_a_hosted_rust_step() -> TestResult {
    // Story: an agent that "keeps the pin visible" replaces the pinning step with a
    // `run:` step whose script prints the lines a hosted-rust step would carry
    // (`uses: ./.github/actions/hosted-rust`, `toolchain: "1.100.1"`). The lines
    // are there for any reader that does not know a block scalar from a key, but
    // no step installs the stable, and the job builds on the nightly and goes
    // green. The gate must say the job runs no hosted-rust step.
    let pin = release()?;
    let tree = Tree::new("adv-scripted")?;
    let mut silent = Vec::new();
    for &(file, job, short) in &RELEASE_SITES {
        let label = format!("{file} {job} with the pin in a script");
        silent.extend(probe(
            &tree,
            file,
            &label,
            &[short, "hosted-rust"],
            |text| scripted(text, job, &pin),
        )?);
    }
    settle(tree, "the committed tree passes", silent)
}

#[test]
fn sim_a_release_job_with_lists_and_dashed_scalars_in_its_yaml_still_passes() -> TestResult {
    // Story: a release job gains a matrix with an `include:` list above its steps,
    // or a hosted-rust input written as a block scalar of dashed lines above the
    // pin. Both are YAML any reader takes as one job with one pinned step; a gate
    // that takes the first dash it meets for a step, or a dashed line inside a
    // step for a new step, loses the pin and refuses a job that pins the release.
    let tree = Tree::new("adv-lists")?;
    let edits: [(&str, Edit); 2] = [
        ("a matrix include list above the steps", matrixed),
        ("a block scalar of dashes among the with: keys", listed),
    ];
    let mut silent = Vec::new();
    for (label, edit) in edits {
        let mut landed = 0_u32;
        for &(file, job, _) in &RELEASE_SITES {
            if edited(&tree, file, |text| edit(text, job))? {
                landed = landed.saturating_add(1);
                let verdict = tree.parity()?;
                if verdict.code != Some(0) {
                    silent.push(format!(
                        "{label}, {file} {job}: code {:?}, stderr {:?}",
                        verdict.code, verdict.stderr
                    ));
                }
                reset(&tree, file)?;
            }
        }
        assert!(landed >= 1, "{label}: the edit landed in no release job");
    }
    settle(tree, "the committed tree passes", silent)
}

/// Drops the `toolchain:` lines of the job's hosted-rust step, so the step falls
/// back to the nightly; says whether any went.
fn strip_pin(lines: &mut Vec<String>, job: &str) -> bool {
    let Some((spans, index, _)) = hosted(lines, job) else {
        return false;
    };
    let Some(step) = spans.get(index) else {
        return false;
    };
    let before = lines.len();
    let kept: Vec<String> = lines
        .iter()
        .enumerate()
        .filter(|entry| !(step.contains(&entry.0) && key_text(entry.1).starts_with("toolchain:")))
        .map(|entry| entry.1.clone())
        .collect();
    *lines = kept;
    lines.len() != before
}

/// A block scalar whose text is a pinned hosted-rust step under `steps:`, written
/// from column `pad`.
fn decoy(pad: usize, pin: &str) -> Vec<String> {
    let lines = [
        "steps:",
        "  - uses: ./.github/actions/hosted-rust",
        "    with:",
        &format!("      toolchain: \"{pin}\""),
    ];
    let lead = " ".repeat(pad);
    lines.iter().map(|line| format!("{lead}{line}")).collect()
}

/// The job with its real pin gone and a job-level `env:` value that reads as a
/// pinned `steps:` list, ahead of the real `steps:`.
fn decoy_steps(text: &str, job: &str, pin: &str) -> String {
    let mut lines = lines_of(text);
    if !strip_pin(&mut lines, job) {
        return text.to_owned();
    }
    let Some(span) = job_span(&lines, job) else {
        return text.to_owned();
    };
    let Some(at) = span
        .clone()
        .find(|at| lines.get(*at).is_some_and(|line| line.trim() == "steps:"))
    else {
        return text.to_owned();
    };
    let Some(pad) = lines.get(at).map(|line| indent(line)) else {
        return text.to_owned();
    };
    let env = (span.start..at).find(|row| {
        lines
            .get(*row)
            .is_some_and(|line| indent(line) == pad && line.trim() == "env:")
    });
    let lead = " ".repeat(pad);
    let mut block = vec![format!("{lead}  NOTE: |")];
    block.extend(decoy(pad.saturating_add(4), pin));
    let place = match env {
        Some(row) => row.saturating_add(1),
        None => {
            block.insert(0, format!("{lead}env:"));
            at
        }
    };
    lines.splice(place..place, block);
    joined(&lines)
}

/// The job with its real pin gone and a top-level `run-name:` block scalar ahead of
/// `jobs:` that reads as a job of the same name with a pinned step.
fn decoy_job(text: &str, job: &str, pin: &str) -> String {
    let mut lines = lines_of(text);
    if !strip_pin(&mut lines, job) {
        return text.to_owned();
    }
    let Some(at) = lines.iter().position(|line| line == "jobs:") else {
        return text.to_owned();
    };
    let mut block = vec!["run-name: |".to_owned(), format!("  {job}:")];
    block.extend(decoy(4, pin));
    lines.splice(at..at, block);
    joined(&lines)
}

#[test]
fn sim_a_pin_inside_a_block_scalar_never_stands_in_for_the_release_step() -> TestResult {
    // Story: an agent deletes the stable pin from a release job's hosted-rust step
    // and leaves, in a job-level `env:` value or a top-level `run-name:`, text that
    // reads as `steps:` (or as the whole job) with a pinned hosted-rust step. The
    // runner sees one string; the real step resolves to the nightly and the release
    // proof goes green on it. The gate must read keys only where YAML puts them and
    // refuse the job, naming it.
    let pin = release()?;
    let tree = Tree::new("adv-decoy")?;
    let mut silent = Vec::new();
    for &(file, job, short) in &RELEASE_SITES {
        silent.extend(probe(
            &tree,
            file,
            &format!("{file} {job} with a decoy steps: in env"),
            &[short, job, "does not pin"],
            |text| decoy_steps(text, job, &pin),
        )?);
        silent.extend(probe(
            &tree,
            file,
            &format!("{file} {job} with a decoy job in run-name"),
            &[short, job, "does not pin"],
            |text| decoy_job(text, job, &pin),
        )?);
    }
    settle(tree, "the committed tree passes", silent)
}

/// A composite action that pins `pin` through hosted-rust.
fn pinning_action(pin: &str) -> String {
    format!(
        "name: zz-sim\ndescription: a composite action of the simulation\nruns:\n  using: composite\n  steps:\n    - uses: ./.github/actions/hosted-rust\n      with:\n        toolchain: \"{pin}\"\n"
    )
}

#[test]
fn sim_a_nightly_pinned_in_another_file_the_runner_reads_is_refused() -> TestResult {
    // Story: the nightly is named for hosted-rust somewhere the author of the rule
    // did not look: a composite action under `.github/actions`, a workflow saved
    // as `.yaml`, or one saved as `.YML`. Each puts a second copy of the date where
    // the next bump will not find it.
    let current = read("rust-toolchain.toml")?;
    let tree = Tree::new("adv-elsewhere")?;
    let mut missed = Vec::new();
    replay_sweep("elsewhere", 2, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("the draw {stale} is the committed channel"));
        }
        let workflow = side_workflow(&PLAIN, &stale);
        let cases: [(&str, String); 3] = [
            (".github/workflows/zz-sim.yaml", workflow.clone()),
            (".github/workflows/zz-sim.YML", workflow),
            (".github/actions/zz-sim/action.yml", pinning_action(&stale)),
        ];
        for (rel, text) in cases {
            put(&tree, rel, &text)?;
            let verdict = tree.parity()?;
            fs::remove_file(tree.root.join(rel))?;
            trace.record(&format!("{rel} {:?}", verdict.code));
            missed.extend(unrefused(rel, &verdict, &[&stale]));
        }
        Ok(())
    })?;
    put(
        &tree,
        ".github/actions/zz-sim/action.yml",
        &pinning_action(&release()?),
    )?;
    settle(
        tree,
        "a composite action that pins the release passes",
        missed,
    )
}

#[test]
fn a_release_job_the_lane_table_names_cannot_be_renamed_away_quietly() -> TestResult {
    // Story: a person renames `package_smoke` to `package-smoke`, or an agent drops
    // the Pages workflow and leaves `release_jobs` as it was. The table names a job
    // the workflow lacks; each refusal says which entry, a refused tree is never
    // reported as agreeing, and the gate does not write the table it reads.
    let tree = Tree::new("adv-renamed")?;
    let lanes_file = tree.root.join("scripts/gate-lanes.toml");
    let before = fs::read_to_string(&lanes_file)?;
    let ci = ".github/workflows/ci.yml";
    let landed = edited(&tree, ci, |text| {
        text.replacen("  package_smoke:\n", "  package-smoke:\n", 1)
    })?;
    let renamed = tree.parity()?;
    reset(&tree, ci)?;
    fs::remove_file(tree.root.join(".github/workflows/pages.yml"))?;
    let removed = tree.parity()?;
    let after = fs::read_to_string(&lanes_file)?;
    tree.finish()?;
    assert!(landed, "the rename found the job");
    assert_eq!(
        after, before,
        "the gate reads the table and never writes it"
    );
    for (what, verdict, named) in [
        ("a renamed release job", &renamed, "package_smoke"),
        ("a deleted release workflow", &removed, "pages.yml"),
    ] {
        assert_eq!(verdict.code, Some(1), "{what}: {}", verdict.stderr);
        assert!(
            verdict.stderr.contains(named),
            "{what}: the refusal names {named}: {:?}",
            verdict.stderr
        );
        assert!(
            !verdict.stdout.contains("toolchain agree"),
            "{what}: a refused tree is not reported as agreeing: {:?}",
            verdict.stdout
        );
    }
    Ok(())
}
