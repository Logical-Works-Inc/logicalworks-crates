//! `lgwks-ast scan [--json] [--rule NAME...] [--base REV] [PATH...]`: the
//! zero-gate source detectors (INV-SCAN-ZERO, #408) over every `.rs` file under
//! the paths named, narrowed to the detectors `--rule` names (#699), extended to
//! every `Cargo.toml` when ALLOW-SILENCE is among them, and held to the lines
//! added since `REV` when `--base` names one (ADR 0012).
//!
//! The five detectors of `lgwks_ast::scan` run through the checked parse, so a
//! file past the byte, node, depth or time bound is refused by name and counted,
//! never passed and never an abort. Nothing stops at the first problem: one run
//! names every finding and every refused file.
//!
//! The exit status is the verdict, and the two failures have two statuses
//! (#698): 0 when the tree is clean, 1 when findings stand against a tree every
//! file of which was read, and 2 when something could not be read, with or
//! without findings beside it. A caller mapping a status to a verdict therefore
//! never reads "the detectors found defects" as "the scan measured nothing".
//! `64` (EX_USAGE) is a command line the tool could not read: the caller's
//! mistake, not the tree's.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use lgwks_ast::hunks;
use lgwks_ast::scan::{Hit, Rule, ScanError, scan_manifest, scan_tree};
use lgwks_std::json::Value;

use super::{ReadingError, Wanted, files_under, is_manifest, object, read_bounded};

/// The status when findings stand against a tree every file of which was read.
const EXIT_FINDINGS: u8 = 1;

/// The status when at least one file could not be read (#698): the same code a
/// `script` verb uses for a refusal, and the one a CI engine already maps to
/// "not measured" rather than to a verdict.
const EXIT_UNREAD: u8 = 2;

/// One file's scan: its path as the caller named it, and what the detectors
/// found, or why the file could not be scanned at all.
struct ScanReading {
    /// The path as given on the command line, joined to the walk's relative path.
    path: PathBuf,
    /// The findings, or the refusal: a file the scan cannot read is never passed.
    outcome: Result<Vec<Hit>, Unscanned>,
}

/// Why a named file, root or base has no findings to report: each is a
/// refusal, never a pass.
#[derive(Debug)]
enum Unscanned {
    /// The file or root could not be read or walked.
    Unread(ReadingError),
    /// The detectors refused the file (bad syntax, a parse bound).
    Refused(ScanError),
    /// A manifest was named while no selected rule reads one.
    Manifest(PathBuf),
    /// The `--base` revision git could not diff against.
    Base {
        /// The revision as given.
        base: String,
        /// Why git could not read it.
        error: io::Error,
    },
}

impl fmt::Display for Unscanned {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unread(ref error) => write!(formatter, "{error}"),
            Self::Refused(ref error) => write!(formatter, "{error}"),
            Self::Manifest(ref path) => write!(
                formatter,
                "{} is a manifest, and only ALLOW-SILENCE reads one",
                path.display()
            ),
            Self::Base {
                ref base,
                ref error,
            } => write!(formatter, "--base {base}: {error}"),
        }
    }
}

/// The counts a scan reports.
struct Counts {
    /// Files read, whether or not they held a finding.
    files: usize,
    /// Findings across every file.
    findings: usize,
    /// Files the scan refused or could not read.
    refused: usize,
}

/// What the counts mean for the caller's verdict (#698): a tree the detectors
/// read and cleared, a tree they read and refused, or a scan that could not
/// read part of the tree. The third is not a verdict on the tree at all, which
/// is why it is its own status and not the second one with a note attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// Every file was read and nothing stands against them.
    Clean,
    /// Findings stand against a tree every file of which was read.
    Findings,
    /// At least one file could not be read, whatever else was found.
    Unread,
}

impl Verdict {
    /// The status this verdict exits with.
    fn exit(self) -> ExitCode {
        match self {
            Self::Clean => ExitCode::SUCCESS,
            Self::Findings => ExitCode::from(EXIT_FINDINGS),
            Self::Unread => ExitCode::from(EXIT_UNREAD),
        }
    }

    /// The verdict as the word the text and JSON forms print, so an agent
    /// reading a document and a script reading `$?` name the same thing.
    const fn word(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Findings => "findings",
            Self::Unread => "unread",
        }
    }
}

