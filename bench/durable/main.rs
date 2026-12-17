//! `lgwks-bench-durable`: the `lgwks_runtime` durable workflow engine on a ten-step
//! flow, measured as a user would see it.
//!
//! The flow is two calls to fixed-latency upstreams (2 ms and 20 ms, 20% of
//! attempts failing and retried under the crate's own policy), one approval and
//! seven local steps, every step a durable record in an on-disk run store. The
//! report is throughput, p50/p95/p99 latency, peak resident set and retries; with
//! `--recover` it is instead the time from `kill -9` of a process holding parked
//! runs to every one of them done again.
//!
//! `--rows lgwks,restate` runs the same workload on `restate-server` too, through
//! the `lgwks-bench-restate-worker` binary built beside this one, and prints one
//! table; `--markdown` prints it as Markdown and `--json` as one document. With
//! `--write-doc <path>` the Markdown table is also written between the two
//! `durable-table` marker lines of that doc, after the run.
//!
//! The report goes to stdout, as text or, with `--json`, as one JSON document.
//! Progress and the failure line go to stderr. The exit status is 0, 1 for a run
//! failure, 2 for a usage failure and 3 when even the failure line could not be
//! written.

mod args;
mod doc;
mod error;
mod fleet;
mod flow;
// The bench target's argument filter, built into this binary's tests only: the
// target `benches/durable.rs` is its one caller, and `sim_forward` is its test.
#[cfg(test)]
#[path = "../benches/durable/forward.rs"]
mod forward;
mod measure;
mod recover;
mod report;
mod rival;
mod rival_config;
mod rival_error;
mod rival_http;
mod rival_proc;
mod rival_wire;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod sim_chaos;
#[cfg(test)]
mod sim_doc;
#[cfg(test)]
mod sim_edges;
#[cfg(test)]
mod sim_fools;
#[cfg(test)]
mod sim_forward;
#[cfg(test)]
mod sim_kit;
#[cfg(test)]
mod sim_rival_dump;
#[cfg(test)]
mod sim_rival_table;
#[cfg(test)]
mod sim_rival_wire;
mod stats;
mod workdir;
mod world;

use std::io::Write;
use std::process::ExitCode;

use args::{Args, Mode};
use error::{BenchError, EXIT_NO_STDERR};
use lgwks_runtime::clock::Clock;
use workdir::Workdir;

/// A line on stderr.
fn progress(text: &str) -> Result<(), BenchError> {
    let mut err = std::io::stderr().lock();
    writeln!(err, "{text}").map_err(|source| BenchError::Io {
        context: "writing progress to stderr",
        source,
    })
}

/// The report on stdout: one document, nothing before it, nothing after.
fn emit(text: &str) -> Result<(), BenchError> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{text}")
        .and_then(|()| out.flush())
        .map_err(|source| BenchError::Io {
            context: "writing the report to stdout",
            source,
        })
}

/// The rows `--rows` named, measured on one workload and printed as one table:
/// text, Markdown with `--markdown`, or one JSON document with `--json`.
fn table(args: &Args, clock: &Clock) -> Result<(), BenchError> {
    // A doc that cannot take the table is refused before the run, not after it.
    if let Some(path) = args.write_doc.as_ref() {
        doc::check(path)?;
    }
    let work = Workdir::create(args.work_dir.as_deref())?;
    let names: Vec<&str> = args.rows.iter().map(|row| row.name()).collect();
    progress(&format!(
        "measuring {} runs over two tenants on: {}",
        args.runs,
        names.join(", ")
    ))?;
    let measured = rival::rows(args, work.path(), clock, &mut progress)?;
    emit(&if args.json {
        report::json(&measured)?
    } else if args.markdown {
        report::table_markdown(&measured)
    } else {
        report::table_text(&measured)
    })?;
    // The report is out before the doc is touched, so a refused write loses no run.
    if let Some(path) = args.write_doc.as_ref() {
        doc::write(path, &report::table_markdown(&measured))?;
        progress(&format!("wrote the table into {}", path.display()))?;
    }
    Ok(())
}

/// Do what the command line asked.
fn run() -> Result<(), BenchError> {
    let args: Args = args::parse(std::env::args_os().skip(1))?;
    // The live binary waits real time: the one wall clock every wait is made on.
    let clock = Clock::wall();
    if !args.rows.is_empty() {
        return table(&args, &clock);
    }
    match args.mode {
        Mode::ParkChild => recover::park_child(
            &args,
            clock,
            std::io::stdout().lock(),
            std::io::stdin().lock(),
        ),
        Mode::Flow => {
            let work = Workdir::create(args.work_dir.as_deref())?;
            progress(&format!("measuring {} runs over two tenants", args.runs))?;
            let doc = measure::flow(&args, work.path(), clock)?;
            emit(&if args.json {
                report::json(&doc)?
            } else {
                report::flow_text(&doc)
            })
        }
        Mode::Recover => {
            let work = Workdir::create(args.work_dir.as_deref())?;
            progress(&format!(
                "recovering {} parked runs over {} rounds",
                args.runs, args.rounds
            ))?;
            let doc = recover::recover(&args, work.path(), &clock, &mut progress)?;
            emit(&if args.json {
                report::json(&doc)?
            } else {
                report::recover_text(&doc)
            })
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let mut err = std::io::stderr().lock();
            if writeln!(err, "{}", error.line()).is_err() {
                return ExitCode::from(EXIT_NO_STDERR);
            }
            ExitCode::from(error.exit_code())
        }
    }
}
