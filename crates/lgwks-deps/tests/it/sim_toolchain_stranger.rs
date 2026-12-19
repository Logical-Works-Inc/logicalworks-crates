//! The one-source-of-the-nightly gate and install step, over the stranger things a
//! tree, a Windows checkout, a merge conflict or a second reader of the lane table
//! can do that the first two families did not draw.
//!
//! Source: #1282 (PR #1365). Requirement proved: a pin to any nightly is refused
//! wherever a composite action lives and in whatever case its key is written; a
//! correct release pin is never refused for where a comment sits or how its value
//! is quoted; a release job never keeps an empty pin or a later hosted-rust step
//! that resolves the nightly; the Rust reader of the lane table and the shell
//! reader the install step uses agree on what the release is; and a workflow the
//! gate cannot read is a refusal, never a panic and never a pass.

use std::error::Error;
use std::fs;
use std::path::Path;

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_gate::{Outcome, Tree};
use crate::toolchain_box::{TestResult, another, nightly, read};

/// The three jobs that ship: the workflow, the job, and the short name the gate's
/// refusal gives the workflow.
pub(crate) const SITES: [(&str, &str, &str); 3] = [
    (".github/workflows/ci.yml", "package_smoke", "ci.yml"),
    (".github/workflows/ci.yml", "docs", "ci.yml"),
    (".github/workflows/pages.yml", "deploy", "pages.yml"),
];

/// The release the lane table names, read from the text after its `[toolchain]`
/// header.
pub(crate) fn release_pin() -> Result<String, Box<dyn Error>> {
    let lanes = read("scripts/gate-lanes.toml")?;
    let (_, table) = lanes
        .split_once("\n[toolchain]\n")
        .ok_or("the lane table has no [toolchain]")?;
    let (_, rest) = table
        .split_once("\nrelease = \"")
        .or_else(|| table.split_once("release = \""))
        .ok_or("the lane table names no release")?;
    let (name, _) = rest.split_once('"').ok_or("the release is not closed")?;
    Ok(name.to_owned())
}

/// Writes `text` as `rel` in the copy, making the directories above it.
pub(crate) fn put(tree: &Tree, rel: &str, text: &str) -> TestResult {
    let target = tree.root.join(rel);
    fs::create_dir_all(target.parent().ok_or("a file with no directory")?)?;
    fs::write(&target, text)?;
    Ok(())
}

/// Puts `rel` back as committed.
fn reset(tree: &Tree, rel: &str) -> TestResult {
    put(tree, rel, &read(rel)?)
}

/// The failure line for `label` unless `verdict` is a refusal (exit 1) whose
/// stderr holds every one of `needles`.
pub(crate) fn unrefused(label: &str, verdict: &Outcome, needles: &[&str]) -> Option<String> {
    let named = needles.iter().all(|word| verdict.stderr.contains(word));
    (verdict.code != Some(1) || !named).then(|| {
        format!(
            "{label}: code {:?}, wanted a refusal naming {needles:?}, stderr {:?}",
            verdict.code, verdict.stderr
        )
    })
}

/// The failure line for `label` unless `verdict` is a pass.
pub(crate) fn unadmitted(label: &str, verdict: &Outcome) -> Option<String> {
    (verdict.code != Some(0)).then(|| {
        format!(
            "{label}: code {:?}, wanted a pass, stderr {:?}",
            verdict.code, verdict.stderr
        )
    })
}

/// Ends a journey: no verdict above was wrong.
pub(crate) fn settle(mut missed: Vec<String>, what: &str) -> TestResult {
    missed.sort_unstable();
    missed.dedup();
    if missed.is_empty() {
        return Ok(());
    }
    refuse(format!("{what}:\n{}", missed.join("\n")))
}

