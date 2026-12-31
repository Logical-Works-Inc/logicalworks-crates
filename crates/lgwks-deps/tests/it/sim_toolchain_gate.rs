//! The shipped `check-gate-parity` and `ci-local` over a copy of the tree once no
//! workflow names the nightly.
//!
//! Source: #1282 (PR #1365). The gate stopped asking a job to pin a toolchain and
//! now refuses any `toolchain:` that is not the release; the lane table is read
//! by a shared reader; `ci-local` takes the nightly from `rust-toolchain.toml`.
//! Requirement proved: the committed tree passes; the two readers of the lane
//! table count alike under every spelling of `required`; a release pin that is
//! lost, and a pin to any nightly in any spelling or workflow, never goes by; and
//! one edit of the one date leaves every reader agreeing.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::toolchain_box::{Scratch, TestResult, another, pinned_body, read, repo, resolve_body};

/// The release pin a job that ships carries: the lane table's `release`.
fn release_pin() -> Result<String, Box<dyn Error>> {
    let table = read("scripts/gate-lanes.toml")?;
    let release = table
        .lines()
        .find_map(|line| line.strip_prefix("release = "))
        .ok_or("the lane table names no release")?;
    Ok(format!("toolchain: {release}"))
}

/// The ways a lane says whether it gates a merge: the line, and `Some(gates)` when
/// the table's own documentation settles it, `None` where only the two readers
/// of the table must agree.
const REQUIRED_SPELLINGS: [(&str, Option<bool>); 10] = [
    ("required = true", Some(true)),
    ("", Some(true)),
    ("required = \"false\"", Some(true)),
    ("required = 'false'", Some(true)),
    ("required = false", Some(false)),
    ("required=false", Some(false)),
    ("required   =   false", Some(false)),
    ("required = false # a note", Some(false)),
    ("\"required\" = false", Some(false)),
    ("required = 0", None),
];

/// A copy of what the gate and the local runner read.
pub(crate) struct Tree {
    /// The copy's root.
    pub(crate) root: PathBuf,
}

/// What a shipped binary printed.
pub(crate) struct Outcome {
    /// The exit code.
    pub(crate) code: Option<i32>,
    /// Standard output.
    pub(crate) stdout: String,
    /// Standard error.
    pub(crate) stderr: String,
}

impl Tree {
    /// Copies the lane table, the cargo config, the toolchain file and `.github`.
    pub(crate) fn new(case: &str) -> Result<Self, Box<dyn Error>> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-source-tree-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        let mut found = vec![
            "scripts/gate-lanes.toml".to_owned(),
            ".cargo/config.toml".to_owned(),
            "rust-toolchain.toml".to_owned(),
        ];
        let mut dirs = vec![".github".to_owned()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(repo().join(&dir))? {
                let entry = entry?;
                let rel = format!("{dir}/{}", entry.file_name().to_string_lossy());
                if entry.file_type()?.is_dir() {
                    dirs.push(rel);
                } else {
                    found.push(rel);
                }
            }
        }
        for rel in found {
            let target = root.join(&rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, read(&rel)?)?;
        }
        Ok(Self { root })
    }

    /// Rewrites one file through `edit`.
    pub(crate) fn edit(&self, rel: &str, edit: impl FnOnce(&str) -> String) -> TestResult {
        let path = self.root.join(rel);
        let text = fs::read_to_string(&path)?;
        fs::write(path, edit(&text))?;
        Ok(())
    }

    /// The gate's verdict.
    pub(crate) fn parity(&self) -> Result<Outcome, Box<dyn Error>> {
        let output = Command::new(env!("CARGO_BIN_EXE_check-gate-parity"))
            .arg(&self.root)
            .output()?;
        Ok(Outcome {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// The lanes `ci-local` lists: how many, and how many gate a merge.
    fn listed(&self) -> Result<(usize, usize), Box<dyn Error>> {
        let output = Command::new(env!("CARGO_BIN_EXE_ci-local"))
            .arg("--root")
            .arg(&self.root)
            .arg("--list")
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(0),
            "ci-local --list: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let kinds: Vec<&str> = text
            .lines()
            .filter_map(|line| line.split_whitespace().last())
            .filter(|word| matches!(*word, "required" | "optional"))
            .collect();
        Ok((
            kinds.len(),
            kinds.iter().filter(|word| **word == "required").count(),
        ))
    }

    /// Removes the copy.
    pub(crate) fn finish(self) -> TestResult {
        fs::remove_dir_all(&self.root)?;
        Ok(())
    }
}

/// The counts the gate printed: lanes declared, lanes required.
fn gate_counts(stdout: &str) -> Option<(usize, usize)> {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("gate parity: "))?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let declared = words.get(2)?.parse().ok()?;
    let at = words.iter().position(|word| *word == "required,")?;
    let required = words.get(at.checked_sub(1)?)?.parse().ok()?;
    Some((declared, required))
}

/// The value a `key = "value"` line of `text` gives, first match.
fn quoted_value(text: &str, key: &str) -> Result<String, Box<dyn Error>> {
    let head = format!("{key} = \"");
    text.lines()
        .find_map(|line| line.strip_prefix(head.as_str()))
        .and_then(|rest| rest.split('"').next())
        .map(str::to_owned)
        .ok_or_else(|| format!("no `{key}` in the text").into())
}

/// The channel `rust-toolchain.toml` names.
fn repo_channel() -> Result<String, Box<dyn Error>> {
    quoted_value(&read("rust-toolchain.toml")?, "channel")
}

#[test]
fn the_committed_tree_passes_and_both_readers_count_the_same_lanes() -> TestResult {
    // Story: the lane table is read by the gate and by the local runner, each
    // with its own reader. The committed tree passes, and the two agree on how
    // many lanes there are and how many gate a merge.
    let tree = Tree::new("committed")?;
    let verdict = tree.parity()?;
    let listed = tree.listed()?;
    tree.finish()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the committed tree passes: {}",
        verdict.stderr
    );
    assert_eq!(
        gate_counts(&verdict.stdout),
        Some(listed),
        "gate and ci-local count alike: {:?}",
        verdict.stdout
    );
    assert!(
        verdict.stdout.contains("toolchain agree"),
        "the verdict says what agreed: {:?}",
        verdict.stdout
    );
    Ok(())
}

