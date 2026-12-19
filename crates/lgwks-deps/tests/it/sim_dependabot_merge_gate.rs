//! The gate's own binary, driven over a copy of the repository with the Dependabot merge
//! workflow and the CI gate steps broken one way at a time.
//!
//! Source: `check-gate-parity` now reads `.github/workflows/dependabot-merge.yml` for the two
//! workflow rules (no self-hosted runner, no foreign reusable workflow), and refuses a gate
//! step that ends in any spelling of `true`. The merge workflow holds a secret that can
//! enqueue a merge on a public repository, so the runner rule is the one place a hostile or
//! careless edit is caught before it runs; each test here is a way to edit the file that a
//! line-by-line reader might miss, run through the binary a person runs.
//!
//! The copy is the whole `.github` tree plus the two files the binary reads beside it, so a
//! workflow the binary learns to read later is never missing from the copy.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};
use crate::sim_dependabot_merge::{FILE, swapped};
use crate::workflow_text::Verdict;

/// The CI workflow whose gate steps the neuter rule reads.
const CI: &str = ".github/workflows/ci.yml";

/// The files of the repository the binary may read, by path from the root.
type Tree = BTreeMap<String, Vec<u8>>;

/// What the binary said.
struct Said {
    /// Its exit code.
    code: Option<i32>,
    /// What it printed.
    stdout: String,
    /// What it wrote to the error stream.
    stderr: String,
}

/// The whole `.github` tree, the lane table, the cargo config and the toolchain file.
fn tree() -> Result<Tree, Failure> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let mut found = Tree::new();
    for rel in [
        "scripts/gate-lanes.toml",
        ".cargo/config.toml",
        "rust-toolchain.toml",
    ] {
        found.insert(rel.to_owned(), fs::read(root.join(rel))?);
    }
    let mut dirs = vec![".github".to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let rel = format!("{dir}/{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                dirs.push(rel);
            } else {
                found.insert(rel, fs::read(entry.path())?);
            }
        }
    }
    Ok(found)
}

/// One file of the tree as text.
fn text_of(files: &Tree, rel: &str) -> Result<String, Failure> {
    match files.get(rel) {
        Some(bytes) => Ok(String::from_utf8(bytes.clone())?),
        None => refuse(format!("{rel} is not in the copy")),
    }
}