/// The lines of `text`, owned.
pub(crate) fn lines_of(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// The indent of `line`, in spaces.
pub(crate) fn indent(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

/// The line the `hosted-rust` step of `job` has its `uses:` on, and the line of its
/// `with:`.
fn hosted_step(lines: &[String], job: &str) -> Option<(usize, usize)> {
    let header = format!("  {job}:");
    let start = lines.iter().position(|line| line.trim_end() == header)?;
    let uses = lines
        .iter()
        .enumerate()
        .skip(start)
        .find(|&(_, line)| {
            line.trim().trim_start_matches("- ") == "uses: ./.github/actions/hosted-rust"
        })
        .map(|(at, _)| at)?;
    let with = lines
        .iter()
        .enumerate()
        .skip(uses)
        .find(|&(_, line)| line.trim() == "with:")
        .map(|(at, _)| at)?;
    Some((uses, with))
}

/// `text` with `extra` put on the lines just under the `with:` of `job`'s
/// hosted-rust step.
fn under_with(text: &str, job: &str, extra: &[&str]) -> String {
    let mut lines = lines_of(text);
    let Some((_, with)) = hosted_step(&lines, job) else {
        return text.to_owned();
    };
    for (offset, line) in extra.iter().enumerate() {
        lines.insert(
            with.saturating_add(1).saturating_add(offset),
            (*line).to_owned(),
        );
    }
    format!("{}\n", lines.join("\n"))
}

/// `text` with the first `from` after `job`'s header spelled `to`.
pub(crate) fn respelled(text: &str, job: &str, from: &str, to: &str) -> String {
    let marker = format!("\n  {job}:\n");
    match text.split_once(&marker) {
        Some((head, tail)) => format!("{head}{marker}{}", tail.replacen(from, to, 1)),
        None => text.to_owned(),
    }
}

/// `text` with a second hosted-rust step, whose `with:` is `with`, right after the
/// step `job` pins the release in.
pub(crate) fn with_second_step(text: &str, job: &str, lead: &[&str], with: &[&str]) -> String {
    let mut lines = lines_of(text);
    let Some((uses, _)) = hosted_step(&lines, job) else {
        return text.to_owned();
    };
    let mut dash = uses;
    while lines
        .get(dash)
        .is_some_and(|line| !line.trim_start().starts_with("- "))
    {
        if dash == 0 {
            return text.to_owned();
        }
        dash = dash.saturating_sub(1);
    }
    let pad = match lines.get(dash) {
        Some(line) => indent(line),
        None => return text.to_owned(),
    };
    let mut end = uses.saturating_add(1);
    while let Some(line) = lines.get(end) {
        if !line.trim().is_empty() && indent(line) <= pad {
            break;
        }
        end = end.saturating_add(1);
    }
    // Keep a comment or a blank that belongs to the next step with that step.
    while end > uses.saturating_add(1)
        && lines
            .get(end.saturating_sub(1))
            .is_some_and(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    {
        end = end.saturating_sub(1);
    }
    let gap = " ".repeat(pad);
    let mut step: Vec<String> = lead.iter().map(|line| (*line).to_owned()).collect();
    step.push(format!("{gap}- name: a second hosted-rust"));
    step.push(format!("{gap}  uses: ./.github/actions/hosted-rust"));
    if !with.is_empty() {
        step.push(format!("{gap}  with:"));
        step.extend(with.iter().map(|line| format!("{gap}    {line}")));
    }
    for (offset, line) in step.into_iter().enumerate() {
        lines.insert(end.saturating_add(offset), line);
    }
    format!("{}\n", lines.join("\n"))
}

/// A composite action that runs hosted-rust with `with` under it.
fn composite(with: &str) -> String {
    format!(
        "name: zz-sim\ndescription: sim\nruns:\n  using: composite\n  steps:\n    - uses: ./.github/actions/hosted-rust\n      with:\n        {with}\n        cache-key: sim\n"
    )
}

/// A workflow `zz-sim` whose one job runs `./<dir>` and then hosted-rust with `with`.
fn side_workflow(uses_dir: &str, with: &str) -> String {
    format!(
        "name: zz-sim\non:\n  workflow_dispatch:\njobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n    steps:\n      - uses: actions/checkout@v7.0.1\n      - uses: ./{uses_dir}\n      - uses: ./.github/actions/hosted-rust\n        with:\n          {with}\n          cache-key: sim\n"
    )
}

#[test]
fn sim_a_stale_nightly_in_a_composite_action_is_refused_wherever_the_action_lives() -> TestResult {
    // Story: an agent that "cannot find where the date lives" groups its steps into a
    // composite action one directory deeper than the bot's habit, or beside the
    // workflows in `ci/steps`, and pins last month's nightly there. A workflow runs
    // it; the gate reads the workflows and the first level of `.github/actions`
    // and calls the tree clean while the job builds on a second nightly. The same
    // action pinning the release passes, so the refusal is for the nightly.
    let current = read("rust-toolchain.toml")?;
    let release = release_pin()?;
    let tree = Tree::new("stranger-nested")?;
    let homes: [(&str, &str, &str); 4] = [
        ("first level", ".github/actions/zz-first", "action.yml"),
        (
            "one level deeper",
            ".github/actions/zz-group",
            "inner/action.yml",
        ),
        (
            "two levels deeper",
            ".github/actions/zz-group",
            "a/b/action.yml",
        ),
        ("beside the workflows", "ci", "steps/action.yml"),
    ];
    let mut missed = Vec::new();
    replay_sweep("nested-actions", 3, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("the draw {stale} is the committed channel"));
        }
        for (label, top, file) in homes {
            let used = match file.rsplit_once('/') {
                Some((inner, _)) => format!("{top}/{inner}"),
                None => top.to_owned(),
            };
            for (pin, is_stale) in [(&stale, true), (&release, false)] {
                put(
                    &tree,
                    &format!("{top}/{file}"),
                    &composite(&format!("toolchain: \"{pin}\"")),
                )?;
                put(
                    &tree,
                    ".github/workflows/zz-sim.yml",
                    &side_workflow(&used, "cache-key: use"),
                )?;
                let verdict = tree.parity()?;
                fs::remove_dir_all(tree.root.join(top))?;
                fs::remove_file(tree.root.join(".github/workflows/zz-sim.yml"))?;
                trace.record(&format!("{label} {is_stale} {:?}", verdict.code));
                let line = format!("{label} pinning {pin}");
                missed.extend(if is_stale {
                    unrefused(&line, &verdict, &[pin])
                } else {
                    unadmitted(&line, &verdict)
                });
            }
        }
        Ok(())
    })?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(
        missed,
        "what the gate let through, or refused for no nightly",
    )
}

