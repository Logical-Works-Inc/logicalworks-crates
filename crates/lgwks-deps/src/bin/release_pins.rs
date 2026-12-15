//! `release-pins`: cut a release in one command.
//!
//! ```text
//! release-pins [--root DIR] <package> <version> [<package> <version> ...]
//! ```
//!
//! Every site a cut pins moves with the manifests it names: each member's
//! `[package] version`, its row in the root `[workspace.dependencies]`, its row
//! in the README table, its `previousVersions` tag in `context7.json`,
//! `BOT_VERSION` and `STD_VERSION` in the `lgwks new` scaffold, and the path
//! members of every `Cargo.lock` the repository holds. It is `lgwks_deps::release_pins`,
//! the reader the tests hold the tree to, run as a writer.
//!
//! The plan is refused before a byte moves when a package is no member, is named
//! twice, carries a version that is not plain `MAJOR.MINOR.PATCH`, or is lower
//! than its manifest; and a cut that would leave any site disagreeing with the
//! manifests is refused whole. Only files whose text changes are written, each
//! whole and durably, so the same plan run twice writes nothing the second time.
//!
//! Bounds: 64 pairs a run, and the library's own (8 MiB a file, 64 members, 256
//! locks, 200,000 directory entries). Exit status 0 when the tree agrees with the
//! plan, 1 when the plan or the tree is refused, 2 on bad arguments or a failed
//! write to stdout.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use lgwks_deps::release_pins::{CutError, Release, cut, read_tree, write_tree};

/// The most `<package> <version>` pairs one run takes: a member each.
const MAX_PAIRS: usize = 64;

/// How to call the binary, printed with an argument error.
const USAGE: &str =
    "usage: release-pins [--root DIR] <package> <version> [<package> <version> ...]";

/// Why a run did not complete.
#[derive(Debug)]
enum Failure {
    /// No `<package> <version>` pair was given.
    NoPairs,
    /// A package has no version after it.
    OddPositionals,
    /// More than [`MAX_PAIRS`] pairs were given.
    TooManyPairs,
    /// An argument is not UTF-8.
    NotUtf8,
    /// `--root` has no directory after it.
    RootMissing,
    /// The plan or the tree was refused.
    Cut(CutError),
    /// A line could not be written to stdout.
    Output(io::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NoPairs => write!(formatter, "no <package> <version> pair given"),
            Self::OddPositionals => write!(formatter, "a package has no version after it"),
            Self::TooManyPairs => write!(formatter, "more than {MAX_PAIRS} pairs given"),
            Self::NotUtf8 => write!(formatter, "an argument is not UTF-8"),
            Self::RootMissing => write!(formatter, "--root has no directory after it"),
            Self::Cut(ref error) => write!(formatter, "{error}"),
            Self::Output(ref cause) => write!(formatter, "cannot write to stdout: {cause}"),
        }
    }
}

/// What the command line asks for.
struct Request {
    /// The repository root.
    root: PathBuf,
    /// The versions to cut, by package.
    plan: Vec<Release>,
}

/// Logs `failure` at the site that produced it, then hands it back as the `Err`.
fn fail<T>(failure: Failure, site: &'static str) -> Result<T, Failure> {
    lgwks_std::trace::debug!(error = ?failure, site, "release-pins refuses its arguments");
    Err(failure)
}

/// The request `arguments` make: an optional `--root` and the pairs.
fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Request, Failure> {
    let mut root = PathBuf::from(".");
    let mut positional: Vec<String> = Vec::new();
    let mut arguments = arguments;
    while let Some(argument) = arguments.next() {
        let Ok(text) = argument.into_string() else {
            return fail(Failure::NotUtf8, "parse");
        };
        if text == "--root" {
            let Some(directory) = arguments.next() else {
                return fail(Failure::RootMissing, "parse");
            };
            root = PathBuf::from(directory);
        } else if positional.len() >= MAX_PAIRS.saturating_mul(2) {
            return fail(Failure::TooManyPairs, "parse");
        } else {
            positional.push(text);
        }
    }
    if positional.is_empty() {
        return fail(Failure::NoPairs, "parse");
    }
    let mut plan = Vec::new();
    let mut rest = positional.into_iter();
    while let Some(package) = rest.next() {
        let Some(version) = rest.next() else {
            return fail(Failure::OddPositionals, "parse");
        };
        plan.push((package, version));
    }
    Ok(Request { root, plan })
}

/// Cuts the tree at the request's root and reports each file written.
fn run(request: &Request, out: &mut impl Write) -> Result<(), Failure> {
    let before = read_tree(&request.root).map_err(Failure::Cut)?;
    let after = cut(&before, &request.plan).map_err(Failure::Cut)?;
    let written = write_tree(&request.root, &before, &after).map_err(Failure::Cut)?;
    for label in &written {
        writeln!(out, "wrote {label}").map_err(Failure::Output)?;
    }
    writeln!(out, "release-pins: {} file(s) written", written.len()).map_err(Failure::Output)
}

fn main() -> ExitCode {
    let stderr = io::stderr();
    let mut err = stderr.lock();
    let request = match parse(std::env::args_os().skip(1)) {
        Ok(request) => request,
        Err(failure) => {
            if writeln!(err, "error: {failure}\n{USAGE}").is_err() {
                return ExitCode::from(2);
            }
            return ExitCode::from(2);
        }
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match run(&request, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Output(cause)) => {
            lgwks_std::trace::debug!(error = %cause, "release-pins cannot write to stdout");
            ExitCode::from(2)
        }
        Err(failure) => {
            if writeln!(err, "error: {failure}").is_err() {
                return ExitCode::from(2);
            }
            ExitCode::from(1)
        }
    }
}