/// A local-only lane `index` that says `line` about whether it gates a merge.
fn lane(index: u32, line: &str) -> String {
    format!(
        "\n[[lane]]\nid = \"zz-sim-{index}\"\nsurfaces = \"local\"\ncommand = \"true\"\n{line}\n"
    )
}

#[test]
fn sim_a_lane_gates_a_merge_by_the_same_words_in_the_gate_and_the_runner() -> TestResult {
    // Story: a person adds a local-only lane and writes `required = false` with
    // no spaces, with a note after it, with the key quoted, or as the string
    // "false". Whatever the spelling, the gate and the runner agree on the count,
    // and the spellings the table settles are counted as it settles them.
    let base = Tree::new("required-base")?;
    let (base_total, base_required) = base.listed()?;
    base.finish()?;
    replay_sweep("required-spellings", 12, |rng: &mut Rng, trace| {
        let tree = Tree::new("required-spellings")?;
        let extra = rng.between(1, 6);
        let (mut sure, mut unsure) = (0_usize, 0_usize);
        let mut added = String::new();
        for index in 0..extra {
            let (line, settled) = *rng.pick_named("spellings", &REQUIRED_SPELLINGS)?;
            match settled {
                Some(true) => sure = sure.saturating_add(1),
                None => unsure = unsure.saturating_add(1),
                Some(false) => {}
            }
            added.push_str(&lane(index, line));
        }
        tree.edit("scripts/gate-lanes.toml", |text| format!("{text}{added}"))?;
        let verdict = tree.parity()?;
        let listed = tree.listed()?;
        tree.finish()?;
        let counts = gate_counts(&verdict.stdout);
        let total = base_total.saturating_add(usize::try_from(extra)?);
        let low = base_required.saturating_add(sure);
        let high = low.saturating_add(unsure);
        trace.record(&format!("{extra} {sure} {unsure} {listed:?}"));
        if verdict.code != Some(0)
            || counts != Some(listed)
            || listed.0 != total
            || listed.1 < low
            || listed.1 > high
        {
            return refuse(format!(
                "added {added:?}: gate {:?} {counts:?}, runner {listed:?}, wanted total {total} and required {low}..={high}: {}",
                verdict.code, verdict.stderr
            ));
        }
        Ok(())
    })
}

#[test]
fn a_required_line_that_is_not_toml_is_refused_by_the_gate_and_the_runner() -> TestResult {
    // Story: a person writes Python's `False`. Neither reader guesses what it means:
    // both refuse the table and name the line.
    let tree = Tree::new("required-malformed")?;
    tree.edit("scripts/gate-lanes.toml", |text| {
        format!("{text}{}", lane(0, "required = False"))
    })?;
    let table = fs::read_to_string(tree.root.join("scripts/gate-lanes.toml"))?;
    let line = table
        .lines()
        .position(|line| line == "required = False")
        .ok_or("the line was not written")?
        .saturating_add(1);
    let verdict = tree.parity()?;
    let runner = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .arg("--root")
        .arg(&tree.root)
        .arg("--list")
        .output()?;
    tree.finish()?;
    let named = format!("scripts/gate-lanes.toml: line {line}: ");
    let said = String::from_utf8_lossy(&runner.stderr);
    assert!(
        verdict.code == Some(1) && verdict.stderr.contains(&named),
        "the gate: {:?} {}",
        verdict.code,
        verdict.stderr
    );
    assert!(
        !runner.status.success() && said.contains(&named),
        "the runner: {:?} {said}",
        runner.status
    );
    Ok(())
}

