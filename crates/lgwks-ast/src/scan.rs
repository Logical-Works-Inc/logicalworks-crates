//! `scan` owns the zero-gate source detectors and enforces INV-SCAN-ZERO: a
//! file this workspace ships carries no silenced error, no unlogged error
//! return, no lint allowance, no overlong try chain, and no paraphrase
//! docstring.
//!
//! ALLOW-SILENCE reads every way a lint is silenced, in source and in a
//! manifest: `allow` and `expect` at any level, a rustc lint, a tool lint, a
//! group, `cfg_attr(.., allow(..))`, any of them spelled with raw identifiers or
//! written inside a `macro_rules!` body or a macro's arguments, and a package's
//! `[lints]` table (#699, #758). It also names the two places a silence can hide
//! from a walk of `.rs` files: a silencing list it cannot read, and an
//! `include!` or `#[path]` of a file that is not `.rs`. [`scan_manifest`] is the
//! manifest half, because a lint lowered for a whole package is the same act as
//! an attribute written once per item.
//!
//! [`scan_source_with`] runs a selection of [`Rule`]s and [`scan_source`] runs
//! [`Rule::ALL`], so a consumer that gates one class of defect selects it by
//! name and pays for one parse (#699). [`Rule::OPT_IN`] holds the detectors a
//! whole scan leaves out and a caller names: missing-example, the public item
//! whose doc shows no call to copy, which the gate holds to the lines a change
//! adds (ADR 0012); raw-process, a process `Command` built by hand where the
//! `Supervisor` belongs (#1160); and unlogged-err-raise, which reads the
//! spellings of a returned failure that unlogged-err-return does not (ADR 0135).
//!
//! [`scan_tree`] scans files together, so one that only test-only `mod`
//! declarations load is read as test code (#946).
//!
//! # Examples
//!
//! ```
//! use lgwks_ast::scan::{Rule, scan_source, scan_source_with};
//!
//! let source = "/// Adds one.\npub fn bump(x: u8) -> u8 { x + 1 }\n";
//! assert!(scan_source(source, "lib.rs")?.is_empty());
//! let hits = scan_source_with(source, "lib.rs", &Rule::OPT_IN)?;
//! assert_eq!(hits.len(), 1);
//! assert_eq!(hits.first().map(|hit| hit.rule()), Some("missing-example"));
//! # Ok::<(), lgwks_ast::scan::ScanError>(())
//! ```
//!
//! The detectors read Rust through the one parser, [`crate::try_parse`], so the
//! gate and structural inspection cannot disagree about a file, and the gate
//! inherits the parser's bounds: a source past the byte ceiling, a tree past the
//! node or depth bound, and a parse past its deadline are typed refusals
//! ([`crate::scan::ScanError::Refused`]), never an abort. They replace five `syn::visit`
//! detectors (ADR 0001, #408) and answer the same verdicts: the rule names, the
//! evidence text, the thresholds and the exemptions are the reference
//! implementation's, held to an independent model by `sim_scan_detectors`.
//!
//! DIVERGENCE (cfg atom keys): the reference implementation keys SAT atoms by
//! token-stream text via `quote::ToTokens`. This port keys them by structural
//! rendering, which is canonical where token text is incidental (whitespace,
//! trailing commas). Both sides of every comparison use the same function, so
//! verdicts agree.
//!
//! [`scan_manifest`]: crate::scan::scan_manifest
//! [`scan_source_with`]: crate::scan::scan_source_with
//! [`scan_source`]: crate::scan::scan_source
//! [`scan_tree`]: crate::scan::scan_tree
//! [`Rule`]: crate::scan::Rule
//! [`Rule::ALL`]: crate::scan::Rule::ALL
//! [`Rule::OPT_IN`]: crate::scan::Rule::OPT_IN

mod allow;
mod binding;
mod cfg;
mod chain;
mod doc;
mod example;
mod manifest;
mod raw_process;
mod swallow;
mod syntax;
mod tree;
mod unlogged;

pub use manifest::scan_manifest;

use std::error::Error;
use std::fmt;
use std::ops::{Range, RangeInclusive};
use std::path::{Path, PathBuf};

use tree_sitter::Node;

use crate::{Language, ParseError, Parsed, try_parse};

