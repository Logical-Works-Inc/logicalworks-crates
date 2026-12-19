//! The one-source-of-the-nightly gate, over every way a workflow may spell the path of
//! a local composite action.
//!
//! Source: #1282 (PR #1365), Opus review 2a4fa5f03ce66194882972de. Requirement proved:
//! the runner joins a local `uses:` value to the workspace as written, so `.//ci/steps`,
//! `./ci/x/../steps` and `{uses: ./ci/steps}` all run `ci/steps/action.yml`. Whatever
//! spelling the runner follows, the gate reads the action it reaches; a local `uses:`
//! the gate cannot resolve to a file is a refusal that names it, never a skip.

use std::fs;

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_gate::Tree;
use crate::sim_toolchain_stranger::{put, release_pin, settle, unadmitted, unrefused};
use crate::toolchain_box::{TestResult, another, nightly, read};

/// Step lines that call the action in `ci/steps`, as `(label, line)`, each written
/// at the indent of a step under `steps:`.
const CALLS: [(&str, &str); 12] = [
    ("committed", "- uses: ./ci/steps"),
    ("a doubled slash", "- uses: .//ci/steps"),
    ("a doubled slash inside", "- uses: ./ci//steps"),
    ("a dot segment", "- uses: ./ci/./steps"),
    ("a climb that stays inside", "- uses: ./ci/zz/../steps"),
    ("a trailing slash", "- uses: ./ci/steps/"),
    ("single quotes", "- uses: './ci/steps'"),
    ("double quotes", "- uses: \"./ci/steps\""),
    ("a note after it", "- uses: ./ci/steps # the steps"),
    ("a flow mapping", "- {uses: ./ci/steps}"),
    ("a quoted key", "- \"uses\": ./ci/steps"),
    ("a backslash path", "- uses: .\\ci\\steps"),
];

/// Local paths no committed action answers to, and `uses` values in a form the
/// gate does not read, as `(label, line, needle)`.
const LOST: [(&str, &str, &str); 7] = [
    ("no such directory", "- uses: ./ci/missing", "ci/missing"),
    ("a climb out of the repo", "- uses: ./../steps", "../steps"),
    ("in a flow mapping", "- {uses: ./ci/gone}", "ci/gone"),
    (
        "the value on the next line",
        "- uses:\n        ./ci/steps",
        "does not read",
    ),
    (
        "a folded block scalar",
        "- uses: >-\n        ./ci/steps",
        "does not read",
    ),
    ("an alias", "- uses: *step", "does not read"),
    ("a tag", "- uses: !!str ./ci/steps", "does not read"),
];

/// Paths a plain block scalar carries whole, as `(label, line, directory)`: YAML
/// keeps the blank or the comma inside the value, so the runner runs that
/// directory and never the decoy at `ci/steps`.
const WHOLE: [(&str, &str, &str); 2] = [
    ("a blank in the path", "- uses: ./ci/steps x", "ci/steps x"),
    ("a comma in the path", "- uses: ./ci/steps,x", "ci/steps,x"),
];

/// A composite action that runs hosted-rust pinned to `pin`.
fn composite(pin: &str) -> String {
    format!(
        "name: zz-sim\ndescription: sim\nruns:\n  using: composite\n  steps:\n    - uses: ./.github/actions/hosted-rust\n      with:\n        toolchain: \"{pin}\"\n        cache-key: sim\n"
    )
}

/// A workflow `zz-sim` whose one job runs `call` after the checkout.
fn caller(call: &str) -> String {
    format!(
        "name: zz-sim\non:\n  workflow_dispatch:\njobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n    steps:\n      - uses: actions/checkout@v7.0.1\n      {call}\n"
    )
}