/// Removes the `nth` line of `text` that contains `needle`.
fn without_nth(text: &str, needle: &str, nth: usize) -> String {
    let mut seen = 0_usize;
    let mut kept = Vec::new();
    for line in text.lines() {
        if line.contains(needle) {
            let drop = seen == nth;
            seen = seen.saturating_add(1);
            if drop {
                continue;
            }
        }
        kept.push(line);
    }
    format!("{}\n", kept.join("\n"))
}

#[test]
fn a_job_that_ships_cannot_lose_its_release_pin_without_the_gate_saying_so() -> TestResult {
    // Story: a merge conflict, or a person tidying the nightly out of ci.yml, takes
    // the release's `toolchain:` line from the package smoke, the docs gates or
    // the Pages deploy. hosted-rust now resolves an empty toolchain to the
    // nightly, so the job that proves the release builds on the nightly and goes
    // green. The gate must name the workflow.
    let committed = [
        (".github/workflows/ci.yml", "ci.yml", 0_usize),
        (".github/workflows/ci.yml", "ci.yml", 1),
        (".github/workflows/pages.yml", "pages.yml", 0),
    ];
    let pin = release_pin()?;
    let mut silent = Vec::new();
    for (index, (file, short, nth)) in committed.into_iter().enumerate() {
        let tree = Tree::new(&format!("lost-pin-{index}"))?;
        tree.edit(file, |text| without_nth(text, &pin, nth))?;
        let verdict = tree.parity()?;
        tree.finish()?;
        if verdict.code != Some(1) || !verdict.stderr.contains(short) {
            silent.push(format!(
                "{file} pin #{nth}: code {:?}, stderr {:?}",
                verdict.code, verdict.stderr
            ));
        }
    }
    assert!(
        silent.is_empty(),
        "a lost release pin went through: {silent:#?}"
    );
    Ok(())
}

/// Puts `line` above the first line of `text` that holds `anchor`, at its indent.
fn insert_above(text: &str, anchor: &str, line: &str) -> String {
    let mut out = Vec::new();
    let mut done = false;
    for have in text.lines() {
        if !done && have.contains(anchor) {
            let pad: String = have.chars().take_while(|ch| ch.is_whitespace()).collect();
            out.push(format!("{pad}{line}"));
            done = true;
        }
        out.push(have.to_owned());
    }
    format!("{}\n", out.join("\n"))
}

#[test]
fn sim_a_pin_to_any_nightly_is_refused_in_every_workflow_that_installs_rust() -> TestResult {
    // Story: an old branch, a copied snippet or a bot's rebase puts a dated nightly
    // back as a job's `toolchain:`, quoted one way or another, in the workflow
    // that builds, the one that deploys or the one that is not ci.yml at all. The
    // job would install that date beside the file's, or build on a toolchain
    // nobody bumps. The gate refuses each and names the date; the release pin is
    // still welcome.
    let current = repo_channel()?;
    let spots = [
        (".github/workflows/ci.yml", "cache-key: gate"),
        (".github/workflows/pages.yml", "cache-key: pages"),
        (".github/workflows/logical_ci.yml", "cache-key: logical-ci"),
    ];
    let pin = release_pin()?;
    let mut missed = Vec::new();
    let stale = another(&current)?;
    let spellings = [
        (format!("toolchain: \"{stale}\""), &stale),
        (format!("toolchain: '{stale}'"), &stale),
        (format!("toolchain: {stale}"), &stale),
        (
            format!("toolchain: \"{stale}\" # kept for the old image"),
            &stale,
        ),
        (format!("toolchain: \"{current}\""), &current),
    ];
    for (file, anchor) in spots {
        for entry in &spellings {
            let (spelling, name) = (&entry.0, entry.1);
            let tree = Tree::new("stale-pin")?;
            tree.edit(file, |text| insert_above(text, anchor, spelling))?;
            let verdict = tree.parity()?;
            tree.finish()?;
            if verdict.code != Some(1) || !verdict.stderr.contains(name.as_str()) {
                missed.push(format!("{file}: {spelling}: code {:?}", verdict.code));
            }
        }
        let tree = Tree::new("release-pin")?;
        tree.edit(file, |text| insert_above(text, anchor, &pin))?;
        let verdict = tree.parity()?;
        tree.finish()?;
        assert_eq!(
            verdict.code,
            Some(0),
            "{file}: the release pin was refused: {}",
            verdict.stderr
        );
    }
    assert!(
        missed.is_empty(),
        "a pin the gate let through:\n{}",
        missed.join("\n")
    );
    Ok(())
}

