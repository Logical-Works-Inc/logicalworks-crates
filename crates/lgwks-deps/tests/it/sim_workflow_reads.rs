//! A read of an artifact names an upload, waits for it and survives to its reader.
//!
//! Source: PR #1078 left `download-artifact` at v8 while moving every upload
//! to v7.0.2. The two halves meet only by a string: a download of a name no
//! job uploads fails when the run reaches it, a download in a job that does not
//! list the uploader in `needs` races it, and a `checkout` after a download
//! deletes what it wrote (the workspace is cleaned, `.git` or not).
//!
//! Promise: every read of an artifact (a download step, or a script that lists
//! the run's artifacts by prefix) names an upload of its workflow, in a job it
//! waits for, and no workspace checkout comes between a download and its
//! reader unless the download is made again after it.

use std::collections::BTreeSet;

use crate::replay::replay_sweep;
use crate::sim::{Rng, Trace};
use crate::workflow_flow::{
    Consumer, UploadStep, consumers, plumbing_problems, publications, upload_steps, wipe_problems,
};
use crate::workflow_text::{
    Tree, Verdict, closure, committed, edited, ensure, glob, graph_of, indent, jobs_of, needs_of,
    or_empty, parse_call, row_at, rows_of, site, step_of, with_of, with_value, workflows,
};

/// A read with the upload steps (their `uses:` lines) and jobs that satisfy it.
struct Read {
    /// The read.
    consumer: Consumer,
    /// The `uses:` lines of the upload steps whose names it matches.
    steps: BTreeSet<usize>,
    /// The jobs those steps sit in.
    jobs: BTreeSet<String>,
}

/// Every read with what satisfies it.
fn reads(tree: &Tree) -> Result<Vec<Read>, String> {
    let published = publications(tree)?;
    let mut found = Vec::new();
    for consumer in consumers(tree) {
        let mut steps = BTreeSet::new();
        let mut jobs = BTreeSet::new();
        for upload in published
            .iter()
            .filter(|upload| upload.file == consumer.file && glob(&consumer.wanted, &upload.name))
        {
            steps.insert(upload.number);
            jobs.insert(upload.job.clone());
        }
        found.push(Read {
            consumer,
            steps,
            jobs,
        });
    }
    Ok(found)
}

/// Whether some problem names `at` and says `what`.
fn says(problems: &[String], at: &str, what: &str) -> bool {
    problems
        .iter()
        .any(|problem| problem.contains(at) && problem.contains(what))
}

/// The spaces of the row at `row`.
fn pad_of(rows: &[String], row: usize) -> String {
    match rows.get(row) {
        Some(text) => " ".repeat(indent(text)),
        None => String::new(),
    }
}

/// A tree with an upload step's name given a prefix no read matches.
fn orphaned(tree: &Tree, step: &UploadStep) -> Tree {
    let Some(row) = step.name_row else {
        return tree.clone();
    };
    edited(tree, &step.file, |rows| {
        let pad = pad_of(rows, row);
        if let Some(slot) = rows.get_mut(row) {
            *slot = [pad.as_str(), "name: orphan-", step.template.as_str()].concat();
        }
    })
}

/// After an upload step is orphaned, a read is without a source exactly when
/// that step was its only one.
fn check_orphan(tree: &Tree, before: &[Read], step: &UploadStep) -> Verdict {
    let found = plumbing_problems(&orphaned(tree, step))?;
    for read in before {
        let at = read.consumer.site();
        let alone = read.consumer.file == step.file
            && read.steps.len() == 1
            && read.steps.contains(&step.number);
        let flagged = says(&found, &at, "which no job uploads");
        ensure(flagged == alone, || {
            format!(
                "{at} reads `{}`; orphaning the upload at {} must leave it without a source: \
                 {alone}, and the checker said {flagged}: {found:?}",
                read.consumer.wanted,
                site(&step.file, step.number)
            )
        })?;
    }
    Ok(())
}

/// One `needs:` of a job: where it is written and what it lists.
struct Need {
    /// The workflow file.
    file: String,
    /// The first row of the `needs:` key.
    at: usize,
    /// One past its last row.
    end: usize,
    /// The jobs it lists.
    names: Vec<String>,
}

