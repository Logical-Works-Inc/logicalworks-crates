//! Artifact names between CI jobs, held under the edits that break them silently.
//!
//! Source: PR #1078 moved every `upload-artifact` to v7.0.2. The v4 line and
//! later refuse a second upload of one name in a run, after the first row has
//! spent its minutes, and the name is a string in YAML that no syntax check
//! reads against its matrix.
//!
//! Promise: no two matrix rows of a workflow upload one artifact name, and the
//! listings uploaded are the listings the simulation lane counts.

use std::collections::BTreeSet;

use crate::replay::{refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::workflow_flow::{UploadStep, collisions, publications, upload_steps};
use crate::workflow_text::{
    Row, Tree, Verdict, code, committed, edited, ensure, flow_map, indent, jobs_of, or_empty,
    row_at, rows_of, site, step_field, step_of, unaliased,
};

/// The workflow that runs the matrix of Linux test rows.
const CI: &str = ".github/workflows/ci.yml";

/// The job whose matrix rows each upload a listing.
const LINUX: &str = "tests_linux";

/// The prefix of a listing artifact.
const LISTING: &str = "nextest-listing-";

/// A row's value, or the empty text.
fn field(row: &Row, key: &str) -> String {
    or_empty(row.get(key).cloned())
}

/// Whether a matrix row of `tests_linux` is the one that uploads its archive's
/// listing: a suite that runs many rows is listed once, by its first slice.
fn lists(row: &Row) -> bool {
    let suite = field(row, "suite");
    if suite == "saturation" || suite == "apps" {
        return false;
    }
    let partition = field(row, "partition");
    match partition.strip_prefix("slice:") {
        None => partition.is_empty(),
        Some(rest) => match rest.split_once('/') {
            Some((first, _total)) => first == "1",
            None => false,
        },
    }
}

/// The matrix rows written as flow mappings in each job whose name starts with
/// `job`, with their row numbers: the queue's Linux rows are a job of their own.
fn flow_rows(tree: &Tree, file: &str, job: &str) -> Vec<(usize, Row)> {
    let text = or_empty(tree.get(file).cloned());
    let rows = rows_of(&text);
    let mut found = Vec::new();
    for owner in jobs_of(&rows)
        .iter()
        .filter(|owner| owner.name.starts_with(job))
    {
        for index in owner.start..owner.end {
            let line = code(row_at(&rows, index)).trim();
            if let Some(row) = line.strip_prefix("- ").and_then(flow_map) {
                found.push((index, row));
            }
        }
    }
    found
}

/// The names the simulation lane expects a listing under, from `ci.yml`.
fn counted_listings(tree: &Tree) -> BTreeSet<String> {
    let text = or_empty(tree.get(CI).cloned());
    let mut found = BTreeSet::new();
    for row in text.lines() {
        if let Some(list) = code(row).trim().strip_prefix("SIMULATION_LISTINGS:") {
            for path in list.split_whitespace() {
                if let Some(name) = path.split('/').nth(1) {
                    found.insert(name.to_owned());
                }
            }
        }
    }
    found
}

/// The collision messages of a tree, or the matrix form that was refused.
fn clashes(tree: &Tree) -> Result<Vec<String>, String> {
    Ok(collisions(&publications(tree)?))
}

/// A tree with `row` of `file` replaced.
fn replaced(tree: &Tree, file: &str, row: usize, text: &str) -> Tree {
    edited(tree, file, |rows| {
        if let Some(slot) = rows.get_mut(row) {
            text.clone_into(slot);
        }
    })
}

/// A tree with the `name:` of an upload step set to `value`.
fn renamed(tree: &Tree, step: &UploadStep, value: &str) -> Tree {
    let Some(row) = step.name_row else {
        return tree.clone();
    };
    edited(tree, &step.file, |rows| {
        let pad = match rows.get(row) {
            Some(text) => " ".repeat(indent(text)),
            None => String::new(),
        };
        if let Some(slot) = rows.get_mut(row) {
            *slot = [pad.as_str(), "name: ", value].concat();
        }
    })
}

/// How many matrix rows upload through the step at `number` of `ci.yml`.
fn uploads_of(tree: &Tree, number: usize) -> Result<usize, String> {
    Ok(publications(tree)?
        .iter()
        .filter(|upload| upload.file == CI && upload.number == number)
        .count())
}

/// Clone one `tests_linux` row and require the collision exactly when the
/// clone would upload a second listing of its archive.
fn cloned_row(tree: &Tree, rows: &[(usize, Row)], at: usize) -> Verdict {
    let Some(entry) = rows.get(at) else {
        return Ok(());
    };
    let (index, row) = (&entry.0, &entry.1);
    let next = edited(tree, CI, |lines| {
        if let Some(line) = lines.get(*index).cloned() {
            lines.insert(index.saturating_add(1), line);
        }
    });
    let found = clashes(&next)?;
    let archive = field(row, "archive");
    let listing = format!("`{LISTING}{archive}-Linux`");
    let hits = found
        .iter()
        .filter(|clash| clash.contains(&listing))
        .count();
    let expected = usize::from(lists(row));
    ensure(hits == expected && found.len() == expected, || {
        format!(
            "a clone of row {} ({archive}, partition `{}`) must claim {listing} {expected} \
             time(s): {found:?}",
            index.saturating_add(1),
            field(row, "partition")
        )
    })
}

/// A dynamic upload name loses its only expression: it collides exactly when
/// the job uploaded it more than once.
fn flattened_name(tree: &Tree, step: &UploadStep) -> Verdict {
    let before = uploads_of(tree, step.number)?;
    let Some((head, tail)) = step.template.split_once("${{") else {
        return Ok(());
    };
    let rest = match tail.split_once("}}") {
        Some((_expression, after)) => after,
        None => "",
    };
    let flat = [head.trim_end_matches('-'), rest].concat();
    let found = clashes(&renamed(tree, step, &flat))?;
    let at = site(&step.file, step.number);
    let mine = found.iter().any(|clash| clash.contains(&at));
    ensure(mine == (before > 1), || {
        format!(
            "{at} uploaded {before} time(s); renamed `{flat}` it must collide only when that is \
             more than one: {found:?}"
        )
    })
}

/// Two static-named uploads take one name.
fn borrowed_name(tree: &Tree, one: &UploadStep, two: &UploadStep) -> Verdict {
    let found = clashes(&renamed(tree, one, &two.template))?;
    let mentions = |step: &UploadStep| {
        let at = site(&step.file, step.number);
        found.iter().any(|clash| clash.contains(&at))
    };
    ensure(mentions(one) && mentions(two), || {
        format!(
            "{} took the name `{}` of {} and nothing named both: {found:?}",
            site(&one.file, one.number),
            two.template,
            site(&two.file, two.number)
        )
    })
}

/// A seeded pair of distinct static uploads, one taking the other's name.
fn borrow_pair(tree: &Tree, statics: &[&UploadStep], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let one = *rng.pick_named("static uploads", statics)?;
    let beside: Vec<&UploadStep> = statics
        .iter()
        .copied()
        .filter(|step| step.file == one.file)
        .collect();
    let two = *rng.pick_named("uploads of one workflow", &beside)?;
    if one.number == two.number {
        trace.record("the same step twice");
        return Ok(());
    }
    borrowed_name(tree, one, two)?;
    trace.record(&[one.template.as_str(), "<-", two.template.as_str()].concat());
    Ok(())
}

/// An include row written as a block mapping: a form the reader refuses.
fn refused_form(tree: &Tree, rows: &[(usize, Row)]) -> Verdict {
    let Some(entry) = rows.first() else {
        return refuse("the `tests_linux` matrix has no flow rows to break");
    };
    let index = &entry.0;
    let next = replaced(tree, CI, *index, "          - suite: weird");
    let said = match publications(&next) {
        Err(text) => text.contains(LINUX),
        Ok(_) => false,
    };
    ensure(said, || {
        "a matrix row the reader cannot read must refuse, naming the job, not be skipped".to_owned()
    })
}

/// Every row of a job must run the listing step: its `if:` replaced, the rows
/// that were never meant to list claim names twice.
fn unguarded_listing(tree: &Tree, steps: &[UploadStep]) -> Verdict {
    let Some(listing) = steps
        .iter()
        .find(|step| step.file == CI && step.template.starts_with(LISTING))
    else {
        return refuse("no upload step is a listing");
    };
    let text = or_empty(tree.get(CI).cloned());
    let rows = rows_of(&text);
    let step = step_of(&rows, listing.number.saturating_sub(1));
    let Some((row, _value)) = step_field(&rows, &step, "if") else {
        return refuse("the listing upload has no `if:`; the rows are told apart by nothing");
    };
    let pad = " ".repeat(step.col);
    let loose = replaced(
        tree,
        CI,
        row,
        &[pad.as_str(), "if: env.ROUTED == 'true'"].concat(),
    );
    let found = clashes(&loose)?;
    let at = site(CI, listing.number);
    ensure(found.iter().any(|clash| clash.contains(&at)), || {
        format!("every row uploading a listing must collide, and nothing named {at}: {found:?}")
    })
}

#[test]
fn a_job_that_reuses_steps_through_an_alias_is_read_with_them() -> Verdict {
    // An agent moves half a matrix into a second job and reuses the steps by an alias. A
    // reader that skips the alias sees a job with no upload, so a name both jobs upload passes.
    let text = "  a:\n    steps:\n      &shared\n      - run: one\n\n      - run: two\n  b:\n    steps: *shared\n  c:\n";
    let read = unaliased(text)?;
    let block = "    steps:\n      - run: one\n\n      - run: two\n";
    ensure(read == format!("  a:\n{block}  b:\n{block}  c:\n"), || {
        format!("the alias is read as {read:?}")
    })?;
    ensure(unaliased("    steps: *gone\n").is_err(), || {
        "an alias with no anchor is refused".to_owned()
    })
}

#[test]
fn sim_no_two_matrix_rows_upload_one_artifact_name() -> Verdict {
    // Someone clones a test row to try a flag, an agent renames an upload to match its
    // download, a bot drops `-${{ strategy.job-index }}` as noise: upload-artifact v4+ fails the
    // second upload of a name, after the first row has already spent its minutes.
    let tree = committed()?;
    let baseline = clashes(&tree)?;
    ensure(baseline.is_empty(), || {
        format!("the committed uploads already collide: {baseline:#?}")
    })?;
    let published = publications(&tree)?;
    ensure(published.len() >= 25, || {
        format!("only {} uploads were found", published.len())
    })?;
    let rows = flow_rows(&tree, CI, LINUX);
    let listed: BTreeSet<String> = published
        .iter()
        .filter(|upload| upload.name.starts_with(LISTING))
        .map(|upload| upload.name.clone())
        .collect();
    ensure(listed == counted_listings(&tree), || {
        format!("the listings uploaded {listed:?} are not those the simulation lane counts")
    })?;
    let meant: BTreeSet<String> = rows
        .iter()
        .filter(|entry| lists(&entry.1))
        .map(|entry| format!("{LISTING}{}-Linux", field(&entry.1, "archive")))
        .collect();
    ensure(listed == meant && !meant.is_empty(), || {
        format!(
            "the first slice of each suite lists {meant:?}, but the workflow uploads {listed:?}"
        )
    })?;
    let steps = upload_steps(&tree);
    for at in 0..rows.len() {
        cloned_row(&tree, &rows, at)?;
    }
    for step in steps
        .iter()
        .filter(|step| step.template.matches("${{").count() == 1)
    {
        flattened_name(&tree, step)?;
    }
    unguarded_listing(&tree, &steps)?;
    refused_form(&tree, &rows)?;
    let statics: Vec<&UploadStep> = steps
        .iter()
        .filter(|step| !step.template.contains("${{"))
        .collect();
    replay_sweep("names borrowed between uploads", 48, |rng, trace| {
        borrow_pair(&tree, &statics, rng, trace)
    })
}
