//! The one-source-of-the-nightly gate, over the readers it leans on: the second reader
//! of the lane table (the install step's awk), a workflow it cannot read, and a job
//! whose steps are written in the other YAML shape.
//!
//! Source: #1282 (PR #1365). Requirement proved: whatever the gate calls green, the
//! install step admits the release it names; a workflow the gate cannot read is a
//! refusal that names it, never a panic and never a pass; a release job's pin is
//! judged the same whether its steps are indented under `steps:` or flush with it.

use std::fs;

use crate::replay::refuse;
use crate::sim_toolchain_gate::Tree;
use crate::sim_toolchain_stranger::{
    SITES, indent, lines_of, release_pin, respelled, settle, unadmitted, unrefused,
    with_second_step,
};
use crate::toolchain_box::{Scratch, TestResult, pinned_body, read};

/// Ways the lane table may spell its release or its header, as `(label, from, to)`:
/// `{r}` is the release; a `from` of `"\n"` changes every line end.
const LANE_SPELLINGS: [(&str, &str, &str); 9] = [
    ("committed", "release = \"{r}\"", "release = \"{r}\""),
    ("a literal string", "release = \"{r}\"", "release = '{r}'"),
    (
        "spaces around the equals",
        "release = \"{r}\"",
        "release   =   \"{r}\"",
    ),
    ("no spaces", "release = \"{r}\"", "release=\"{r}\""),
    (
        "a note after the value",
        "release = \"{r}\"",
        "release = \"{r}\" # the stable",
    ),
    (
        "an indented key",
        "release = \"{r}\"",
        "  release = \"{r}\"",
    ),
    ("a spaced header", "[toolchain]\n", "[ toolchain ]\n"),
    (
        "a header with a note",
        "[toolchain]\n",
        "[toolchain] # the pins\n",
    ),
    ("CRLF line ends", "\n", "\r\n"),
];

#[test]
fn sim_the_gate_never_calls_green_a_release_the_install_step_cannot_read() -> TestResult {
    // Story: someone writes the release as a TOML literal string, indents the key or
    // spaces the header, all of which TOML allows. The gate's reader takes the
    // table as written and passes the tree; the install step reads the same file
    // with its own awk, finds no release, and refuses the very job the gate
    // approved, on the first run after the merge. Whatever the gate calls green,
    // the step must admit the release it names.
    let release = release_pin()?;
    let mut missed = Vec::new();
    let mut green = 0_u32;
    let body = pinned_body()?;
    for (index, &(label, from, to)) in LANE_SPELLINGS.iter().enumerate() {
        let tree = Tree::new(&format!("stranger-lanes-{index}"))?;
        let from = from.replace("{r}", &release);
        let to = to.replace("{r}", &release);
        tree.edit("scripts/gate-lanes.toml", |text| {
            if from == "\n" {
                text.replace('\n', &to)
            } else {
                text.replacen(&from, &to, 1)
            }
        })?;
        let lanes = fs::read_to_string(tree.root.join("scripts/gate-lanes.toml"))?;
        let verdict = tree.parity()?;
        tree.finish()?;
        if label == "committed" {
            missed.extend(unadmitted("the committed spelling", &verdict));
        }
        if verdict.code != Some(0) {
            continue;
        }
        green = green.saturating_add(1);
        let scratch = Scratch::new(&format!("stranger-lanes-step-{index}"))?;
        scratch.put("rust-toolchain.toml", &read("rust-toolchain.toml")?)?;
        scratch.put("scripts/gate-lanes.toml", &lanes)?;
        scratch.logging_bin("rustup", "")?;
        let ran = scratch.run(&body, &[("PIN", &release)])?;
        scratch.finish()?;
        let want_env = format!("RUSTUP_TOOLCHAIN={release}\n");
        if ran.code != Some(0) || ran.env_file != want_env {
            missed.push(format!(
                "{label}: the gate passed it, but the step asked for {release:?} got code {:?}, env {:?}, said {:?}",
                ran.code, ran.env_file, ran.stdout
            ));
        }
    }
    assert!(green > 0, "the control spelling must have passed the gate");
    settle(
        missed,
        "where the gate and the install step read two releases",
    )
}

