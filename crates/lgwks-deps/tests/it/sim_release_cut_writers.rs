//! Two writers over one tree: the lock file holds the second out, and a file the
//! first one changed under the second is refused before the second writes any
//! file, so a refusal never leaves a half-cut tree.

use std::error::Error;
use std::fs;
use std::path::Path;

use lgwks_deps::release_pins::{CutError, Site, write_tree};

use super::sim_release_cut::on_disk;
use super::sim_release_cut_edges::mini_cut;
use crate::lock_fixture::Scratch;
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// A test that met a result it did not expect, as the error it fails with.
fn unexpected<T>(what: String) -> Result<T, Box<dyn Error>> {
    Err(what.into())
}

/// The labels of the sites the cut changes, in tree order.
fn changed_labels(before: &[Site], after: &[Site]) -> Vec<String> {
    before
        .iter()
        .zip(after)
        .filter(|pair| pair.0.text() != pair.1.text())
        .map(|pair| pair.1.label().to_owned())
        .collect()
}

/// Another writer's edit of `label` under `root`: its text with a line added.
fn other_writer_edits(root: &Path, label: &str) -> TestResult {
    let path = root.join(label);
    let text = fs::read_to_string(&path)?;
    fs::write(path, format!("{text}# another writer\n"))?;
    Ok(())
}

/// `write_tree` refuses as `Changed` at `label` and the disk at `root` is as it
/// was before the call.
fn refused_changed(root: &Path, before: &[Site], after: &[Site], label: &str) -> TestResult {
    let held = on_disk(root)?;
    let refused = write_tree(root, before, after);
    match refused {
        Err(CutError::Changed { label: named }) if named == label => {}
        other => return unexpected(format!("{label}: {other:?}")),
    }
    assert_eq!(
        on_disk(root)?,
        held,
        "{label}: nothing of the cut is written"
    );
    Ok(())
}

/// Another writer changes any one of the files the cut writes, the first, a
/// middle one or the last, and the cut writes none of them: the files before the
/// changed one are not replaced either.
#[test]
fn sim_release_cut_a_changed_file_leaves_every_file_unwritten() -> TestResult {
    let scratch = Scratch::new("release-cut-changed-any")?;
    let (before, after) = mini_cut(&scratch.path().join("probe"))?;
    let labels = changed_labels(&before, &after);
    assert!(labels.len() >= 3, "the mini cut moves {labels:?}");
    for label in &labels {
        let root = scratch
            .path()
            .join(format!("repo-{}", label.replace('/', "-")));
        let (before, after) = mini_cut(&root)?;
        other_writer_edits(&root, label)?;
        refused_changed(&root, &before, &after, label)?;
    }
    Ok(())
}

/// One seeded round: another writer edits a drawn non-empty subset of the files
/// the cut writes; the cut is refused at the first of them in tree order and
/// writes nothing. Returns the round's trace hash.
fn one_round(seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    let scratch = Scratch::new("release-cut-changed-seeded")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let labels = changed_labels(&before, &after);
    let keep = usize::try_from(rng.below(u32::try_from(labels.len())?))?;
    let mut edited = Vec::new();
    for (at, label) in labels.iter().enumerate() {
        if at == keep || rng.below(2) == 0 {
            other_writer_edits(&root, label)?;
            edited.push(label.as_str());
        }
    }
    let first = match edited.first() {
        Some(first) => *first,
        None => return unexpected(format!("seed {seed}: no file was edited")),
    };
    trace.record(&format!("{edited:?}"));
    refused_changed(&root, &before, &after, first)?;
    Ok(trace.hash())
}

/// The seeded rounds over 128 seeds, each replayed to the same trace.
#[test]
fn sim_release_cut_a_drawn_set_of_changed_files_writes_nothing() -> TestResult {
    super::sim_release_cut::replays(one_round)
}

/// A tree whose lock file another writer holds is refused as `Locked` and nothing
/// is written; once the lock is released the same write goes through.
#[test]
fn sim_release_cut_write_tree_refuses_while_another_writer_holds_the_lock() -> TestResult {
    let scratch = Scratch::new("release-cut-locked")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let other = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".release-pins.lock"))?;
    other.try_lock()?;
    let held = on_disk(&root)?;
    let refused = write_tree(&root, &before, &after);
    assert!(
        matches!(&refused, Err(CutError::Locked { path }) if path.ends_with(".release-pins.lock")),
        "{refused:?}"
    );
    assert_eq!(on_disk(&root)?, held, "a locked tree is not written");
    drop(other);
    let written = write_tree(&root, &before, &after)?;
    assert!(!written.is_empty(), "the lock is released with its holder");
    Ok(())
}

/// A refusal leaves the plan runnable: once the tree is read again, the same cut
/// goes through and writes each changed file once.
#[test]
fn sim_release_cut_a_refused_cut_runs_again_over_the_tree_as_it_is() -> TestResult {
    let scratch = Scratch::new("release-cut-again")?;
    let root = scratch.path().join("repo");
    let (before, after) = mini_cut(&root)?;
    let labels = changed_labels(&before, &after);
    let Some(last) = labels.last() else {
        return unexpected("the mini cut moves no file".to_owned());
    };
    other_writer_edits(&root, last)?;
    refused_changed(&root, &before, &after, last)?;
    let again = lgwks_deps::release_pins::read_tree(&root)?;
    let plan = [
        ("lgwks_runtime".to_owned(), "13.1.0".to_owned()),
        ("lgwks_std".to_owned(), "8.1.0".to_owned()),
    ];
    let next = lgwks_deps::release_pins::cut(&again, &plan)?;
    let written = write_tree(&root, &again, &next)?;
    assert_eq!(written, labels, "every changed file is written, once");
    Ok(())
}
