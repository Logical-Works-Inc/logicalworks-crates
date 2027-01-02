//! The Rust bump on its worst day: a write that fails midway, a version spelt
//! strangely, a merge request GitHub drops, and a pin in a place nobody listed.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::sim_toolchain_gate::Tree;
use crate::toolchain_box::{Scratch, TestResult, read, repo};

/// A tree's files by relative path.
type Files = BTreeMap<String, Vec<u8>>;

/// The release the committed lane table names, and the next minor.
fn releases() -> Result<(String, String), Box<dyn Error>> {
    let table = read("scripts/gate-lanes.toml")?;
    let old = table
        .lines()
        .find_map(|line| line.strip_prefix("release = \"")?.strip_suffix('"'))
        .ok_or("the lane table names no release")?;
    let (major, rest) = old.split_once('.').ok_or("no major")?;
    let (minor, _) = rest.split_once('.').ok_or("no minor")?;
    let next = minor.parse::<u32>()?.saturating_add(1);
    Ok((old.to_owned(), format!("{major}.{next}.0")))
}

/// The paths git tracks in this repository.
fn tracked() -> Result<Vec<String>, Box<dyn Error>> {
    let listed = Command::new("git")
        .arg("-C")
        .arg(repo())
        .args(["ls-files", "-z"])
        .output()?;
    assert!(listed.status.success(), "git ls-files failed");
    Ok(String::from_utf8(listed.stdout)?
        .split_terminator('\0')
        .map(str::to_owned)
        .collect())
}

/// Whether a tracked file is a record or a test, which may name any release.
fn is_history(rel: &str) -> bool {
    rel.starts_with("evidence/") || rel.contains("/tests/") || rel == "Cargo.lock"
}

/// A copy of every file a bump or a person would call a pin of `old`.
fn pinned_tree(case: &str, old: &str) -> Result<(Tree, Vec<String>), Box<dyn Error>> {
    let tree = Tree::new(case)?;
    let mut pins = Vec::new();
    for rel in tracked()? {
        if is_history(&rel) {
            continue;
        }
        let Ok(text) = fs::read_to_string(repo().join(&rel)) else {
            continue;
        };
        if text.contains(old) {
            let target = tree.root.join(&rel);
            fs::create_dir_all(target.parent().ok_or("a file has a directory")?)?;
            fs::write(target, text)?;
            pins.push(rel);
        }
    }
    Ok((tree, pins))
}

fn files(root: &Path) -> Result<Files, Box<dyn Error>> {
    let mut dirs = vec![root.to_path_buf()];
    let mut found = Files::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let rel = path.strip_prefix(root)?.display().to_string();
                found.insert(rel, fs::read(&path)?);
            }
        }
    }
    Ok(found)
}

/// The exit code of a bump of the tree at `root` to `version`.
fn bump(root: &Path, version: &str) -> Result<Option<i32>, Box<dyn Error>> {
    let digest = format!("sha256:{}", "a".repeat(64));
    let output = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .arg("--root")
        .arg(root)
        .args(["--bump-rust", version, &digest])
        .output()?;
    Ok(output.status.code())
}

/// The paths whose bytes differ between two trees.
fn differing<'a>(left: &'a Files, right: &'a Files) -> Vec<&'a String> {
    left.keys()
        .chain(right.keys().filter(|key| !left.contains_key(*key)))
        .filter(|key| left.get(*key) != right.get(*key))
        .collect()
}

#[test]
fn sim_a_bump_cut_short_is_finished_by_running_it_again() -> TestResult {
    // The disk fills (or the agent is killed) at one file halfway through. The agent
    // does what agents do and runs the same command again, which must not answer
    // "0 files moved, exit 0" over a tree that is half on each Rust.
    let (old, new) = releases()?;
    let (clean, _) = pinned_tree("cut-clean", &old)?;
    assert_eq!(bump(&clean.root, &new)?, Some(0));
    let wanted = files(&clean.root)?;
    clean.finish()?;

    let mut unfinished = Vec::new();
    for (index, blocked) in [
        "docs/workflow/ci-layout.md",
        ".github/ci-image/Dockerfile",
        "crates/lgwks-std/Cargo.toml",
        ".github/actions/lgwks-gate/action.yml",
        ".github/workflows/pages.yml",
    ]
    .iter()
    .enumerate()
    {
        let (tree, _) = pinned_tree(&format!("cut-{index}"), &old)?;
        // A directory where the replace puts its scratch file: that write fails.
        let jam = tree.root.join(format!("{blocked}.lgwks-scratch"));
        fs::create_dir(&jam)?;
        let first = bump(&tree.root, &new)?;
        assert_eq!(first, Some(2), "{blocked}: the failed write was not told");
        fs::remove_dir(&jam)?;
        let again = bump(&tree.root, &new)?;
        let after = files(&tree.root)?;
        let left = differing(&after, &wanted);
        if again != Some(0) || !left.is_empty() {
            unfinished.push(format!(
                "{blocked}: retry exit {again:?}, {} files still wrong, e.g. {:?}",
                left.len(),
                left.first()
            ));
        }
        tree.finish()?;
    }
    assert!(unfinished.is_empty(), "{unfinished:#?}");
    Ok(())
}