/// One detector finding, in the shape CI printers already read.
///
/// Non-exhaustive because the detectors are its only constructors: a downstream
/// consumer must destructure a `Hit` with `..`, so a later evidence field cannot
/// be added by a caller and cannot break one either.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::scan_source;
///
/// let source = "pub fn f() -> Option<u8> { let _ = \"1\".parse::<u8>(); None }\n";
/// for hit in scan_source(source, "lib.rs")? {
///     println!("lib.rs:{}: [{}] {}", hit.line(), hit.rule(), hit.snippet());
/// }
/// # Ok::<(), lgwks_ast::scan::ScanError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hit {
    /// Detector rule name, verbatim (`ERROR-SWALLOW`, `unlogged-err-return`,
    /// `ALLOW-SILENCE`, `long-try-chain`, `tautological-doc`).
    rule: &'static str,
    /// 1-based line number.
    line: usize,
    /// Human-readable evidence.
    snippet: String,
}

impl Hit {
    /// A finding of `rule` at `line`.
    fn new(rule: &'static str, line: usize, snippet: String) -> Self {
        Self {
            rule,
            line,
            snippet,
        }
    }

    /// The detector rule name, verbatim.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::{Rule, scan_source_with};
    ///
    /// let hits = scan_source_with("pub fn f() {}\n", "lib.rs", &Rule::OPT_IN)?;
    /// assert_eq!(hits.first().map(|hit| hit.rule()), Some(Rule::MissingExample.name()));
    /// # Ok::<(), lgwks_ast::scan::ScanError>(())
    /// ```
    #[must_use]
    pub const fn rule(&self) -> &'static str {
        self.rule
    }

    /// The 1-based line the finding was observed on.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::{Rule, scan_source_with};
    ///
    /// let hits = scan_source_with("\n\npub fn f() {}\n", "lib.rs", &Rule::OPT_IN)?;
    /// assert_eq!(hits.first().map(|hit| hit.line()), Some(3));
    /// # Ok::<(), lgwks_ast::scan::ScanError>(())
    /// ```
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The human-readable evidence the detector read at that line.
    ///
    /// Borrowed, so a consumer renders a finding without being able to edit what
    /// it was shown.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::{Rule, scan_source_with};
    ///
    /// let hits = scan_source_with("pub fn f() {}\n", "lib.rs", &Rule::OPT_IN)?;
    /// assert!(hits.first().is_some_and(|hit| hit.snippet().starts_with("pub fn f")));
    /// # Ok::<(), lgwks_ast::scan::ScanError>(())
    /// ```
    #[must_use]
    pub fn snippet(&self) -> &str {
        &self.snippet
    }
}

/// Why a file could not be scanned. A file the scan cannot read is a refusal,
/// not a pass: a gate that passes what it cannot read reports success for the
/// one condition it exists to catch.
///
/// Non-exhaustive so a caller cannot treat a future failure mode as impossible
/// by matching every variant.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::{ScanError, scan_source};
///
/// match scan_source("fn broken( {", "lib.rs") {
///     Err(ScanError::Unparseable { path, cause }) => println!("{path}: {cause}"),
///     Err(refusal) => println!("refused: {refusal}"),
///     Ok(hits) => println!("{} findings", hits.len()),
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScanError {
    /// The file is not parseable Rust, or could not be read at all.
    Unparseable {
        /// File that could not be parsed.
        path: String,
        /// The parse failure, with the line of the first damage when there is one.
        cause: String,
    },
    /// The checked parse refused the file for a bound it holds, not for its
    /// syntax: the byte ceiling, the node budget, the depth bound
    /// ([`ParseError::AstTooDeep`]) or the deadline.
    Refused {
        /// File that was refused.
        path: String,
        /// The bound, as the parser reports it.
        refusal: ParseError,
    },
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unparseable {
                ref path,
                ref cause,
            } => write!(formatter, "{path}: cannot parse Rust: {cause}"),
            Self::Refused {
                ref path,
                ref refusal,
            } => write!(
                formatter,
                "{path}: refused before any detector ran: {refusal}"
            ),
        }
    }
}

impl Error for ScanError {}