/// The `needs:` of every job of every workflow.
fn needs(tree: &Tree) -> Vec<Need> {
    let mut found = Vec::new();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            if let (names, Some((at, end))) = needs_of(&rows, &job) {
                found.push(Need {
                    file: file.clone(),
                    at,
                    end,
                    names,
                });
            }
        }
    }
    found
}

/// A tree with one entry of a `needs:` removed, whatever form it was written in.
fn without(tree: &Tree, need: &Need, entry: usize) -> Tree {
    let mut kept = need.names.clone();
    if entry < kept.len() {
        kept.drain(entry..entry.saturating_add(1));
    }
    edited(tree, &need.file, |rows| {
        let pad = pad_of(rows, need.at);
        let tail = rows.split_off(need.end.min(rows.len()));
        rows.truncate(need.at);
        rows.push([pad.as_str(), "needs: [", kept.join(", ").as_str(), "]"].concat());
        rows.extend(tail);
    })
}

/// A read waits for exactly the jobs the edited `needs:` graph still reaches.
fn check_needs(tree: &Tree, before: &[Read], need: &Need, entry: usize) -> Verdict {
    let next = without(tree, need, entry);
    let found = plumbing_problems(&next)?;
    let graph = graph_of(&rows_of(&or_empty(next.get(&need.file).cloned())));
    let dropped = match need.names.get(entry) {
        Some(name) => name.as_str(),
        None => "",
    };
    for read in before.iter().filter(|read| read.consumer.file == need.file) {
        let at = read.consumer.site();
        let reached = closure(&graph, &read.consumer.job);
        for job in &read.jobs {
            let flagged = says(&found, &at, &format!("does not wait for `{job}`"));
            ensure(flagged == !reached.contains(job), || {
                format!(
                    "{at} in `{}` reads from `{job}`; after dropping `{dropped}` from a `needs:` \
                     the job reaches it: {}, and the checker said flagged={flagged}: {found:?}",
                    read.consumer.job,
                    reached.contains(job)
                )
            })?;
        }
    }
    Ok(())
}

/// A workspace checkout that sits before the last download of its job, and
/// where it would land after it.
struct Move {
    /// The workflow file.
    file: String,
    /// The checkout step's rows.
    from: (usize, usize),
    /// The offset of its `uses:` row inside the step.
    uses: usize,
    /// The row it is re-inserted at, after the step is removed.
    to: usize,
}

/// Whether a step is made in the workspace: a checkout that cleans it, or a
/// download that writes into it.
fn in_workspace(rows: &[&str], index: usize) -> bool {
    let pairs = with_of(rows, &step_of(rows, index));
    let path = or_empty(with_value(&pairs, "path"));
    let outside = path.starts_with('/') || path.starts_with('~') || path.contains("runner.temp");
    with_value(&pairs, "run-id").is_none()
        && with_value(&pairs, "clean").as_deref() != Some("false")
        && !outside
}

/// Every wiping checkout that has a download after it in its job.
fn moves(tree: &Tree) -> Vec<Move> {
    let mut found = Vec::new();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            let mut downloads = Vec::new();
            let mut checkouts = Vec::new();
            for index in job.start..job.end {
                let at = index.saturating_add(1);
                let Some(call) = parse_call(file, at, row_at(&rows, index)) else {
                    continue;
                };
                let step = step_of(&rows, index);
                let wipes = in_workspace(&rows, index);
                let rooted = with_value(&with_of(&rows, &step), "path").is_none();
                match call.action.as_str() {
                    "actions/checkout" if wipes && rooted => checkouts.push((index, step)),
                    "actions/download-artifact" if wipes => downloads.push(step),
                    _ => {}
                }
            }
            let Some(last) = downloads.iter().max_by_key(|step| step.start) else {
                continue;
            };
            for entry in checkouts.iter().filter(|entry| entry.1.end <= last.start) {
                let (index, step) = (&entry.0, &entry.1);
                let size = step.end.saturating_sub(step.start);
                found.push(Move {
                    file: file.clone(),
                    from: (step.start, step.end),
                    uses: index.saturating_sub(step.start),
                    to: last.end.saturating_sub(size),
                });
            }
        }
    }
    found
}