#[test]
fn sim_a_version_spelt_strangely_writes_nothing() -> TestResult {
    // `+1.102.0` pasted from a diff, or `01.102.0`: a number parser says yes, Cargo
    // says no, and every manifest in the tree would stop parsing.
    let (old, new) = releases()?;
    let (major, rest) = new.split_once('.').ok_or("no major")?;
    let (minor, patch) = rest.split_once('.').ok_or("no patch")?;
    let (tree, _) = pinned_tree("spelt", &old)?;
    let before = files(&tree.root)?;
    let mut taken = Vec::new();
    for strange in [
        format!("+{new}"),
        format!("{major}.+{minor}.{patch}"),
        format!("{major}.{minor}.+{patch}"),
        format!("0{new}"),
        format!("{major}.0{minor}.{patch}"),
        format!("{major}.{minor}.0{patch}"),
        format!("{new}\n"),
        format!("{new}\u{200b}"),
    ] {
        let code = bump(&tree.root, &strange)?;
        let now = files(&tree.root)?;
        if code != Some(2) || now != before {
            let wrote = differing(&now, &before).len();
            taken.push(format!("{strange:?}: exit {code:?}, {wrote} files written"));
            for (rel, bytes) in &before {
                fs::write(tree.root.join(rel), bytes)?;
            }
        }
    }
    assert!(taken.is_empty(), "{taken:#?}");
    tree.finish()
}

#[test]
fn sim_every_tracked_pin_moves_wherever_someone_put_it() -> TestResult {
    // The next person writes the release into a file the bumper never opens. The
    // daily job then opens a pull request that moves only part of the tree.
    let (old, new) = releases()?;
    let (tree, pins) = pinned_tree("census", &old)?;
    assert_eq!(bump(&tree.root, &new)?, Some(0));
    let mut left = Vec::new();
    for rel in &pins {
        if fs::read_to_string(tree.root.join(rel))?.contains(&old) {
            left.push(rel);
        }
    }
    assert!(!pins.is_empty() && left.is_empty(), "on {old}: {left:?}");
    tree.finish()
}

#[test]
fn sim_a_merge_request_github_dropped_is_not_forgotten_the_next_day() -> TestResult {
    // The pull request opens, then `gh pr merge` meets a 502. Tomorrow's run sees the
    // pull request and must queue it or stay red, never report all is well.
    let scratch = Scratch::new("rust-release-dropped")?;
    scratch.logging_bin(
        "gh",
        "case \"$1 $2\" in\n'pr list') for filter; do :; done; jq -r \"$filter\" pulls.json ;;\n'pr create') cp dropped.json pulls.json; echo https://github.test/pull/7 ;;\n'pr merge') [ -e up ] || exit 1 ;;\nesac\n",
    )?;
    let pull = |cross: bool, state: &str, auto: &str| {
        format!(r#"[{{"isCrossRepository":{cross},"state":"{state}","autoMergeRequest":{auto}}}]"#)
    };
    // A fork holds a pull request of the same name; ours opens and is then dropped.
    scratch.put("pulls.json", &pull(true, "OPEN", "null"))?;
    scratch.put("dropped.json", &pull(false, "OPEN", "null"))?;
    scratch.logging_bin(
        "git",
        "case \"$1\" in\nrev-parse) echo 0123456789abcdef0123456789abcdef01234567 ;;\nesac\n",
    )?;
    let step = step_body(
        &read(".github/workflows/rust-release.yml")?,
        "Open the pull request and queue it",
    )?;
    let env = [("GH_TOKEN", "token"), ("VERSION", "1.102.0")];
    let first = scratch.run(&step, &env)?;
    assert_eq!(first.code, Some(1), "{}", first.stderr);
    scratch.put("up", "")?;
    let second = scratch.run(&step, &env)?;
    let asked = second.with_head("gh", &["pr", "merge"]).len();
    assert!(
        asked == 1 || second.code != Some(0),
        "the next day exits {:?} and asks for no merge: {}{}",
        second.code,
        second.stdout,
        second.stderr
    );
    for settled in [pull(false, "OPEN", "{}"), pull(false, "MERGED", "null")] {
        scratch.put("pulls.json", &settled)?;
        let ran = scratch.run(&step, &env)?;
        assert_eq!(ran.code, Some(0), "{settled}: {}", ran.stderr);
        assert!(
            ran.with_head("gh", &["pr", "merge"]).is_empty(),
            "{settled}"
        );
    }
    scratch.finish()
}
