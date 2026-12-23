//! How many jobs one run of `ci.yml` starts, counted as GitHub expands them.
//!
//! Source: queue run 51161778286 started 89 jobs and spent 3,566 of its 10,765
//! runner seconds on containers, toolchains and the same suites built again.
//! Each split was made alone, to pass a job limit, and none was undone: 26
//! changes to the workflow in 30 days. The Director, 2026-12-22: "There cannot
//! be 89 fucking jobs". Requirement proved (INV-CI-SPEED-1): a run starts at most
//! `BUDGET` jobs, and the count sees every row and job a change adds, in each
//! spelling of a matrix the workflow uses.

use std::fs;
use std::path::Path;

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::workflow_text::unaliased;

const SEEDS: u64 = 256;

/// The jobs one run may start, on the way to 27. A change that needs one more
/// merges two first.
const BUDGET: usize = 45;

/// One job of the workflow and the jobs its matrix expands to.
struct Job {
    id: String,
    count: usize,
    /// The line after which a row of its `include:` list can be added.
    include: Option<usize>,
}

/// The number of items of a one-line list, `[a, b]`.
fn inline_items(value: &str) -> Option<usize> {
    let inside = value.trim().strip_prefix('[')?.strip_suffix(']')?;
    Some(
        inside
            .split(',')
            .filter(|item| !item.trim().is_empty())
            .count(),
    )
}

/// Every job under `jobs:`, with its matrix expanded.
///
/// It reads one layout: `strategy:` at column 4, its keys at 6, the matrix's keys
/// at 8 and their items at 10. A line of a strategy that is anything else is
/// refused, since a matrix read as none would count as one job.
fn jobs(text: &str) -> Result<Vec<Job>, Failure> {
    let mut found: Vec<Job> = Vec::new();
    let mut inside = false;
    let mut open: Option<Strategy> = None;
    for (at, line) in text.lines().enumerate() {
        let line = match line.split_once(" #") {
            Some((code, _)) => code.trim_end(),
            None => line,
        };
        let body = line.trim_start();
        if body.is_empty() || body.starts_with('#') {
            continue;
        }
        let depth = line.len().saturating_sub(body.len());
        if depth <= 4
            && let (Some(strategy), Some(job)) = (open.take(), found.last_mut())
        {
            job.count = strategy.jobs()?;
            job.include = strategy.include;
        }
        match depth {
            0 => inside = line == "jobs:",
            2 if inside => found.push(Job {
                id: body
                    .strip_suffix(':')
                    .ok_or("a job line with no colon")?
                    .to_owned(),
                count: 1,
                include: None,
            }),
            4 if inside && body == "strategy:" => open = Some(Strategy::default()),
            4 if inside && body.contains("strategy") => {
                return refuse(format!("a strategy this counter cannot read: {body}"));
            }
            _ => {
                if let Some(strategy) = open.as_mut() {
                    strategy.read(at, depth, body)?;
                }
            }
        }
    }
    if let (Some(strategy), Some(job)) = (open, found.last_mut()) {
        job.count = strategy.jobs()?;
        job.include = strategy.include;
    }
    Ok(found)
}

/// A `strategy:` block as it is read.
#[derive(Default)]
struct Strategy {
    /// Whether `matrix:` was read.
    matrix: bool,
    /// Each list of the matrix: whether it is `include:`, and its items.
    axes: Vec<(bool, usize)>,
    /// The line of `include:`.
    include: Option<usize>,
}

impl Strategy {
    /// Reads one line of the block, or refuses a line outside its layout.
    fn read(&mut self, at: usize, depth: usize, body: &str) -> Result<(), Failure> {
        let item = body.starts_with("- ");
        match depth {
            6 if body == "matrix:" && !self.matrix => self.matrix = true,
            6 if body.starts_with("fail-fast: ") && !self.matrix => {}
            8 if self.matrix && !item => {
                let (key, value) = body.split_once(':').ok_or("a matrix line with no colon")?;
                let items = if value.trim().is_empty() {
                    0
                } else {
                    inline_items(value).ok_or("a matrix value this counter cannot read")?
                };
                self.axes.push((key == "include", items));
                if key == "include" {
                    self.include = Some(at);
                }
            }
            10 if item => {
                let axis = self.axes.last_mut().ok_or("an item with no list")?;
                axis.1 = axis.1.saturating_add(1);
            }
            12 if !item && !self.axes.is_empty() => {}
            _ => return refuse(format!("a matrix line this counter cannot read: {body}")),
        }
        Ok(())
    }