#[test]
fn sim_a_pin_is_refused_whatever_case_its_input_key_is_written_in() -> TestResult {
    // Story: GitHub binds a `with:` key to an input without regard to case, so a
    // copied snippet whose key is `Toolchain` or `TOOLCHAIN` (an auto-capitalising
    // editor, a caps lock) installs its stale nightly all the same. The gate that
    // matches the lower-case key only calls the workflow clean.
    let current = read("rust-toolchain.toml")?;
    let tree = Tree::new("stranger-case")?;
    let mut missed = Vec::new();
    replay_sweep("key-case", 3, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("the draw {stale} is the committed channel"));
        }
        for key in ["toolchain", "Toolchain", "TOOLCHAIN", "toolChain"] {
            put(
                &tree,
                ".github/workflows/zz-sim.yml",
                &side_workflow(".github/actions/lgwks-gate", &format!("{key}: \"{stale}\"")),
            )?;
            let verdict = tree.parity()?;
            fs::remove_file(tree.root.join(".github/workflows/zz-sim.yml"))?;
            trace.record(&format!("{key} {:?}", verdict.code));
            missed.extend(unrefused(&format!("key {key:?}"), &verdict, &[&stale]));
        }
        Ok(())
    })?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(missed, "what the gate let through")
}

/// Every file under `dir`, as paths relative to `root`.
fn files_under(root: &Path, dir: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(next) = dirs.pop() {
        for entry in fs::read_dir(root.join(&next))? {
            let entry = entry?;
            let rel = format!("{next}/{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                dirs.push(rel);
            } else {
                found.push(rel);
            }
        }
    }
    Ok(found)
}

