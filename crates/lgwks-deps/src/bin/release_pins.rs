//! `release-pins`: cut a release in one command.
//!
//! ```text
//! release-pins [--root DIR] [--restart PACKAGE] <package> <version> [<package> <version> ...]
//! ```
//!
//! `--restart PACKAGE` lets that one package's version go lower, for a package a
//! rename restarted (ADR 0052: `lgwks_runtime` began again at 0.1.0); every other
//! package in the plan, and every other check, holds as in a cut.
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
//! locks, 200,000 directory entries). The walk skips every dot-directory and
//! every directory that holds a `.git` entry, so a nested checkout is never read
//! or written.
//!
//! Exit status, whatever stderr can take:
//!
//! | Code | Meaning |
//! |---|---|
//! | 0 | the tree agrees with the plan |
//! | 1 | the plan or the tree was refused |
//! | 2 | bad arguments |
//! | 3 | stdout failed after the files were written |

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use lgwks_deps::release_pins::{CutError, Release, cut, read_tree, restart, write_tree};

/// The most `<package> <version>` pairs one run takes: a member each.
const MAX_PAIRS: usize = 64;

/// How to call the binary, printed with an argument error.
const USAGE: &str = "usage: release-pins [--root DIR] [--restart PACKAGE] <package> <version> \
                     [<package> <version> ...]";

/// What to do after an I/O error: files written before it stay written, and
/// cargo refuses `--locked` on the half-cut tree.
const RECOVERY: &str = "files written before the error stay written; run the same plan again with \
                        the built target/debug/release-pins, as `cargo run --locked` refuses a half-cut tree";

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
    /// `--restart` has no package after it.
    RestartMissing,
    /// `--restart` names a package the plan does not move.
    RestartUnplanned(String),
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
            Self::RestartMissing => write!(formatter, "--restart has no package after it"),
            Self::RestartUnplanned(ref package) => {
                write!(
                    formatter,
                    "--restart {package} names no package the plan moves"
                )
            }
            Self::Cut(ref error @ CutError::Io { .. }) => {
                write!(formatter, "{error}\n{RECOVERY}")
            }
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
    /// The one package a rename restarted, whose version may go lower.
    restarted: Option<String>,
}

/// Logs `failure` at the site that produced it, then hands it back as the `Err`.
fn fail<T>(failure: Failure, site: &'static str) -> Result<T, Failure> {
    lgwks_std::trace::debug!(error = ?failure, site, "release-pins refuses its arguments");
    Err(failure)
}

/// The request `arguments` make: an optional `--root`, an optional
/// `--restart PACKAGE` and the pairs.
fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Request, Failure> {
    let mut root = PathBuf::from(".");
    let mut restarted = None;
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
        } else if text == "--restart" {
            let Some(package) = arguments.next() else {
                return fail(Failure::RestartMissing, "parse");
            };
            let Ok(package) = package.into_string() else {
                return fail(Failure::NotUtf8, "parse");
            };
            restarted = Some(package);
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
    if let Some(ref package) = restarted
        && !plan.iter().any(|step| step.0 == *package)
    {
        return fail(Failure::RestartUnplanned(package.clone()), "parse");
    }
    Ok(Request {
        root,
        plan,
        restarted,
    })
}

/// Cuts the tree at the request's root and reports each file written.
fn run(request: &Request, out: &mut impl Write) -> Result<(), Failure> {
    let before = read_tree(&request.root).map_err(Failure::Cut)?;
    let after = match request.restarted {
        Some(ref package) => restart(&before, &request.plan, package),
        None => cut(&before, &request.plan),
    }
    .map_err(Failure::Cut)?;
    let written = write_tree(&request.root, &before, &after).map_err(Failure::Cut)?;
    for label in &written {
        writeln!(out, "wrote {label}").map_err(Failure::Output)?;
    }
    writeln!(out, "release-pins: {} file(s) written", written.len()).map_err(Failure::Output)
}

impl Failure {
    /// The exit status of a run this failure ended; it never depends on whether
    /// stderr could take the report.
    const fn code(&self) -> u8 {
        match *self {
            Self::Cut(_) => 1,
            Self::NoPairs
            | Self::OddPositionals
            | Self::TooManyPairs
            | Self::NotUtf8
            | Self::RootMissing
            | Self::RestartMissing
            | Self::RestartUnplanned(_) => 2,
            Self::Output(_) => 3,
        }
    }
}

/// Tells stderr why the run ended, with the usage after a bad command line. A
/// stderr that cannot take it changes no exit status, so the cause is logged.
fn report(err: &mut impl Write, failure: &Failure) {
    let written = if failure.code() == 2 {
        writeln!(err, "error: {failure}\n{USAGE}")
    } else {
        writeln!(err, "error: {failure}")
    };
    if let Err(cause) = written {
        lgwks_std::trace::debug!(error = %cause, "release-pins cannot write to stderr");
    }
}

fn main() -> ExitCode {
    let outcome = parse(std::env::args_os().skip(1)).and_then(|request| {
        let stdout = io::stdout();
        run(&request, &mut stdout.lock())
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            report(&mut io::stderr().lock(), &failure);
            ExitCode::from(failure.code())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Failure, RECOVERY};
    use lgwks_deps::release_pins::CutError;
    use std::io;
    use std::path::PathBuf;

    /// A refusal found before any replace says nothing was written and carries no
    /// recovery advice; only a failed write is followed by the recovery line.
    #[test]
    fn release_pins_changed_says_nothing_was_written_and_only_io_carries_recovery() {
        let changed = Failure::Cut(CutError::Changed {
            label: "Cargo.toml".to_owned(),
        })
        .to_string();
        assert_eq!(
            changed,
            "Cargo.toml changed after it was read; nothing was written, run the plan again"
        );
        assert!(!changed.contains(RECOVERY), "{changed}");
        let torn = Failure::Cut(CutError::Io {
            path: PathBuf::from("Cargo.toml"),
            cause: io::Error::other("disk full"),
        })
        .to_string();
        assert!(torn.ends_with(RECOVERY), "{torn}");
        let locked = Failure::Cut(CutError::Locked {
            path: PathBuf::from(".release-pins.lock"),
        })
        .to_string();
        assert!(!locked.contains(RECOVERY), "{locked}");
    }
}