#[test]
fn every_toolchain_a_workflow_passes_is_the_quoted_release() -> TestResult {
    // Story: a job writes `toolchain: ${{ vars.TOOLCHAIN }}` or an unquoted date.
    // An expression that comes out empty resolves to the nightly; one that comes
    // out as a date installs a second one. Every pin in a workflow is a quoted
    // literal and it is the release.
    let lanes = read("scripts/gate-lanes.toml")?;
    let table: String = lanes
        .lines()
        .skip_while(|line| line.trim() != "[toolchain]")
        .collect::<Vec<_>>()
        .join("\n");
    let release = quoted_value(&table, "release")?;
    let mut bad = Vec::new();
    for entry in fs::read_dir(repo().join(".github/workflows"))? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "yml") {
            continue;
        }
        for (number, line) in fs::read_to_string(&path)?.lines().enumerate() {
            let Some(value) = line.trim_start().strip_prefix("toolchain:") else {
                continue;
            };
            let literal = value
                .split('#')
                .next()
                .ok_or("a line splits into at least one part")?
                .trim();
            // A reusable workflow may declare its own `toolchain` input and forward it.
            if literal.is_empty() || literal.starts_with("${{ inputs.") {
                continue;
            }
            if literal != format!("\"{release}\"") {
                bad.push(format!(
                    "{}:{}: {line}",
                    path.display(),
                    number.saturating_add(1)
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a workflow pins something but the quoted release {release}: {bad:#?}"
    );
    Ok(())
}

#[test]
fn another_nightly_is_a_different_real_day_for_every_pinned_day() -> TestResult {
    // Story: Dependabot moves the pin to the 19th, and the bump test asks for
    // another nightly; day 33 is no day, so the gate refused the bump itself.
    for day in 1..=31_u32 {
        let pinned = format!("nightly-2027-02-{day:02}");
        let moved = another(&pinned)?;
        let tail: u32 = moved.rsplit('-').next().ok_or("a dated name")?.parse()?;
        assert_ne!(moved, pinned, "day {day} must move");
        assert!((1..=28).contains(&tail), "{pinned} moved to {moved}");
    }
    Ok(())
}

#[test]
fn bumping_the_one_date_moves_every_reader_together() -> TestResult {
    // Story: the Director changes the date in rust-toolchain.toml and nothing else,
    // as the issue promises. The gate still passes, the local runner still lists
    // its lanes, the action resolves the new date, and the install step admits it,
    // removes the old one, and refuses a job still asking for the old date
    // before it touches rustup.
    let tree = Tree::new("bump")?;
    let before = repo_channel()?;
    let after = another(&before)?;
    tree.edit("rust-toolchain.toml", |text| text.replace(&before, &after))?;
    let verdict = tree.parity()?;
    let listed = tree.listed()?;
    assert_eq!(
        verdict.code,
        Some(0),
        "the gate after a bump: {}",
        verdict.stderr
    );
    assert_eq!(
        gate_counts(&verdict.stdout),
        Some(listed),
        "the counts after a bump"
    );

    let scratch = Scratch::new("bump")?;
    scratch.put(
        "rust-toolchain.toml",
        &fs::read_to_string(tree.root.join("rust-toolchain.toml"))?,
    )?;
    scratch.put(
        "scripts/gate-lanes.toml",
        &fs::read_to_string(tree.root.join("scripts/gate-lanes.toml"))?,
    )?;
    scratch.put(
        "installed",
        &format!("{before}-x86_64-unknown-linux-gnu\n{after}-x86_64-unknown-linux-gnu\n"),
    )?;
    scratch.logging_bin(
        "rustup",
        "if [ \"$1\" = toolchain ] && [ \"$2\" = list ]; then cat installed; fi\n",
    )?;
    let resolved = scratch.run(&resolve_body()?, &[("WARM", ""), ("ASKED", "")])?;
    assert_eq!(
        resolved.output,
        format!("toolchain={after}\n"),
        "the action resolves the new date"
    );
    let installed = scratch.run(&pinned_body()?, &[("PIN", &after)])?;
    assert_eq!(
        installed.code,
        Some(0),
        "the new date installs: {}",
        installed.stdout
    );
    assert_eq!(
        installed.uninstalled(),
        vec![format!("{before}-x86_64-unknown-linux-gnu")],
        "the old date is removed and the new one kept"
    );
    let stale = scratch.run(&pinned_body()?, &[("PIN", &before)])?;
    assert_eq!(
        stale.code,
        Some(1),
        "a job still asking for the old date is refused"
    );
    assert!(
        stale.verbs("rustup").is_empty(),
        "and rustup is not touched: {:?}",
        stale.calls
    );
    scratch.finish()?;
    tree.finish()
}