/// Turns every text file of `.github` in the copy to CRLF.
fn to_crlf(tree: &Tree) -> TestResult {
    for rel in files_under(&tree.root, ".github")? {
        let path = tree.root.join(&rel);
        if let Ok(text) = fs::read_to_string(&path) {
            fs::write(&path, text.replace("\r\n", "\n").replace('\n', "\r\n"))?;
        }
    }
    Ok(())
}

/// The stderr lines of a refusal that speak of a pin or of the release jobs.
fn pin_lines(verdict: &Outcome) -> Vec<&str> {
    verdict
        .stderr
        .lines()
        .filter(|line| {
            [
                " pins {",
                "toolchain.release",
                "release_jobs",
                "hosted-rust",
            ]
            .iter()
            .any(|word| line.contains(word))
        })
        .collect()
}

#[test]
fn sim_a_windows_checkout_of_every_workflow_still_passes_and_still_refuses_a_lost_pin() -> TestResult
{
    // Story: a contributor on Windows clones with `core.autocrlf`, so every workflow
    // and action in `.github` ends its lines in CRLF. The gate raises nothing about a
    // pin that is there, and the docs job that loses its pin is refused by name just
    // as it is on Linux; a refusal that reads `1.100.1"\r` as another release would
    // fail every Windows contributor, and one that reads the job as absent would
    // pass the lost pin.
    let release = release_pin()?;
    let pin = format!("          toolchain: \"{release}\"\n          cache-key: docs\n");
    let lost = |text: &str| text.replacen(&pin, "          cache-key: docs\n", 1);

    let tree = Tree::new("stranger-crlf")?;
    to_crlf(&tree)?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert!(
        pin_lines(&verdict).is_empty(),
        "the committed tree in CRLF raised pin problems: {:?}",
        verdict.stderr
    );

    let tree = Tree::new("stranger-crlf-lost")?;
    let before = fs::read_to_string(tree.root.join(".github/workflows/ci.yml"))?;
    tree.edit(".github/workflows/ci.yml", lost)?;
    assert_ne!(
        before,
        fs::read_to_string(tree.root.join(".github/workflows/ci.yml"))?,
        "the edit must find the docs pin"
    );
    let lf = tree.parity()?;
    to_crlf(&tree)?;
    let crlf = tree.parity()?;
    tree.finish()?;
    let named = |verdict: &Outcome| {
        verdict.code == Some(1)
            && verdict.stderr.contains("ci.yml")
            && verdict.stderr.contains("\"docs\"")
    };
    assert!(named(&lf), "LF control: {:?} {:?}", lf.code, lf.stderr);
    assert!(
        named(&crlf),
        "the same lost pin in CRLF: {:?} {:?}",
        crlf.code,
        crlf.stderr
    );
    assert_eq!(
        pin_lines(&lf).len(),
        pin_lines(&crlf).len(),
        "CRLF changes how many pin problems the gate finds: {:?} against {:?}",
        lf.stderr,
        crlf.stderr
    );
    Ok(())
}

/// Lines that are inert YAML put under a `with:`, as `(label, lines)`.
const NOTES: [(&str, &[&str]); 6] = [
    ("a flush-left comment", &["# a note"]),
    ("a comment at the step's indent", &["      # a note"]),
    ("a comment at the key's indent", &["          # a note"]),
    (
        "a comment deeper than the keys",
        &["                # a note"],
    ),
    ("a blank line", &[""]),
    ("a flush-left comment and a blank", &["# a note", ""]),
];