/// Write `files` under a fresh directory and run the binary over it.
fn judge(files: &Tree, label: &str) -> Result<Said, Failure> {
    let scratch = Scratch::new(label)?;
    for (rel, bytes) in files {
        let target = scratch.path().join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, bytes)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_check-gate-parity"))
        .arg(scratch.path())
        .output()?;
    Ok(Said {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// A copy of the tree with `rel` replaced by `text`.
fn with(files: &Tree, rel: &str, text: &str) -> Tree {
    let mut copy = files.clone();
    copy.insert(rel.to_owned(), text.as_bytes().to_vec());
    copy
}

/// The 1-based row of the first row of `text` that starts with `prefix` once indented.
fn row_of(text: &str, prefix: &str) -> Result<usize, Failure> {
    match text
        .lines()
        .position(|row| row.trim_start().starts_with(prefix))
    {
        Some(index) => Ok(index.saturating_add(1)),
        None => refuse(format!("no row starts with `{prefix}`")),
    }
}

/// Refuse with every spelling that got past, or pass when none did.
fn none_missed(missed: &[String], total: usize) -> Verdict {
    if missed.is_empty() {
        Ok(())
    } else {
        refuse(format!(
            "{} of {total} spellings got past the gate: {missed:#?}",
            missed.len()
        ))
    }
}

#[test]
fn sim_the_committed_tree_passes_and_a_vanished_merge_workflow_fails_closed() -> Verdict {
    // Somebody renames the merge workflow in one commit and forgets that the gate reads it by
    // path: the binary must stop with a failure that names the file, never pass over a tree
    // whose merge workflow it did not read.
    let files = tree()?;
    let good = judge(&files, "gate-merge-good")?;
    if good.code != Some(0) || !good.stdout.starts_with("gate parity:") || !good.stderr.is_empty() {
        return refuse(format!(
            "the committed tree: {:?} {} {}",
            good.code, good.stdout, good.stderr
        ));
    }
    let mut gone = files;
    gone.remove(FILE);
    let said = judge(&gone, "gate-merge-gone")?;
    if said.code != Some(1)
        || !said.stdout.is_empty()
        || !said.stderr.contains("dependabot-merge.yml")
    {
        return refuse(format!(
            "the file is gone: {:?} {} {}",
            said.code, said.stdout, said.stderr
        ));
    }
    Ok(())
}

/// Ways to name a runner that is not hosted, as the rows that replace the committed `runs-on`.
const UNHOSTED: [(&str, &str); 8] = [
    ("a scalar", "runs-on: self-hosted"),
    ("a flow list", "runs-on: [self-hosted, linux]"),
    (
        "a list that ends in it",
        "runs-on: [ubuntu-24.04-arm, self-hosted]",
    ),
    ("a quoted label", "runs-on: \"self-hosted\""),
    (
        "a block list",
        "runs-on:\n      - self-hosted\n      - linux",
    ),
    ("a labels key", "runs-on:\n      labels: [self-hosted]"),
    (
        "a block list under labels",
        "runs-on:\n      labels:\n        - self-hosted",
    ),
    ("capital letters", "runs-on: Self-Hosted"),
];

#[test]
fn sim_the_merge_workflow_is_refused_on_every_spelling_of_a_self_hosted_runner() -> Verdict {
    // An agent "makes the run faster" by pointing the merge job at the office's self-hosted box:
    // a public repository's pull request text then runs next to the merge secret on a machine
    // the Director never rebuilds. Block lists, `labels:` keys and capital letters are all valid
    // YAML for the same thing, and the gate must refuse each, naming the file.
    let files = tree()?;
    let text = text_of(&files, FILE)?;
    let at = row_of(&text, "runs-on:")?;
    let hosted = swapped(&text, "runs-on: ubuntu-24.04-arm", "runs-on: ubuntu-24.04")?;
    let said = judge(&with(&files, FILE, &hosted), "gate-merge-hosted")?;
    if said.code != Some(0) || !said.stderr.is_empty() {
        return refuse(format!(
            "a hosted runner is refused: {:?} {}",
            said.code, said.stderr
        ));
    }
    let mut missed = Vec::new();
    for (story, row) in UNHOSTED {
        let edited = swapped(&text, "runs-on: ubuntu-24.04-arm", row)?;
        let said = judge(&with(&files, FILE, &edited), "gate-merge-runner")?;
        let first = row.lines().next() == Some(row);
        let named = said.stderr.contains(&format!("dependabot-merge.yml:{at}"));
        let held = said.code == Some(1)
            && said.stdout.is_empty()
            && said.stderr.contains("dependabot-merge.yml");
        if !held || (first && !named) {
            missed.push(format!(
                "{story} ({row:?}): exit {:?}, said {:?}",
                said.code, said.stderr
            ));
        }
    }
    none_missed(&missed, UNHOSTED.len())
}

#[test]
fn sim_the_merge_workflow_may_not_call_another_repositorys_reusable_workflow() -> Verdict {
    // A "shared" merge workflow in a sibling repository is called with `secrets: inherit`: a
    // public repository cannot reach it and the run dies in 0 s with no verdict (ADR 0029); the
    // gate must name the row. This repository's own `./` call is allowed.
    let files = tree()?;
    let text = text_of(&files, FILE)?;
    let jobs = row_of(&text, "enqueue:")?;
    let foreign = [
        "    uses: acme/shared/.github/workflows/merge.yml@main",
        "    uses: \"acme/shared/.github/workflows/merge.yml@v1\"",
        "    uses: acme/shared/.github/workflows/merge.yml@0123456789012345678901234567890123456789",
    ];
    for row in foreign {
        let edited = swapped(&text, "  enqueue:\n", &format!("  enqueue:\n{row}\n"))?;
        let said = judge(&with(&files, FILE, &edited), "gate-merge-foreign")?;
        let named = format!("dependabot-merge.yml:{}", jobs.saturating_add(1));
        if said.code != Some(1) || !said.stdout.is_empty() || !said.stderr.contains(&named) {
            return refuse(format!(
                "{row}: exit {:?}, said {:?}, wanted `{named}`",
                said.code, said.stderr
            ));
        }
    }
    let own = swapped(
        &text,
        "  enqueue:\n",
        "  enqueue:\n    uses: ./.github/workflows/ci.yml\n",
    )?;
    let said = judge(&with(&files, FILE, &own), "gate-merge-own")?;
    if said.code != Some(0) || !said.stderr.is_empty() {
        return refuse(format!(
            "a `./` call is this repository's own: exit {:?}, said {:?}",
            said.code, said.stderr
        ));
    }
    Ok(())
}

/// Spellings that end a gate step in a command that always succeeds.
const SUCCESSES: [(&str, &str); 15] = [
    ("the bare word", "|| true"),
    ("a colon", "|| :"),
    ("exit zero", "|| exit 0"),
    ("an absolute path", "|| /usr/bin/true"),
    ("a deep path", "|| /opt/x/bin/true"),
    ("a relative path", "|| ./true"),
    ("a path to the colon", "|| /bin/:"),
    ("a group", "|| { true; }"),
    ("a subshell", "|| (true)"),
    ("a quoted word", "|| 'true'"),
    ("a double-quoted word", "|| \"true\""),
    ("the builtin keyword", "|| builtin true"),
    ("command", "|| command true"),
    ("env", "|| /usr/bin/env true"),
    ("a path with an argument", "|| /bin/true --help"),
];

#[test]
fn sim_no_spelling_of_true_after_a_gate_step_gets_past_the_gate() -> Verdict {
    // An agent makes a flaky format check "stable": `cargo fmt --check || /usr/bin/true`, or
    // `|| command true`, `|| 'true'`: each spelling swallows the failure a lane exists to
    // report. The gate must refuse every one and name the step; a command that can fail stays.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let step = "cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check\n";
    let named = |said: &Said| {
        said.stderr.contains("Check formatting") && said.stderr.contains("cannot fail")
    };
    let mut missed = Vec::new();
    for (story, tail) in SUCCESSES {
        let edited = swapped(&text, step, &step.replace('\n', &format!(" {tail}\n")))?;
        let said = judge(&with(&files, CI, &edited), "gate-neuter")?;
        if said.code != Some(1) || !named(&said) {
            missed.push(format!(
                "{story} ({tail}): exit {:?}, said {:?}",
                said.code, said.stderr
            ));
        }
    }
    let real = swapped(&text, step, &step.replace('\n', " || exit 1\n"))?;
    let said = judge(&with(&files, CI, &real), "gate-neuter-real")?;
    if named(&said) {
        missed.push(format!(
            "a command that can fail was called neutered: {:?}",
            said.stderr
        ));
    }
    none_missed(&missed, SUCCESSES.len().saturating_add(1))
}