/// A tree with a checkout moved after its job's last download.
fn relocated(tree: &Tree, step: &Move) -> Tree {
    edited(tree, &step.file, |rows| {
        let tail = rows.split_off(step.from.1.min(rows.len()));
        let block = rows.split_off(step.from.0.min(rows.len()));
        rows.extend(tail);
        let rest = rows.split_off(step.to.min(rows.len()));
        rows.extend(block);
        rows.extend(rest);
    })
}

/// The moved checkout deletes the downloads before it, and the refusal names it
/// and nothing else.
fn check_move(tree: &Tree, step: &Move) -> Verdict {
    let at = site(
        &step.file,
        step.to.saturating_add(step.uses).saturating_add(1),
    );
    let found = wipe_problems(&relocated(tree, step));
    ensure(
        !found.is_empty() && found.iter().all(|problem| problem.contains(&at)),
        || format!("a checkout moved to {at} must be the one wipe the checker names: {found:?}"),
    )
}

/// A seeded edit of each kind, checked on one tree.
fn together(tree: &Tree, before: &[Read], rng: &mut Rng, trace: &mut Trace) -> Verdict {
    let steps = upload_steps(tree);
    let named: Vec<&UploadStep> = steps
        .iter()
        .filter(|step| step.name_row.is_some())
        .collect();
    let step = *rng.pick_named("upload steps", &named)?;
    let all = moves(tree);
    let moved = rng.pick_named("checkout moves", &all)?;
    check_orphan(tree, before, step)?;
    check_move(tree, moved)?;
    trace.record(&step.template);
    trace.record_number("moved to", moved.to);
    Ok(())
}

#[test]
fn sim_a_download_waits_for_the_job_that_uploads_it() -> Verdict {
    // An agent renames an upload to tidy the names and the download it never grepped fails
    // an hour later; a bot-merged `needs:` cleanup drops the edge that made the download safe; a
    // new checkout lands between the download and its reader and deletes the files it just wrote.
    let tree = committed()?;
    let before = reads(&tree)?;
    let baseline = plumbing_problems(&tree)?;
    ensure(baseline.is_empty(), || {
        format!("the committed reads already fail: {baseline:#?}")
    })?;
    let wiped = wipe_problems(&tree);
    ensure(wiped.is_empty(), || {
        format!("a committed checkout already deletes a download: {wiped:#?}")
    })?;
    ensure(before.len() >= 6, || {
        format!("only {} reads were found", before.len())
    })?;
    ensure(before.iter().all(|read| !read.steps.is_empty()), || {
        "a read has no upload".to_owned()
    })?;
    for step in upload_steps(&tree)
        .iter()
        .filter(|step| step.name_row.is_some())
    {
        check_orphan(&tree, &before, step)?;
    }
    let mut dropped = 0_usize;
    for need in needs(&tree) {
        for entry in 0..need.names.len() {
            check_needs(&tree, &before, &need, entry)?;
            dropped = dropped.saturating_add(1);
        }
    }
    ensure(dropped >= 20, || {
        format!("only {dropped} `needs:` entries were dropped")
    })?;
    let all = moves(&tree);
    ensure(!all.is_empty(), || {
        "no checkout sits before a download in its job".to_owned()
    })?;
    for step in &all {
        check_move(&tree, step)?;
    }
    replay_sweep(
        "an orphaned upload beside a moved checkout",
        32,
        |rng, trace| together(&tree, &before, rng, trace),
    )
}

#[test]
fn sim_the_reads_the_workflows_make_are_found() -> Verdict {
    // A reader that finds nothing proves nothing: the downloads and the scraped names must
    // be there, by name, or every story above is vacuous.
    let tree = committed()?;
    let wanted: BTreeSet<String> = consumers(&tree)
        .into_iter()
        .map(|read| read.wanted)
        .collect();
    for name in [
        "gate-evidence-simulation",
        "gate-evidence",
        "receipts-tool",
        "lgwks-runtime-junit-*",
        "acceptance-junit-*",
        "acceptance-junit-windows",
    ] {
        ensure(wanted.contains(name), || {
            format!("no read of `{name}` is found in {wanted:?}")
        })?;
    }
    Ok(())
}