/// How a correct release pin may be written: the replacement of
/// `toolchain: "<release>"`, `{r}` standing for the release.
const SPELLINGS: [(&str, &str); 8] = [
    (
        "a note, then the value on the next line",
        "toolchain: # the stable\n            \"{r}\"",
    ),
    ("a tab then a comment", "toolchain: \"{r}\"\t# stable"),
    ("single quotes", "toolchain: '{r}'"),
    ("no quotes", "toolchain: {r}"),
    ("trailing spaces", "toolchain: \"{r}\"   "),
    (
        "a comment holding quotes",
        "toolchain: \"{r}\" # a \"quoted\" note",
    ),
    (
        "a comment holding another release",
        "toolchain: \"{r}\"  # was 1.99.0",
    ),
    ("two spaces after the colon", "toolchain:  \"{r}\""),
];

#[test]
fn sim_a_correct_release_pin_is_never_refused_for_where_a_comment_sits_or_how_it_is_quoted()
-> TestResult {
    // Story: a person documents the stable pin with a note flush against the margin,
    // a merge tool re-indents a comment, an editor strips the quotes or leaves
    // trailing blanks, a note after the value uses a tab. YAML reads every one as
    // the same release. A gate that reads the next-lower indent as the end of
    // `with:` refuses the contributor's correct pin, and a gate that is refused
    // for a note teaches people to delete the notes.
    let release = release_pin()?;
    let from = format!("toolchain: \"{release}\"");
    let tree = Tree::new("stranger-spellings")?;
    let mut missed = Vec::new();
    let mut ran = 0_u32;
    replay_sweep("spellings", 2, |rng: &mut Rng, trace| {
        let mut order = SITES.to_vec();
        let turn = usize::try_from(rng.below(3))?;
        order.rotate_left(turn);
        for (file, job, _) in order {
            for (label, lines) in NOTES {
                tree.edit(file, |text| under_with(text, job, lines))?;
                let verdict = tree.parity()?;
                reset(&tree, file)?;
                trace.record(&format!("{file} {job} {label} {:?}", verdict.code));
                ran = ran.saturating_add(1);
                missed.extend(unadmitted(&format!("{file} {job} with {label}"), &verdict));
            }
            for (label, spelled) in SPELLINGS {
                let to = spelled.replace("{r}", &release);
                tree.edit(file, |text| respelled(text, job, &from, &to))?;
                let verdict = tree.parity()?;
                reset(&tree, file)?;
                trace.record(&format!("{file} {job} {label} {:?}", verdict.code));
                ran = ran.saturating_add(1);
                missed.extend(unadmitted(
                    &format!("{file} {job} pinned with {label}"),
                    &verdict,
                ));
            }
        }
        Ok(())
    })?;
    assert!(ran > 0, "the sweep ran nothing");
    tree.finish()?;
    settle(
        missed,
        "what the gate refused though the release was pinned",
    )
}

#[test]
fn sim_a_note_beside_a_pin_that_was_lost_does_not_hide_the_loss() -> TestResult {
    // Story: the pin is deleted in a merge and a stray flush-left comment and a
    // blank line stay where it was. The release job must still be refused, whatever
    // sits under its `with:`; a reader that reads past the comment into the next
    // step's `with:` finds a pin that is not this step's.
    let release = release_pin()?;
    let from = format!("toolchain: \"{release}\"");
    let tree = Tree::new("stranger-lost-with-notes")?;
    let mut missed = Vec::new();
    replay_sweep("lost-with-notes", 3, |rng: &mut Rng, trace| {
        for (file, job, short) in SITES {
            let (label, lines) = *rng.pick_named("notes", &NOTES)?;
            tree.edit(file, |text| {
                let lost = respelled(text, job, &format!("          {from}\n"), "");
                let lost = respelled(&lost, job, &format!("{from}\n"), "");
                under_with(&lost, job, lines)
            })?;
            let verdict = tree.parity()?;
            reset(&tree, file)?;
            trace.record(&format!("{file} {job} {label} {:?}", verdict.code));
            missed.extend(unrefused(
                &format!("{file} {job} lost its pin, with {label}"),
                &verdict,
                &[short, job],
            ));
        }
        Ok(())
    })?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(missed, "what the gate let through")
}