/// One detector the scan can run, named by the rule its findings carry.
///
/// A consumer that wants one class of defect — a CI lane for swallowed errors
/// only, say — selects it here rather than post-filtering strings out of a
/// whole-file scan, so the rule set is the contract and a rule rename breaks a
/// build instead of silently matching nothing (#699).
///
/// Non-exhaustive so a later rule cannot break a caller that matches every
/// variant today.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::{Rule, scan_source_with};
///
/// let rule = Rule::from_name("long-try-chain").ok_or("no such detector")?;
/// let hits = scan_source_with("fn f() {}\n", "lib.rs", &[rule])?;
/// assert!(hits.is_empty());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Rule {
    /// `ERROR-SWALLOW`: an error value that nothing reads.
    SwallowedError,
    /// `unlogged-err-return`: a `return Err(..)` whose failure no log carries.
    UnloggedError,
    /// `ALLOW-SILENCE`: a lint silenced, in source or in a manifest.
    AllowSilence,
    /// `long-try-chain`: more `?` in one statement than the bound allows.
    LongTryChain,
    /// `tautological-doc`: a docstring that restates its own name.
    TautologicalDoc,
    /// `missing-example`: a public library item whose doc opens no code
    /// block. Opt-in ([`Rule::OPT_IN`]): a whole scan leaves it out.
    MissingExample,
    /// `raw-process`: a `std` or `tokio` process `Command` built by hand, in
    /// test code too, where a `ProcessSpec` for the `lgwks_runtime` `Supervisor`
    /// belongs (#1160). Opt-in: the crates that own process starts pass the
    /// zero gate, and a consumer's gate selects it.
    RawProcess,
    /// `unlogged-err-raise`: the same failure in every other spelling, an
    /// `Err(..)?`, a tail `Err(..)` and a `.map_err(..)` that builds one (#946).
    /// Opt-in: select it with [`Rule::UnloggedError`] to read every spelling.
    UnloggedRaise,
}

impl Rule {
    /// Every detector a whole scan runs, in the order the scan runs them.
    /// Findings are ordered by line and then by rule name, whatever order the
    /// rules were selected in.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::{Rule, scan_source, scan_source_with};
    ///
    /// let source = "fn f() {}\n";
    /// assert_eq!(scan_source(source, "lib.rs")?, scan_source_with(source, "lib.rs", &Rule::ALL)?);
    /// # Ok::<(), lgwks_ast::scan::ScanError>(())
    /// ```
    pub const ALL: [Self; 5] = [
        Self::SwallowedError,
        Self::UnloggedError,
        Self::AllowSilence,
        Self::LongTryChain,
        Self::TautologicalDoc,
    ];

    /// The detectors a whole scan leaves out and a caller selects by name. Each
    /// holds a bar the code written before it does not meet yet, so the gate
    /// runs it over the lines a change adds rather than over the whole tree.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::{Rule, scan_source_with};
    ///
    /// let documented = "/// Adds one.\n///\n/// ```\n/// assert_eq!(bump(1), 2);\n/// ```\npub fn bump(x: u8) -> u8 { x + 1 }\n";
    /// assert!(scan_source_with(documented, "lib.rs", &Rule::OPT_IN)?.is_empty());
    /// # Ok::<(), lgwks_ast::scan::ScanError>(())
    /// ```
    pub const OPT_IN: [Self; 3] = [Self::MissingExample, Self::RawProcess, Self::UnloggedRaise];

    /// The rule name a finding of this detector carries, verbatim.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::Rule;
    ///
    /// assert_eq!(Rule::MissingExample.name(), "missing-example");
    /// assert_eq!(Rule::AllowSilence.name(), "ALLOW-SILENCE");
    /// ```
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SwallowedError => "ERROR-SWALLOW",
            Self::UnloggedError => "unlogged-err-return",
            Self::AllowSilence => "ALLOW-SILENCE",
            Self::LongTryChain => "long-try-chain",
            Self::TautologicalDoc => "tautological-doc",
            Self::MissingExample => "missing-example",
            Self::RawProcess => "raw-process",
            Self::UnloggedRaise => "unlogged-err-raise",
        }
    }

    /// Whether the detector judges test code too: a lint silenced and a process
    /// started by hand are defects there, and an error dropped is not.
    const fn judges_test_code(self) -> bool {
        match self {
            Self::AllowSilence | Self::RawProcess => true,
            Self::SwallowedError
            | Self::UnloggedError
            | Self::LongTryChain
            | Self::TautologicalDoc
            | Self::MissingExample
            | Self::UnloggedRaise => false,
        }
    }

    /// The detector a rule name selects, from [`Rule::ALL`] or
    /// [`Rule::OPT_IN`], or `None` for a name no detector reports.
    ///
    /// Case-insensitive because a command line is typed by hand and the
    /// capitalisation of a rule name is not a fact a caller should have to
    /// remember.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::Rule;
    ///
    /// assert_eq!(Rule::from_name("allow-silence"), Some(Rule::AllowSilence));
    /// assert_eq!(Rule::from_name("missing-example"), Some(Rule::MissingExample));
    /// assert_eq!(Rule::from_name("no-such-rule"), None);
    /// ```
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .chain(Self::OPT_IN.iter())
            .copied()
            .find(|rule| rule.name().eq_ignore_ascii_case(name))
    }
}

