//! `lgwks-ast scan [--json] [--rule NAME...] [--base REV] [PATH...]`: the
//! zero-gate source detectors (INV-SCAN-ZERO, #408) over every `.rs` file under
//! the paths named, narrowed to the detectors `--rule` names (#699), extended to
//! every `Cargo.toml` when ALLOW-SILENCE is among them, and held to the lines
//! added since `REV` when `--base` names one (ADR 0012).
//!
//! The files are scanned as one tree: a file only test-only `mod` declarations
//! load is test code, and the error rules pass it over (#946). A shipped file the
//! scan did not read may load any other, so beside one nothing is passed over.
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

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf, absolute};
use std::process::ExitCode;

use lgwks_ast::hunks;
use lgwks_ast::scan::{Hit, Rule, scan_tree};
use lgwks_std::json::Value;

use super::{Wanted, files_under, is_manifest, object, read_bounded};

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
    outcome: Result<Vec<Hit>, String>,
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

/// Scan every path the walks (or the command line) named as one tree, so a file
/// only test-only `mod` declarations load is read as test code (#946). A path is
/// answered in the order it was named, and one already refused stays so.
///
/// Each file is read under the byte bound, and one that cannot be read is a
/// refusal, not a pass. The manifests name the crate roots whatever the rules
/// are, so the scan also reads the nearest one above each root; `manifests` is
/// whether they are scanned and answered for too. Second is the file that kept
/// test code from being passed over, if one did.
fn scan_paths(
    named: Vec<Result<PathBuf, ScanReading>>,
    above: BTreeSet<PathBuf>,
    rules: &[Rule],
    manifests: bool,
) -> (Vec<ScanReading>, Option<PathBuf>) {
    let mut unread = BTreeMap::new();
    let files = named.iter().flatten().cloned().chain(above).map(|path| {
        let text = match read_bounded(&path) {
            Ok(text) => Some(text),
            Err(refusal) => {
                unread.insert(path.clone(), refusal.to_string());
                None
            }
        };
        (path, text)
    });
    let (scanned, blamed) = scan_tree(files, rules);
    let mut scanned = scanned.into_iter();
    let mut readings = Vec::with_capacity(named.len());
    for entry in named {
        let path = match entry {
            Ok(path) => path,
            Err(refused) => {
                readings.push(refused);
                continue;
            }
        };
        let outcome = match unread.get(&path) {
            Some(refusal) => Err(refusal.clone()),
            None => match scanned.next() {
                Some((_, outcome)) => outcome.map_err(|refusal| refusal.to_string()),
                None => Err(format!("{}: the scan gave no answer", path.display())),
            },
        };
        if manifests || outcome.is_err() || !is_manifest(&path) {
            readings.push(ScanReading { path, outcome });
        }
    }
    (readings, blamed)
}

/// The nearest `Cargo.toml` above `root` on the disk, when `root` has none of
/// its own: a scan of `src` alone, or from inside it, still learns which of its
/// files are crate roots. One that may be there counts, and reading it decides.
///
/// # Errors
///
/// The error of a working directory the system cannot name.
fn manifest_above(root: &Path) -> io::Result<Option<PathBuf>> {
    let is_there = |manifest: &PathBuf| match std::fs::metadata(manifest) {
        Ok(_) => true,
        Err(cause) => !matches!(
            cause.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
    };
    if is_there(&root.join("Cargo.toml")) {
        return Ok(None);
    }
    let from = resolved(root)?;
    let mut manifests = from.ancestors().skip(1).map(|dir| dir.join("Cargo.toml"));
    Ok(manifests.find(is_there))
}

/// The absolute path of `path`, with each `..` taking back the part before it.
///
/// # Errors
///
/// The error of a working directory the system cannot name.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    let mut parts = PathBuf::new();
    for part in absolute(path)?.components() {
        if part == Component::ParentDir {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    Ok(parts)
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
/// Each root is walked once, for sources and manifests. A manifest is judged only
/// when ALLOW-SILENCE is selected, because no other rule reads one; a root that
/// cannot be walked is one refusal naming the root.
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
    let mut above = BTreeSet::new();
    for root in roots {
        match manifest_above(root) {
            Ok(manifest) => above.extend(manifest),
            // One that cannot be read may name any file a crate root.
            Err(cause) => {
                lgwks_std::trace::warn!(%cause, root = %root.display(), "no manifest looked for");
                above.insert(root.join("Cargo.toml"));
            }
        }
        // Only ALLOW-SILENCE reads a manifest, so one named by itself without
        // it is refused: never read as Rust, and never passed unread.
        if !manifests && is_manifest(root) && root.is_file() {
            named.push(Err(ScanReading {
                outcome: Err(format!(
                    "{} is a manifest, and only ALLOW-SILENCE reads one",
                    root.display()
                )),
                path: root.clone(),
            }));
            continue;
        }
        match files_under(root, Wanted::Scan) {
            Ok(files) => named.extend(files.into_iter().map(Ok)),
            Err(error) => named.push(Err(ScanReading {
                path: root.clone(),
                outcome: Err(error.to_string()),
            })),
        }
    }
    let (mut readings, blamed) = scan_paths(named, above, rules, manifests);
    if let Some(file) = blamed {
        writeln!(
            err,
            "scan note: test code in files of its own is judged too, because {} may load a file the scan did not read",
            file.display()
        )?;
    }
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
/// becomes one refusal naming it, and so does each file outside the working
/// directory, from which git names files down.
fn keep_added(base: &str, readings: &mut Vec<ScanReading>) {
    let added = match hunks::added_since(Path::new("."), base, "*") {
        Ok(added) => added,
        Err(error) => {
            readings.push(ScanReading {
                path: PathBuf::from(format!("--base {base}")),
                outcome: Err(format!("--base {base}: {error}")),
            });
            return;
        }
    };
    for reading in readings.iter_mut() {
        let Ok(ref mut hits) = reading.outcome else {
            continue;
        };
        let Some(name) = relative_name(&reading.path) else {
            reading.outcome = Err(format!(
                "{}: outside the working directory, where --base reads no change",
                reading.path.display()
            ));
            continue;
        };
        match added.get(&name) {
            Some(ranges) => hits.retain(|hit| {
                ranges
                    .iter()
                    .any(|&(first, last)| first <= hit.line() && hit.line() <= last)
            }),
            None => hits.clear(),
        }
    }
}

/// A walked path as git names it: `/`-separated, from the working directory
/// down, or `None` for a path that is not below it. Links are followed on both
/// sides, because git names a file by where it is.
fn relative_name(path: &Path) -> Option<String> {
    let real = std::fs::canonicalize(path);
    let (real, cwd) = match (real, std::fs::canonicalize(".")) {
        (Ok(real), Ok(cwd)) => (real, cwd),
        (Err(cause), _) | (_, Err(cause)) => {
            lgwks_std::trace::warn!(%cause, path = %path.display(), "no path to compare");
            return None;
        }
    };
    let names = real.strip_prefix(cwd).ok()?.components();
    let names: Vec<_> = names
        .map(|name| name.as_os_str().to_string_lossy())
        .collect();
    Some(names.join("/"))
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
                ("message", Value::from(failure.as_str())),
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