#[test]
fn sim_a_release_job_whose_pin_is_empty_resolves_the_nightly_and_is_refused() -> TestResult {
    // Story: a template engine, a `${{ }}` that expands to nothing, or a person who
    // clears the value leaves `toolchain:` empty in a job that ships. The action
    // treats an empty input as "ask rust-toolchain.toml", so the release's proof
    // builds on the nightly while the key is still there for a reader to see.
    let release = release_pin()?;
    let from = format!("toolchain: \"{release}\"");
    let empties = [
        "toolchain: \"\"",
        "toolchain: ''",
        "toolchain:",
        "toolchain: null",
        "toolchain: ~",
        "toolchain: \" \"",
        "toolchain: \"\" # the release",
    ];
    let tree = Tree::new("stranger-empty")?;
    let mut missed = Vec::new();
    for (file, job, short) in SITES {
        for empty in empties {
            tree.edit(file, |text| respelled(text, job, &from, empty))?;
            let verdict = tree.parity()?;
            reset(&tree, file)?;
            missed.extend(unrefused(
                &format!("{file} {job} with {empty:?}"),
                &verdict,
                &[short],
            ));
        }
    }
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(missed, "what the gate let through")
}

#[test]
fn sim_a_second_hosted_rust_step_in_a_release_job_may_not_resolve_the_nightly() -> TestResult {
    // Story: an agent adds "the cache warm-up" as a second hosted-rust step after the
    // release pin, with no `toolchain:` of its own. The input is optional now, so
    // the step resolves rust-toolchain.toml, runs `rustup default <nightly>` and
    // the doc build after it runs on the nightly the release was meant to be proved
    // without. A second step that pins the release again is fine.
    let release = release_pin()?;
    let stale_draw = another(&nightly(&mut Rng::new(7)))?;
    let pinned = format!("toolchain: \"{release}\"");
    let stale = format!("toolchain: \"{stale_draw}\"");
    let cases: [(&str, Vec<&str>, bool); 6] = [
        ("no with at all", vec![], false),
        ("a with that pins nothing", vec!["cache-key: warm"], false),
        (
            "an empty pin",
            vec!["toolchain: \"\"", "cache-key: warm"],
            false,
        ),
        ("another nightly", vec![stale.as_str()], false),
        (
            "the release again",
            vec![pinned.as_str(), "cache-key: warm"],
            true,
        ),
        ("a null pin", vec!["toolchain: null"], false),
    ];
    let tree = Tree::new("stranger-second-step")?;
    let mut missed = Vec::new();
    // What a person leaves between two steps: nothing, a blank line, a note flush
    // against the margin, or both. YAML reads each as the same two steps.
    let leads: [&[&str]; 4] = [&[], &[""], &["# warm the cache"], &["", "# warm the cache"]];
    for (file, job, short) in SITES {
        for lead in leads {
            for case in &cases {
                let (label, with, fine) = (case.0, &case.1, case.2);
                let before = fs::read_to_string(tree.root.join(file))?;
                tree.edit(file, |text| with_second_step(text, job, lead, with))?;
                let landed = before != fs::read_to_string(tree.root.join(file))?;
                let verdict = tree.parity()?;
                reset(&tree, file)?;
                if !landed {
                    return refuse(format!("{file} {job}: the edit found no step to follow"));
                }
                let line = format!("{file} {job} with a second step after {lead:?}, {label}");
                missed.extend(if fine {
                    unadmitted(&line, &verdict)
                } else {
                    unrefused(&line, &verdict, &[short])
                });
            }
        }
    }
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(missed, "what the gate got wrong")
}