/// One item that exists only in test builds, from [`test_only_spans`]: its
/// bytes and its 1-based inclusive lines, from its first outer attribute to its
/// last byte.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::test_only_spans;
/// use lgwks_ast::{Language, try_parse};
///
/// let source = "fn run() {}\n#[cfg(test)]\nmod tests {}\n";
/// let parsed = try_parse(source, Language::Rust)?;
/// let spans = test_only_spans(&parsed);
/// assert_eq!(spans.iter().map(|span| span.lines()).collect::<Vec<_>>(), [2..=3]);
/// assert_eq!(spans.iter().map(|span| span.bytes()).collect::<Vec<_>>(), [12..source.len() - 1]);
/// # Ok::<(), lgwks_ast::ParseError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSpan {
    /// The item's bytes in the parsed source.
    bytes: Range<usize>,
    /// The item's lines, counted from 1.
    lines: RangeInclusive<usize>,
}

impl TestSpan {
    /// The item's bytes in the parsed source: blank them to read what ships
    /// beside a test item on the same line.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::test_only_spans;
    /// use lgwks_ast::{Language, try_parse};
    ///
    /// let source = "use a::B; #[test] fn t() {}";
    /// let parsed = try_parse(source, Language::Rust)?;
    /// let bytes: Vec<_> = test_only_spans(&parsed).iter().map(|span| span.bytes()).collect();
    /// assert_eq!(bytes, [10..source.len()]);
    /// # Ok::<(), lgwks_ast::ParseError>(())
    /// ```
    #[must_use]
    pub fn bytes(&self) -> Range<usize> {
        self.bytes.clone()
    }

    /// The item's lines, counted from 1 and inclusive: exempt them from a rule
    /// that reads only shipped code.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_ast::scan::test_only_spans;
    /// use lgwks_ast::{Language, try_parse};
    ///
    /// let parsed = try_parse("#![cfg(test)]\nfn t() {}\n", Language::Rust)?;
    /// let lines: Vec<_> = test_only_spans(&parsed).iter().map(|span| span.lines()).collect();
    /// assert_eq!(lines, [1..=2]);
    /// # Ok::<(), lgwks_ast::ParseError>(())
    /// ```
    #[must_use]
    pub fn lines(&self) -> RangeInclusive<usize> {
        self.lines.clone()
    }
}

/// The items of a parsed Rust source that exist only in test builds, in source
/// order: the estate's one test-code rule, which the error detectors skip by.
///
/// An item is test code when its attributes hold `#[test]`, `#[test_case]`,
/// `#[rstest]`, or a `#[cfg(..)]` that no build without `test` satisfies,
/// decided by exhaustive SAT over at most 12 other atoms; past that, or for a
/// predicate that does not parse, the item is read as shipped. An inner
/// `#![cfg(test)]` gates the whole file at its top and its module inside one.
/// The caller parses, so its deadline and its [`crate::ParseError`] stay its
/// own and the source is parsed once. A tree that is not Rust has no Rust test
/// items, so it answers no spans.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::test_only_spans;
/// use lgwks_ast::{Language, try_parse};
///
/// let source = "#[cfg(all(test, unix))]\nfn helper() {}\n#[cfg(not(test))]\nfn shipped() {}\n";
/// let parsed = try_parse(source, Language::Rust)?;
/// let lines: Vec<_> = test_only_spans(&parsed).iter().map(|span| span.lines()).collect();
/// assert_eq!(lines, [1..=2]);
/// # Ok::<(), lgwks_ast::ParseError>(())
/// ```
#[must_use]
pub fn test_only_spans(parsed: &Parsed) -> Vec<TestSpan> {
    let root = parsed.root();
    if root.kind() != "source_file" {
        return Vec::new();
    }
    // The document's own text: the root node starts after any leading
    // whitespace, so its text is shorter than the source its offsets index.
    let source = root.get_doc().src.as_str();
    cfg::test_only_spans(source, root.get_inner_node())
}

