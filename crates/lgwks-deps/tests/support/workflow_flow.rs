//! Which job uploads which artifact, and which job reads it.
//!
//! A download names an artifact by a string; nothing but a run checks that an
//! upload of that name exists, that its job finished first, or that a later
//! checkout did not delete what the download wrote. This reads those facts
//! from the committed text so a simulation can break them one at a time.

use std::collections::BTreeMap;

use crate::workflow_cond::{expand, matrix_rows, may_run};
use crate::workflow_text::{
    Job, Row, Tree, closure, code, glob, graph_of, jobs_of, or_empty, parse_call, row_at, rows_of,
    site, step_field, step_of, with_of, with_value, workflows,
};

/// The prefixes of names a job's script reads without a download step: it
/// lists the run's artifacts, or reads the directory a download made.
pub(crate) const SCRAPED: [&str; 2] = ["acceptance-junit-", "lgwks-runtime-junit-"];

/// One `upload-artifact` step.
pub(crate) struct UploadStep {
    /// The workflow file.
    pub(crate) file: String,
    /// The job it sits in.
    pub(crate) job: String,
    /// The 1-based line of its `uses:`.
    pub(crate) number: usize,
    /// The 0-based row of its `name:` input, if it has one.
    pub(crate) name_row: Option<usize>,
    /// The name as written.
    pub(crate) template: String,
    /// The step's `if:`.
    pub(crate) condition: Option<String>,
}

/// One artifact a matrix row of a job uploads.
pub(crate) struct Published {
    /// The workflow file.
    pub(crate) file: String,
    /// The job.
    pub(crate) job: String,
    /// The 1-based line of the step's `uses:`.
    pub(crate) number: usize,
    /// The artifact's name with the matrix filled in.
    pub(crate) name: String,
}

impl Published {
    /// The marker every message uses for this upload.
    pub(crate) fn site(&self) -> String {
        site(&self.file, self.number)
    }
}

/// Every upload step of every workflow.
pub(crate) fn upload_steps(tree: &Tree) -> Vec<UploadStep> {
    let mut found = Vec::new();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            for index in job.start..job.end {
                let number = index.saturating_add(1);
                let Some(call) = parse_call(file, number, row_at(&rows, index)) else {
                    continue;
                };
                if call.action != "actions/upload-artifact" {
                    continue;
                }
                let step = step_of(&rows, index);
                let pairs = with_of(&rows, &step);
                let name = pairs.iter().find(|pair| pair.1 == "name");
                let template = match name {
                    Some(pair) => pair.2.clone(),
                    None => "artifact".to_owned(),
                };
                found.push(UploadStep {
                    file: file.clone(),
                    job: job.name.clone(),
                    number,
                    name_row: name.map(|pair| pair.0),
                    template,
                    condition: step_field(&rows, &step, "if").map(|field| field.1),
                });
            }
        }
    }
    found
}

/// Every artifact the workflows upload, one entry per matrix row that runs
/// the step.
///
/// # Errors
///
/// A matrix form the reader does not understand.
pub(crate) fn publications(tree: &Tree) -> Result<Vec<Published>, String> {
    let steps = upload_steps(tree);
    let mut matrices: BTreeMap<(String, String), Vec<Row>> = BTreeMap::new();
    let mut found = Vec::new();
    for step in &steps {
        let key = (step.file.clone(), step.job.clone());
        if !matrices.contains_key(&key) {
            let text = or_empty(tree.get(&step.file).cloned());
            let rows = rows_of(&text);
            let jobs = jobs_of(&rows);
            let job = jobs
                .iter()
                .find(|job| job.name == step.job)
                .ok_or_else(|| format!("job {} is not in {}", step.job, step.file))?;
            matrices.insert(key.clone(), matrix_rows(&rows, job)?);
        }
        let Some(matrix) = matrices.get(&key) else {
            continue;
        };
        for (position, row) in matrix.iter().enumerate() {
            if may_run(step.condition.as_deref(), row) {
                found.push(Published {
                    file: step.file.clone(),
                    job: step.job.clone(),
                    number: step.number,
                    name: expand(&step.template, row, position, None),
                });
            }
        }
    }
    Ok(found)
}

/// Names two uploads of one workflow run both claim, each upload's site named.
pub(crate) fn collisions(published: &[Published]) -> Vec<String> {
    let mut by_name: BTreeMap<(&str, &str), Vec<&Published>> = BTreeMap::new();
    for upload in published {
        by_name
            .entry((upload.file.as_str(), upload.name.as_str()))
            .or_default()
            .push(upload);
    }
    let mut out = Vec::new();
    for (claimed, claims) in &by_name {
        if claims.len() > 1 {
            let sites: Vec<String> = claims.iter().map(|claim| claim.site()).collect();
            out.push(format!(
                "{}: {} uploads claim the name `{}`: {}",
                claimed.0,
                claims.len(),
                claimed.1,
                sites.join(" ")
            ));
        }
    }
    out
}

/// One place that reads an artifact by name.
pub(crate) struct Consumer {
    /// The workflow file.
    pub(crate) file: String,
    /// The job.
    pub(crate) job: String,
    /// The 1-based line.
    pub(crate) number: usize,
    /// The name or glob it reads.
    pub(crate) wanted: String,
}

impl Consumer {
    /// The marker every message uses for this read.
    pub(crate) fn site(&self) -> String {
        site(&self.file, self.number)
    }
}

/// A word starting at `prefix`: letters, digits, `_`, `-` and `*`, with a
/// trailing `-` read as a glob.
fn scraped_word(row: &str, prefix: &str) -> Option<String> {
    let start = row.find(prefix)?;
    let tail = row.get(start..)?;
    let word: String = tail
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '*'))
        .collect();
    if word.ends_with('-') {
        Some([word.as_str(), "*"].concat())
    } else {
        Some(word)
    }
}