impl Counts {
    /// Count every reading.
    fn of(readings: &[ScanReading]) -> Self {
        let findings = readings
            .iter()
            .map(|reading| match reading.outcome {
                Ok(ref hits) => hits.len(),
                Err(_) => 0,
            })
            .sum();
        let refused = readings
            .iter()
            .filter(|reading| reading.outcome.is_err())
            .count();
        Self {
            files: readings.len(),
            findings,
            refused,
        }
    }

    /// What these counts say about the tree.
    const fn verdict(&self) -> Verdict {
        // An unread file outranks a finding: the finding is a fact about a file
        // that was read, while an unread file is the scan saying it does not
        // know what that file holds. Reporting the knowledge while the
        // ignorance is the larger fact would let a caller cache "defects found"
        // where it owes "not measured".
        if self.refused > 0 {
            Verdict::Unread
        } else if self.findings > 0 {
            Verdict::Findings
        } else {
            Verdict::Clean
        }
    }
}

/// Scan every Rust file the walk named as one set of module trees (#946): each
/// is read under the byte bound, then `scan_tree` judges them together, so a
/// file loaded only through test-only `mod` declarations is read as test code.
/// A file that could not be read is a refusal, listed first; the rest keep the
/// walk's order, and a file named twice is read once.
fn scan_files(paths: Vec<PathBuf>, rules: &[Rule]) -> Vec<ScanReading> {
    let mut sources = BTreeMap::new();
    let mut readings = Vec::new();
    let mut order = Vec::new();
    for path in paths {
        if sources.contains_key(&path) {
            continue;
        }
        match read_bounded(&path) {
            Ok(text) => {
                sources.insert(path.clone(), text);
                order.push(path);
            }
            Err(refusal) => readings.push(ScanReading {
                path,
                outcome: Err(Unscanned::Unread(refusal)),
            }),
        }
    }
    let mut judged = scan_tree(&sources, rules);
    for path in order {
        if let Some(found) = judged.remove(&path) {
            let outcome = found.map_err(Unscanned::Refused);
            readings.push(ScanReading { path, outcome });
        }
    }
    readings
}

/// Scan one manifest: read it under the byte bound, then read its lint tables.
///
/// A manifest that cannot be read is a refusal, not a pass, for the reason a
/// source file is: the scan exists to read what silences a lint, and a table it
/// never saw is one it cannot clear.
fn scan_manifest_file(path: PathBuf) -> ScanReading {
    let outcome = read_bounded(&path)
        .map_err(Unscanned::Unread)
        .map(|text| scan_manifest(&text));
    ScanReading { path, outcome }
}

/// Scan every file the walks (or the command line) named, with the reader that
/// owns each: a `Cargo.toml` is read for its lint tables, and the rest as Rust,
/// together, as module trees. The readings keep the order the files were named.
///
/// A manifest named on the command line while ALLOW-SILENCE is not selected has
/// no detector to read it with. It is refused by name, never read as Rust, which
/// it is not, and never passed unread.
fn scan_paths(paths: Vec<PathBuf>, rules: &[Rule], manifests: bool) -> Vec<ScanReading> {
    let (manifest_paths, rust_paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|path| is_manifest(path));
    let mut readings = scan_files(rust_paths, rules);
    for path in manifest_paths {
        readings.push(if manifests {
            scan_manifest_file(path)
        } else {
            ScanReading {
                outcome: Err(Unscanned::Manifest(path.clone())),
                path,
            }
        });
    }
    readings
}

/// What a scan judges: the detectors, and the revision whose added lines alone
/// are judged.
pub(super) struct Selection<'a> {
    /// The detectors to run.
    pub(super) rules: &'a [Rule],
    /// `--base`: keep only findings on lines added since this git revision, so a
    /// bar the older code does not meet yet holds every line a change writes.
    pub(super) base: Option<&'a str>,
}

/// Run `scan` over `roots`: findings on stdout one per line as
/// `path:line: [rule] evidence`, a refused file on stderr, then the summary.
///
/// Each root is walked once. A manifest is kept by that walk only when
/// ALLOW-SILENCE is selected, because a manifest carries lint levels and no other
/// rule reads one; a root that cannot be walked is one refusal naming the root.
/// With a base, a finding off the lines the change added is dropped, and a base
/// git cannot read is one refusal naming it: the scan never passes a change it
/// could not measure.
pub(super) fn run(
    roots: &[PathBuf],
    json: bool,
    selection: &Selection<'_>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<ExitCode> {
    let rules = selection.rules;
    let manifests = rules.contains(&Rule::AllowSilence);
    let mut named = Vec::new();
    let mut readings = Vec::new();
    for root in roots {
        match files_under(root, Wanted::Scan { manifests }) {
            Ok(files) => named.extend(files),
            Err(error) => readings.push(ScanReading {
                path: root.clone(),
                outcome: Err(Unscanned::Unread(error)),
            }),
        }
    }
    readings.extend(scan_paths(named, rules, manifests));
    if let Some(base) = selection.base {
        keep_added(base, &mut readings);
    }
    let counts = Counts::of(&readings);
    if json {
        write_json(&readings, &counts, out)?;
    } else {
        write_text(&readings, out, err)?;
        write_summary(&counts, out, err)?;
    }
    Ok(counts.verdict().exit())
}