#[test]
fn sim_a_workflow_the_gate_cannot_read_is_a_refusal_that_names_it() -> TestResult {
    // Story: a half-saved file, a Latin-1 editor or a binary pasted over a workflow
    // leaves a `.yml` that is not UTF-8, and a directory named `x.yml` or a link
    // to nowhere sits where a workflow should. The gate that panics gives the
    // contributor a backtrace, one that skips the file calls a tree it never read
    // clean. It must exit with its own refusal code and name the file.
    let tree = Tree::new("stranger-unreadable")?;
    let bad = tree.root.join(".github/workflows/zz-bad.yml");
    fs::write(&bad, b"name: zz\n\xff\xfe\xc3\x28 on: x\n")?;
    let verdict = tree.parity()?;
    fs::remove_file(&bad)?;
    let dir = tree.root.join(".github/workflows/zz-dir.yml");
    fs::create_dir_all(&dir)?;
    let as_dir = tree.parity()?;
    fs::remove_dir_all(&dir)?;
    let link = tree.root.join(".github/workflows/zz-link.yml");
    std::os::unix::fs::symlink(tree.root.join("no-such-workflow"), &link)?;
    let dangling = tree.parity()?;
    fs::remove_file(&link)?;
    let clean = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(1),
        "a workflow that is not UTF-8: {:?}",
        verdict.stderr
    );
    assert!(
        verdict.stderr.contains("zz-bad.yml"),
        "the refusal names the file: {:?}",
        verdict.stderr
    );
    for (what, outcome) in [("a directory", &as_dir), ("a dangling link", &dangling)] {
        assert!(
            matches!(outcome.code, Some(0 | 1)),
            "{what} named like a workflow ended the gate with {:?}: {:?}",
            outcome.code,
            outcome.stderr
        );
    }
    assert_eq!(
        clean.code,
        Some(0),
        "the tree with every probe gone: {}",
        clean.stderr
    );
    Ok(())
}

/// `text` with `job`'s steps written flush with their `steps:` key, which YAML
/// allows, and `trailer` put on the line after the last of them.
fn indentless(text: &str, job: &str, trailer: &str) -> String {
    let mut lines = lines_of(text);
    let header = format!("  {job}:");
    let Some(start) = lines.iter().position(|line| line.trim_end() == header) else {
        return text.to_owned();
    };
    let end = match lines
        .iter()
        .enumerate()
        .skip(start.saturating_add(1))
        .find(|&(_, line)| {
            !line.trim().is_empty() && !line.trim_start().starts_with('#') && indent(line) <= 2
        }) {
        Some((at, _)) => at,
        None => lines.len(),
    };
    let Some(steps) = lines
        .iter()
        .enumerate()
        .take(end)
        .skip(start)
        .find(|&(_, line)| indent(line) == 4 && line.trim() == "steps:")
        .map(|(at, _)| at)
    else {
        return text.to_owned();
    };
    for line in lines.iter_mut().take(end).skip(steps.saturating_add(1)) {
        if indent(line) >= 6 {
            line.drain(..2);
        }
    }
    let last = lines
        .iter()
        .enumerate()
        .take(end)
        .filter(|&(_, line)| !line.trim().is_empty())
        .map(|(at, _)| at)
        .next_back();
    if let Some(last) = last {
        lines.insert(last.saturating_add(1), trailer.to_owned());
    }
    format!("{}\n", lines.join("\n"))
}

#[test]
fn sim_a_release_job_with_its_steps_flush_with_the_steps_key_is_judged_the_same() -> TestResult {
    // Story: an editor's re-indent, or a person who learned YAML from a tutorial, writes
    // `steps:` with its `- ` items at the same column, and puts `timeout-minutes` on
    // the line after the last step. YAML reads the same job. The gate must still pass
    // the pinned one, still refuse a job whose pin was lost, and still refuse a
    // second hosted-rust step that resolves the nightly, naming the job each time.
    let release = release_pin()?;
    let tree = Tree::new("stranger-indentless")?;
    let mut missed = Vec::new();
    for (file, job, _) in SITES {
        let trailer = "    timeout-minutes: 9";
        let pin = format!("toolchain: \"{release}\"");
        for label in [
            "pinned",
            "pin lost",
            "a second step that resolves the nightly",
        ] {
            tree.edit(file, |text| match label {
                "pinned" => indentless(text, job, trailer),
                "pin lost" => indentless(
                    &respelled(text, job, &pin, "cache-shared: lost"),
                    job,
                    trailer,
                ),
                _ => indentless(&with_second_step(text, job, &[], &[]), job, trailer),
            })?;
            let landed = fs::read_to_string(tree.root.join(file))? != read(file)?;
            let verdict = tree.parity()?;
            fs::write(tree.root.join(file), read(file)?)?;
            if !landed {
                return refuse(format!("{file} {job}: the edit changed nothing"));
            }
            let line = format!("{file} {job} flush steps, {label}");
            // The step-name lanes read steps at the usual column and may refuse the
            // flush job for that; what is asked here is only what the pin check says.
            let about_pins = ["toolchain", "hosted-rust"];
            let judged = format!("job {job:?} runs a hosted-rust step whose own");
            if label == "pinned" {
                if about_pins.iter().any(|word| verdict.stderr.contains(word)) {
                    missed.push(format!(
                        "{line}: refused a correct pin: {:?}",
                        verdict.stderr
                    ));
                }
            } else {
                missed.extend(unrefused(&line, &verdict, &[judged.as_str()]));
            }
        }
    }
    let committed = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        committed.code,
        Some(0),
        "the committed tree: {}",
        committed.stderr
    );
    settle(missed, "what the gate got wrong for flush steps")
}