/// Scans one Rust source text with the five detectors of [`Rule::ALL`],
/// ordered by line.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::scan_source;
///
/// let hits = scan_source("#[allow(dead_code)]\nfn unused() {}\n", "lib.rs")?;
/// assert_eq!(hits.first().map(|hit| hit.rule()), Some("ALLOW-SILENCE"));
/// # Ok::<(), lgwks_ast::scan::ScanError>(())
/// ```
///
/// # Errors
///
/// [`ScanError::Unparseable`] when the text is not Rust, and
/// [`ScanError::Refused`] when it is past a bound of the checked parse.
pub fn scan_source(source: &str, path: &str) -> Result<Vec<Hit>, ScanError> {
    scan_source_with(source, path, &Rule::ALL)
}

/// Scans one Rust source text with `rules` and no other detector, ordered by
/// line.
///
/// A rule named twice runs once: the selection is deduplicated before any
/// detector runs, so a caller that concatenates rule lists cannot make a file
/// cost twice the work or report a finding twice. The text is parsed once
/// whatever is selected, so a narrow selection costs no extra parse.
///
/// # Examples
///
/// ```
/// use lgwks_ast::scan::{Rule, scan_source_with};
///
/// let source = "#[allow(dead_code)]\npub fn unused() {}\n";
/// let hits = scan_source_with(source, "lib.rs", &[Rule::MissingExample])?;
/// let rules: Vec<&str> = hits.iter().map(|hit| hit.rule()).collect();
/// assert_eq!(rules, ["missing-example"]);
/// # Ok::<(), lgwks_ast::scan::ScanError>(())
/// ```
///
/// # Errors
///
/// [`ScanError::Unparseable`] when the text is not Rust, and
/// [`ScanError::Refused`] when it is past a bound of the checked parse.
pub fn scan_source_with(source: &str, path: &str, rules: &[Rule]) -> Result<Vec<Hit>, ScanError> {
    let parsed =
        try_parse(source, Language::Rust).map_err(|refusal| refused(source, path, refusal))?;
    Ok(detect(source, path, parsed.root().get_inner_node(), rules))
}

/// Run `rules`, each once, over one parsed file: the findings ordered by line.
fn detect(source: &str, path: &str, root: Node<'_>, rules: &[Rule]) -> Vec<Hit> {
    let mut selected = rules.to_vec();
    selected.sort_unstable();
    selected.dedup();
    let mut hits = Vec::new();
    for rule in selected {
        match rule {
            Rule::SwallowedError => swallow::detect(source, root, &mut hits),
            Rule::UnloggedError => unlogged::returned(source, root, &mut hits),
            Rule::AllowSilence => allow::detect(source, root, &mut hits),
            Rule::LongTryChain => chain::detect(source, root, &mut hits),
            Rule::TautologicalDoc => doc::detect(source, root, &mut hits),
            Rule::MissingExample => example::detect(source, path, root, &mut hits),
            Rule::RawProcess => raw_process::detect(source, root, &mut hits),
            Rule::UnloggedRaise => unlogged::raised(source, root, &mut hits),
        }
    }
    hits.sort_by(|left, right| (left.line, left.rule).cmp(&(right.line, right.rule)));
    hits
}

/// Each file with a text, and its findings or why it could not be read.
type Scanned = Vec<(PathBuf, Result<Vec<Hit>, ScanError>)>;