/// Drop every finding off the lines added since `base`, read by the one diff
/// reader; a file the change did not touch keeps none. A base git cannot read
/// becomes one refusal naming it.
fn keep_added(base: &str, readings: &mut Vec<ScanReading>) {
    let added = match hunks::added_since(Path::new("."), base, "*") {
        Ok(added) => added,
        Err(error) => {
            readings.push(ScanReading {
                path: PathBuf::from(format!("--base {base}")),
                outcome: Err(Unscanned::Base {
                    base: base.to_owned(),
                    error,
                }),
            });
            return;
        }
    };
    for reading in readings.iter_mut() {
        let Ok(ref mut hits) = reading.outcome else {
            continue;
        };
        match added.get(&relative_name(&reading.path)) {
            Some(ranges) => hits.retain(|hit| {
                ranges
                    .iter()
                    .any(|&(first, last)| first <= hit.line() && hit.line() <= last)
            }),
            None => hits.clear(),
        }
    }
}

/// A walked path as git names it: `/`-separated, with no `.` component.
fn relative_name(path: &Path) -> String {
    path.components()
        .filter(|component| *component != Component::CurDir)
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The closing line: `OK` on stdout for a clean tree, `REFUSED` on stderr when
/// findings stand against a tree that was read, and `UNMEASURED` when part of
/// the tree could not be read. The word is the status in prose, so a reader of
/// the log and a reader of `$?` cannot come to different conclusions.
fn write_summary(counts: &Counts, out: &mut impl Write, err: &mut impl Write) -> io::Result<()> {
    match counts.verdict() {
        Verdict::Clean => writeln!(
            out,
            "OK  scan clean — {} files, zero findings",
            counts.files
        ),
        Verdict::Findings => writeln!(
            err,
            "REFUSED  scan: {} findings across {} files",
            counts.findings, counts.files
        ),
        Verdict::Unread => writeln!(
            err,
            "UNMEASURED  scan: {} of {} files could not be read; {} findings across the rest",
            counts.refused, counts.files, counts.findings
        ),
    }
}

/// The human form of a scan: one line per finding, one per refused file.
fn write_text(
    readings: &[ScanReading],
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    for reading in readings {
        match reading.outcome {
            Ok(ref hits) => {
                for hit in hits {
                    writeln!(
                        out,
                        "{}:{}: [{}] {}",
                        reading.path.display(),
                        hit.line(),
                        hit.rule(),
                        hit.snippet()
                    )?;
                }
            }
            Err(ref failure) => writeln!(err, "scan error: {failure}")?,
        }
    }
    Ok(())
}

/// The agent form of a scan: one JSON document on stdout.
fn write_json(readings: &[ScanReading], counts: &Counts, out: &mut impl Write) -> io::Result<()> {
    let mut found = Vec::new();
    let mut refused = Vec::new();
    for reading in readings {
        let path = reading.path.display().to_string();
        match reading.outcome {
            Ok(ref hits) => {
                for hit in hits {
                    found.push(object(vec![
                        ("path", Value::from(path.as_str())),
                        ("line", Value::from(hit.line())),
                        ("rule", Value::from(hit.rule())),
                        ("snippet", Value::from(hit.snippet())),
                    ]));
                }
            }
            Err(ref failure) => refused.push(object(vec![
                ("path", Value::from(path.as_str())),
                ("message", Value::from(failure.to_string())),
            ])),
        }
    }
    let document = object(vec![
        ("verb", Value::from("scan")),
        ("verdict", Value::from(counts.verdict().word())),
        ("files", Value::from(counts.files)),
        ("findings", Value::from(counts.findings)),
        ("refused", Value::from(counts.refused)),
        ("hits", Value::Array(found)),
        ("unscanned", Value::Array(refused)),
    ]);
    writeln!(out, "{document}")
}