    /// The jobs the block starts: the product of its lists, and its added rows.
    fn jobs(&self) -> Result<usize, Failure> {
        if self.axes.is_empty() || self.axes.iter().any(|axis| axis.1 == 0) {
            return refuse("a strategy with no matrix, or a list with no item, was read");
        }
        let rows: usize = self
            .axes
            .iter()
            .filter(|axis| axis.0)
            .map(|axis| axis.1)
            .sum();
        if self.axes.iter().all(|axis| axis.0) {
            return Ok(rows);
        }
        let product = self
            .axes
            .iter()
            .filter(|axis| !axis.0)
            .fold(1_usize, |all, axis| all.saturating_mul(axis.1));
        Ok(product.saturating_add(rows))
    }
}

/// The jobs a run of `text` starts.
fn started(text: &str) -> Result<usize, Failure> {
    Ok(jobs(text)?.iter().map(|job| job.count).sum())
}

#[test]
fn sim_a_run_holds_its_job_budget() -> Result<(), Failure> {
    let text = unaliased(&fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )?)?;
    for hidden in [
        "    strategy: *shared",
        "    strategy: { matrix: { os: [a, b] } }",
        "    strategy:\n      matrix: { os: [a, b] }",
        "    strategy:\n      matrix: ${{ fromJSON(needs.changes.outputs.rows) }}",
        "    strategy:\n        fail-fast: false\n        matrix:\n          os: [a, b]",
        "    strategy:\n      matrix:\n        os:\n            - a\n            - b",
        "    strategy:\n      matrix:\n        os:\n        - a\n        - b",
        "    strategy:\n      fail-fast: false",
        "    strategy :\n      matrix:\n        os: [a, b]",
        "    \"strategy\":\n      matrix:\n        os: [a, b]",
    ] {
        if jobs(&format!("jobs:\n  drawn:\n{hidden}\n")).is_ok() {
            return refuse(format!("a matrix nobody counts passes: {hidden}"));
        }
    }
    let committed = jobs(&text)?;
    let base = started(&text)?;
    if base > BUDGET {
        let rows: Vec<String> = committed
            .iter()
            .filter(|job| job.count > 1)
            .map(|job| format!("{} {}", job.id, job.count))
            .collect();
        return refuse(format!(
            "a run starts {base} jobs, past {BUDGET}: merge two before adding one ({})",
            rows.join(", ")
        ));
    }
    let sliced: Vec<usize> = committed.iter().filter_map(|job| job.include).collect();
    if sliced.len() < 3 {
        return refuse(format!(
            "{} jobs with an include list are read",
            sliced.len()
        ));
    }
    replay_sweep("job-budget", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let (mut spots, mut added) = (sliced.clone(), 0_usize);
        spots.sort_unstable();
        spots.reverse();
        // From the last list to the first, so an insertion moves no later spot.
        for spot in spots {
            for _ in 0..rng.below(3) {
                let row = if rng.coin() {
                    "          - { part: drawn, os: ubuntu-24.04-arm }"
                } else {
                    "          - part: drawn"
                };
                lines.insert(spot.saturating_add(1), row.to_owned());
                added = added.saturating_add(1);
            }
        }
        match rng.below(4) {
            0 => {
                lines.push("  drawn:\n    runs-on: ubuntu-24.04-arm".to_owned());
                added = added.saturating_add(1);
            }
            1 => {
                lines.push(
                    "  drawn:\n    strategy:\n      matrix: # three\n        os: [a, b, c] # hosts"
                        .to_owned(),
                );
                added = added.saturating_add(3);
            }
            2 => {
                lines.push(
                    "  drawn:\n    strategy:\n      matrix:\n        os: [a, b]\n        # a note\n        part:\n          - x\n          - y".to_owned(),
                );
                added = added.saturating_add(4);
            }
            _ => {}
        }
        let counted = started(&lines.join("\n"))?;
        trace.record_number("counted", u64::try_from(counted)?);
        if counted != base.saturating_add(added) {
            return refuse(format!("{base} jobs and {added} added count as {counted}"));
        }
        Ok(())
    })
}