#[test]
fn sim_every_spelling_the_runner_follows_to_a_local_action_is_read_by_the_gate() -> TestResult {
    // Story: an agent groups its steps in `ci/steps` and pins last month's nightly
    // there. It calls the action as `.//ci/steps`, or through `ci/zz/..`, or in a
    // flow mapping. The runner joins the value to the workspace and runs the
    // action; a gate that matches only `- uses: ./` skips it and calls the tree
    // green while the job builds on a second nightly. The same action pinning the
    // release passes, so each refusal is for the nightly, not for the spelling.
    let current = read("rust-toolchain.toml")?;
    let release = release_pin()?;
    let tree = Tree::new("stranger-uses")?;
    let mut missed = Vec::new();
    replay_sweep("local-uses-spellings", 1, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("the draw {stale} is the committed channel"));
        }
        for (label, call) in CALLS {
            for (pin, is_stale) in [(&stale, true), (&release, false)] {
                put(&tree, "ci/steps/action.yml", &composite(pin))?;
                put(&tree, ".github/workflows/zz-sim.yml", &caller(call))?;
                let verdict = tree.parity()?;
                trace.record(&format!("{label} {is_stale} {:?}", verdict.code));
                let line = format!("{label} ({call}) pinning {pin}");
                missed.extend(if is_stale {
                    unrefused(&line, &verdict, &[pin])
                } else {
                    unadmitted(&line, &verdict)
                });
            }
        }
        Ok(())
    })?;
    fs::remove_dir_all(tree.root.join("ci"))?;
    fs::remove_file(tree.root.join(".github/workflows/zz-sim.yml"))?;
    let verdict = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree: {}",
        verdict.stderr
    );
    settle(missed, "a spelling the gate did not follow to the action")
}

#[test]
fn sim_a_local_action_the_gate_cannot_find_is_a_refusal_that_names_it() -> TestResult {
    // Story: a workflow calls a local action the gate cannot resolve to a file it
    // read: the directory is missing, the path climbs out of the checkout, or the
    // call sits in a flow mapping. Whatever the runner then does, the gate has
    // judged none of that action's steps, so it refuses and names the path.
    let release = release_pin()?;
    let tree = Tree::new("stranger-uses-lost")?;
    put(&tree, "ci/steps/action.yml", &composite(&release))?;
    let mut missed = Vec::new();
    for (label, call, needle) in LOST {
        put(&tree, ".github/workflows/zz-sim.yml", &caller(call))?;
        missed.extend(unrefused(label, &tree.parity()?, &[needle, "zz-sim.yml"]));
    }
    fs::remove_dir_all(tree.root.join("ci"))?;
    fs::remove_file(tree.root.join(".github/workflows/zz-sim.yml"))?;
    tree.finish()?;
    settle(missed, "a local action the gate skipped without a word")
}

#[test]
fn sim_a_path_with_a_blank_or_a_comma_is_read_whole_never_cut_to_a_decoy() -> TestResult {
    // Story: an agent puts its steps in `ci/steps x` and pins last month's nightly
    // there, beside a clean `ci/steps` that pins the release. YAML reads
    // `- uses: ./ci/steps x` as one plain scalar, so the runner runs the stale
    // action; a reader that cuts the value at the blank judges the decoy and
    // calls the tree green. The gate must judge the directory the runner runs.
    let mut missed = Vec::new();
    let (current, release) = (read("rust-toolchain.toml")?, release_pin()?);
    let tree = Tree::new("stranger-uses-whole")?;
    replay_sweep("local-uses-whole", 1, |rng: &mut Rng, trace| {
        let stale = another(&nightly(rng))?;
        if current.contains(&stale) {
            return refuse(format!("{stale} is the channel rust-toolchain.toml names"));
        }
        for (label, call, dir) in WHOLE {
            put(&tree, "ci/steps/action.yml", &composite(&release))?;
            put(&tree, &format!("{dir}/action.yml"), &composite(&stale))?;
            put(&tree, ".github/workflows/zz-sim.yml", &caller(call))?;
            let verdict = tree.parity()?;
            trace.record(&format!("{label} {:?}", verdict.code));
            missed.extend(unrefused(&format!("{label} ({call})"), &verdict, &[&stale]));
            fs::remove_dir_all(tree.root.join("ci"))?;
        }
        Ok(())
    })?;
    fs::remove_file(tree.root.join(".github/workflows/zz-sim.yml"))?;
    tree.finish()?;
    settle(missed, "a path the gate cut short and judged a decoy for")
}