/// Scans the files of a tree together with `rules`, so a file only test-only
/// `mod` declarations load is read as the test code it is (#946).
///
/// Each item is a path and its text, or `None` for a file that could not be
/// read. The list answered holds one entry for each file with a text, in the order
/// given. Such a test-only file (`#[cfg(test)] #[path = "sim.rs"] mod sim;`, or
/// any module under one) keeps only the findings of the rules that read test
/// code; every other file keeps what [`scan_source_with`] finds in it. A file
/// that also ships, by a second `mod`, an `include!` or as a crate root, is
/// judged. So is every file when shipped code loads one that could not be read
/// or parsed, or that is not among the items and is on the disk, because that one
/// may load any other. The path answered beside the list, an absolute one, is the
/// file it is loaded from, when that is why test code was judged.
/// Give a file held elsewhere and left out as `None`.
///
/// A `Cargo.toml` among the items names crate roots, and is scanned with
/// [`scan_manifest`] when [`Rule::AllowSilence`] is selected. A relative path
/// starts from the working directory; without one, every file is judged. One text
/// is held at a time.
///
/// # Examples
///
/// ```
/// use std::path::PathBuf;
///
/// use lgwks_ast::scan::{Rule, scan_tree};
///
/// let helper = "fn helper(v: u8) -> Result<(), u8> {\n    return Err(v);\n}\n";
/// let files = [
///     ("src/lib.rs", "mod a;\n#[cfg(test)]\nmod sim;\n"),
///     ("src/a.rs", helper),
///     ("src/sim.rs", helper),
/// ];
/// let read = files.map(|(path, text)| (PathBuf::from(path), Some(text.to_owned())));
/// let mut found = Vec::new();
/// let (scanned, unread) = scan_tree(read, &Rule::ALL);
/// for (_, hits) in scanned {
///     found.push(hits?.len());
/// }
/// assert_eq!(found, [0, 1, 0]);
/// assert_eq!(unread, None);
/// # Ok::<(), lgwks_ast::scan::ScanError>(())
/// ```
#[must_use]
pub fn scan_tree(
    files: impl IntoIterator<Item = (PathBuf, Option<String>)>,
    rules: &[Rule],
) -> (Scanned, Option<PathBuf>) {
    let mut tree = tree::Tree::new();
    let mut found = Vec::new();
    for (path, text) in files {
        let key = tree.key(&path);
        let Some(text) = text else {
            tree.unread(key);
            continue;
        };
        let outcome = if tree::is_manifest(&key) {
            tree.manifest(&key, &text);
            let silences = rules.contains(&Rule::AllowSilence);
            Ok(if silences {
                scan_manifest(&text)
            } else {
                Vec::new()
            })
        } else {
            let named = path.display().to_string();
            match try_parse(&text, Language::Rust) {
                Ok(parsed) => {
                    let root = parsed.root().get_inner_node();
                    tree.read(key, &text, root);
                    Ok(detect(&text, &named, root, rules))
                }
                Err(refusal) => {
                    tree.unread(key);
                    Err(refused(&text, &named, refusal))
                }
            }
        };
        found.push((path, outcome));
    }
    let (test_only, blamed) = tree.test_only();
    for &mut (ref path, ref mut outcome) in &mut found {
        if let Ok(ref mut hits) = *outcome
            && test_only.contains(tree.key(path).as_path())
        {
            hits.retain(|hit| Rule::from_name(hit.rule).is_some_and(Rule::judges_test_code));
        }
    }
    let exempts = rules.iter().any(|rule| !rule.judges_test_code());
    (found, blamed.filter(|_| exempts).map(Path::to_path_buf))
}

/// Scans one `.rs` file from disk with the five detectors of [`Rule::ALL`].
///
/// # Examples
///
/// ```
/// use std::path::Path;
///
/// use lgwks_ast::scan::scan_path;
///
/// let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/scan.rs");
/// assert!(scan_path(&path)?.is_empty());
/// # Ok::<(), lgwks_ast::scan::ScanError>(())
/// ```
///
/// # Errors
///
/// [`ScanError::Unparseable`] when the file cannot be read, and everything
/// [`scan_source`] refuses.
pub fn scan_path(path: &Path) -> Result<Vec<Hit>, ScanError> {
    let named = path.display().to_string();
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(cause) => {
            let refusal = ScanError::Unparseable {
                path: named,
                cause: cause.to_string(),
            };
            tracing::debug!(error = %refusal, "scan_path: returning an error to the caller");
            return Err(refusal);
        }
    };
    scan_source(&source, &named)
}

/// The refusal a failed checked parse becomes: bad syntax is `Unparseable`
/// (with the line of the first damage), a bound is `Refused`.
fn refused(source: &str, path: &str, refusal: ParseError) -> ScanError {
    let error = match refusal {
        ParseError::InvalidSyntax { .. } => {
            let at = refusal.to_diagnostic(path, source).span().start;
            ScanError::Unparseable {
                path: path.to_owned(),
                cause: format!("{refusal} at line {}, column {}", at.line, at.column),
            }
        }
        ParseError::SourceTooLarge { .. }
        | ParseError::ParserUnavailable { .. }
        | ParseError::AstTooLarge { .. }
        | ParseError::AstTooDeep { .. }
        | ParseError::ContainerNestingTooDeep { .. }
        | ParseError::TimedOut { .. } => ScanError::Refused {
            path: path.to_owned(),
            refusal,
        },
    };
    tracing::debug!(error = %error, "refused: the scan will not read this file");
    error
}

/// Visit every node under `root` in source order with one cursor, so the state
/// held is the ancestors of the node in hand and nothing more.
fn each_node<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>)) {
    let mut cursor = root.walk();
    loop {
        visit(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}