/// The jobs' reads: `download-artifact` steps without a `run-id`, and the
/// scraped names the scripts mention outside an upload's `name:`.
pub(crate) fn consumers(tree: &Tree) -> Vec<Consumer> {
    let mut found = Vec::new();
    let skip: Vec<(String, usize)> = upload_steps(tree)
        .iter()
        .filter_map(|step| step.name_row.map(|row| (step.file.clone(), row)))
        .collect();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            for index in job.start..job.end {
                let row = row_at(&rows, index);
                let number = index.saturating_add(1);
                if let Some(call) = parse_call(file, number, row) {
                    if call.action == "actions/download-artifact" {
                        found.extend(download(file, &job, &rows, index));
                    }
                    continue;
                }
                if skip.contains(&(file.clone(), index)) {
                    continue;
                }
                for prefix in SCRAPED {
                    if let Some(wanted) = scraped_word(code(row), prefix) {
                        found.push(Consumer {
                            file: file.clone(),
                            job: job.name.clone(),
                            number,
                            wanted,
                        });
                    }
                }
            }
        }
    }
    found
}

/// The read a `download-artifact` step at `index` makes, if it names one run's own artifacts.
fn download(file: &str, job: &Job, rows: &[&str], index: usize) -> Option<Consumer> {
    let pairs = with_of(rows, &step_of(rows, index));
    if with_value(&pairs, "run-id").is_some() {
        return None;
    }
    let named = with_value(&pairs, "name").or_else(|| with_value(&pairs, "pattern"))?;
    Some(Consumer {
        file: file.to_owned(),
        job: job.name.clone(),
        number: index.saturating_add(1),
        wanted: expand(&named, &Row::new(), 0, Some("*")),
    })
}

/// The jobs each workflow job waits for, by file.
fn graphs(tree: &Tree) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
    let mut found = BTreeMap::new();
    for (file, text) in workflows(tree) {
        found.insert(file.clone(), graph_of(&rows_of(text)));
    }
    found
}

/// Why a read names nothing, or names an upload its job does not wait for.
///
/// # Errors
///
/// A matrix form the reader does not understand.
pub(crate) fn plumbing_problems(tree: &Tree) -> Result<Vec<String>, String> {
    let published = publications(tree)?;
    let graph = graphs(tree);
    let mut out = Vec::new();
    for reader in consumers(tree) {
        let at = reader.site();
        let sources: Vec<&Published> = published
            .iter()
            .filter(|upload| upload.file == reader.file && glob(&reader.wanted, &upload.name))
            .collect();
        if sources.is_empty() {
            out.push(format!(
                "{at} reads `{}`, which no job uploads",
                reader.wanted
            ));
            continue;
        }
        let Some(waits) = graph.get(&reader.file) else {
            continue;
        };
        let reachable = closure(waits, &reader.job);
        let mut missing: Vec<&str> = sources
            .iter()
            .map(|upload| upload.job.as_str())
            .filter(|job| !reachable.contains(*job))
            .collect();
        missing.dedup();
        for job in missing {
            out.push(format!(
                "{at} reads `{}` in job `{}`, which does not wait for `{job}`, the job that uploads it",
                reader.wanted, reader.job
            ));
        }
    }
    Ok(out)
}

/// One step of a job that changes what the workspace holds.
struct Event {
    /// The 1-based line.
    line: usize,
    /// Whether it is a checkout of the workspace root, which deletes what is
    /// there; otherwise a download into the workspace.
    cleans: bool,
    /// What a download reads.
    wanted: String,
}

/// A job's checkouts and downloads, in order.
fn events(rows: &[&str], job: &Job) -> Vec<Event> {
    let mut found = Vec::new();
    for index in job.start..job.end {
        let number = index.saturating_add(1);
        let Some(call) = parse_call("", number, row_at(rows, index)) else {
            continue;
        };
        let pairs = with_of(rows, &step_of(rows, index));
        let elsewhere = with_value(&pairs, "path").is_some_and(|path| {
            path.starts_with('/') || path.starts_with('~') || path.contains("runner.temp")
        });
        match call.action.as_str() {
            "actions/checkout" => {
                let keeps = with_value(&pairs, "clean").as_deref() == Some("false");
                if with_value(&pairs, "path").is_none() && !keeps {
                    found.push(Event {
                        line: number,
                        cleans: true,
                        wanted: String::new(),
                    });
                }
            }
            "actions/download-artifact" if !elsewhere => {
                let named = with_value(&pairs, "name").or_else(|| with_value(&pairs, "pattern"));
                found.push(Event {
                    line: number,
                    cleans: false,
                    wanted: or_empty(named),
                });
            }
            _ => {}
        }
    }
    found
}

/// Why a download is deleted before anything reads it: a workspace checkout
/// comes after it and nothing downloads it again.
pub(crate) fn wipe_problems(tree: &Tree) -> Vec<String> {
    let mut out = Vec::new();
    for (file, text) in workflows(tree) {
        let rows = rows_of(text);
        for job in jobs_of(&rows) {
            let seen = events(&rows, &job);
            for (position, event) in seen.iter().enumerate() {
                if !event.cleans {
                    continue;
                }
                for earlier in seen.iter().take(position).filter(|before| !before.cleans) {
                    let (fetch, wanted) = (earlier.line, &earlier.wanted);
                    let again = seen
                        .iter()
                        .skip(position)
                        .any(|later| !later.cleans && later.wanted == *wanted);
                    if !again {
                        out.push(format!(
                            "{} checks out after line {fetch} downloaded `{wanted}` and deletes \
                             it; download it again after the checkout",
                            site(file, event.line)
                        ));
                    }
                }
            }
        }
    }
    out
}
