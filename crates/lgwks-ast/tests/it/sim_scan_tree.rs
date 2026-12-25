//! `scan::scan_tree`: a file reached only through test-only module
//! declarations is test code (#946, ADR 0135).
//!
//! The paths are the Rust Reference's ("Modules", the `path` attribute table),
//! and the rows of [`PATHS`] were each checked against the file rustc 1.100.1
//! asks for. `mod b;` in a file that owns its directory (a crate root, `mod.rs`,
//! a file `#[path]` named) loads `dir/b.rs` or `dir/b/mod.rs`; in any other file
//! `a.rs` it loads `dir/a/b.rs` or `dir/a/b/mod.rs`. A declaration is test-only
//! when the estate's one test-code rule (`test_only_spans`, ADR 0113) covers it.
//!
//! The model is written from that contract, not from the code: a file is test
//! code when it is declared at least once and every declaration of it is
//! test-only or sits in a test-only file. A test-only file keeps exactly the
//! findings of the rules that read test code in-file (ALLOW-SILENCE); its
//! production twin keeps every finding `scan_source_with` gives it alone.

#![cfg(feature = "scan")]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use lgwks_ast::scan::{Hit, Rule, ScanError, scan_source_with, scan_tree};

use crate::sim::{Rng, Trace, receipt};

type TestResult = Result<(), Box<dyn Error>>;

/// A crate tree: every file's text by path.
type Files = BTreeMap<PathBuf, String>;

/// What a scan answers for each file.
type Answers = BTreeMap<PathBuf, Result<Vec<Hit>, ScanError>>;

/// Seeds the campaign sweeps.
const SEEDS: u64 = 512;

/// The deepest module the generator nests.
const DEPTH: u32 = 3;

/// The gates a declaration may carry, and whether a build without `test`
/// drops it (the Reference's `cfg` predicates; a trailing comma is allowed).
const GATES: [(&str, bool); 6] = [
    ("", false),
    ("#[cfg(test)]\n", true),
    ("#[cfg(all(test, unix))]\n", true),
    ("#[cfg(test,)]\n", true),
    ("#[cfg(any(test, unix))]\n", false),
    ("#[cfg(not(test))]\n", false),
];

/// The body every generated file carries: one finding a test-only file keeps
/// (ALLOW-SILENCE) and one it drops (unlogged-err-return).
fn twin(index: u32) -> String {
    format!(
        "#[allow(dead_code)]\nfn twin_{index}(v: u8) -> Result<(), u8> {{\n    return Err(v);\n}}\n"
    )
}

/// Scan a crate tree whose every file could be read.
fn scan(files: &Files, rules: &[Rule]) -> Answers {
    let read = files
        .iter()
        .map(|(path, text)| (path.clone(), Some(text.clone())));
    scan_tree(read, rules).into_iter().collect()
}

/// What the generator wrote, and what the model says of each file.
#[derive(Default)]
struct Tree {
    /// Every file's text.
    files: Files,
    /// Per file: `true` while every declaration seen so far is test-only.
    test_only: BTreeMap<PathBuf, bool>,
    /// The next unique module number.
    next: u32,
}

impl Tree {
    /// Record one declaration of `file`; a file is test code only when every
    /// declaration of it is.
    fn declare(&mut self, file: &Path, test_only: bool) {
        let entry = self.test_only.entry(file.to_path_buf()).or_insert(true);
        *entry = *entry && test_only;
    }

    /// A fresh module number.
    fn number(&mut self) -> u32 {
        self.next = self.next.saturating_add(1);
        self.next
    }

    /// The files the model reads as test code.
    fn expected(&self) -> BTreeSet<PathBuf> {
        self.test_only
            .iter()
            .filter(|entry| *entry.1)
            .map(|entry| entry.0.clone())
            .collect()
    }
}

/// Where a module's own `mod x;` declarations resolve: the directory plain
/// declarations live in, and the one `#[path]` is relative to.
#[derive(Clone)]
struct Dirs {
    /// Plain `mod x;` loads `children/x.rs` or `children/x/mod.rs`.
    children: PathBuf,
    /// `#[path = "p"]` loads `paths/p`.
    paths: PathBuf,
}

/// Write the declarations of one module body into `text`, and the files they
/// load into `tree`.
fn declarations(
    tree: &mut Tree,
    rng: &mut Rng,
    text: &mut String,
    dirs: &Dirs,
    depth: u32,
    test_only: bool,
) -> fmt::Result {
    if depth >= DEPTH {
        return Ok(());
    }
    // A root declares at least one module, so no seed is an empty crate.
    let count = rng.below(3).saturating_add(u32::from(depth == 0));
    for _ in 0..count {
        let number = tree.number();
        let name = format!("m{number}");
        let Some(&(gate, gated)) = rng.pick(&GATES) else {
            continue;
        };
        let child_test = test_only || gated;
        match rng.below(4) {
            0 => {
                writeln!(text, "{gate}mod {name};")?;
                let file = dirs.children.join(format!("{name}.rs"));
                let own = Dirs {
                    children: dirs.children.join(&name),
                    paths: dirs.children.clone(),
                };
                module_file(tree, rng, &file, &own, depth, child_test)?;
            }
            1 => {
                writeln!(text, "{gate}mod {name};")?;
                let file = dirs.children.join(&name).join("mod.rs");
                let own = Dirs {
                    children: dirs.children.join(&name),
                    paths: dirs.children.join(&name),
                };
                module_file(tree, rng, &file, &own, depth, child_test)?;
            }
            2 => {
                let target = format!("p{number}.rs");
                writeln!(text, "{gate}#[path = \"{target}\"]\nmod {name};")?;
                let file = dirs.paths.join(&target);
                let own = Dirs {
                    children: dirs.paths.clone(),
                    paths: dirs.paths.clone(),
                };
                module_file(tree, rng, &file, &own, depth, child_test)?;
            }
            _ => {
                writeln!(text, "{gate}mod {name} {{")?;
                let inner = Dirs {
                    children: dirs.children.join(&name),
                    paths: dirs.children.join(&name),
                };
                declarations(tree, rng, text, &inner, depth.saturating_add(1), child_test)?;
                text.push_str("}\n");
            }
        }
    }
    Ok(())
}

/// Write one module file: its twin body, then its declarations.
fn module_file(
    tree: &mut Tree,
    rng: &mut Rng,
    file: &Path,
    dirs: &Dirs,
    depth: u32,
    test_only: bool,
) -> fmt::Result {
    tree.declare(file, test_only);
    let number = tree.number();
    let mut text = twin(number);
    declarations(
        tree,
        rng,
        &mut text,
        dirs,
        depth.saturating_add(1),
        test_only,
    )?;
    tree.files.insert(file.to_path_buf(), text);
    Ok(())
}

/// One generated crate: `src/lib.rs`, its module tree, sometimes a file two
/// declarations share, and sometimes an integration test root no file declares.
fn generate(seed: u64) -> Result<Tree, fmt::Error> {
    let mut rng = Rng::new(seed);
    let mut tree = Tree::default();
    let root = Dirs {
        children: PathBuf::from("src"),
        paths: PathBuf::from("src"),
    };
    let mut text = twin(0);
    declarations(&mut tree, &mut rng, &mut text, &root, 0, false)?;
    let tested = rng.coin();
    let shipped = rng.coin();
    if tested || shipped {
        let shared = PathBuf::from("src/shared.rs");
        if tested {
            text.push_str("#[cfg(test)]\n#[path = \"shared.rs\"]\nmod shared_t;\n");
            tree.declare(&shared, true);
        }
        if shipped {
            text.push_str("#[path = \"shared.rs\"]\nmod shared_p;\n");
            tree.declare(&shared, false);
        }
        tree.files.insert(shared, twin(9_000));
    }
    tree.files.insert(PathBuf::from("src/lib.rs"), text);
    if rng.coin() {
        let mut orphan = twin(9_001);
        let tests = Dirs {
            children: PathBuf::from("tests"),
            paths: PathBuf::from("tests"),
        };
        declarations(&mut tree, &mut rng, &mut orphan, &tests, 0, false)?;
        tree.files.insert(PathBuf::from("tests/orphan.rs"), orphan);
    }
    Ok(tree)
}

/// The findings the contract owes `file`: everything its text gives alone, or
/// only the rules that read test code when the file is test code.
fn owed(file: &Path, text: &str, test_only: bool) -> Result<Vec<(usize, String)>, Box<dyn Error>> {
    let alone = scan_source_with(text, &file.display().to_string(), &Rule::ALL)?;
    Ok(alone
        .iter()
        .filter(|hit| !test_only || hit.rule() == Rule::AllowSilence.name())
        .map(|hit| (hit.line(), hit.rule().to_owned()))
        .collect())
}

/// One campaign: the model's verdicts against the scan's, as one trace.
fn campaign(seed: u64) -> Result<(u64, usize, usize), Box<dyn Error>> {
    let tree = generate(seed)?;
    let expected = tree.expected();
    let scanned = scan(&tree.files, &Rule::ALL);
    assert_eq!(
        scanned.len(),
        tree.files.len(),
        "seed {seed}: every file is answered"
    );
    let mut trace = Trace::new();
    for (file, text) in &tree.files {
        let test_only = expected.contains(file);
        let hits = scanned
            .get(file)
            .ok_or("a file has no answer")?
            .as_ref()
            .map_err(|error| format!("seed {seed}: {} refused: {error}", file.display()))?;
        let got: Vec<(usize, String)> = hits
            .iter()
            .map(|hit| (hit.line(), hit.rule().to_owned()))
            .collect();
        assert_eq!(
            got,
            owed(file, text, test_only)?,
            "seed {seed}: {}",
            file.display()
        );
        trace.record(&format!("{} {test_only} {got:?}", file.display()));
    }
    let shipped = tree.files.len().saturating_sub(expected.len());
    Ok((receipt(&trace)?, expected.len(), shipped))
}

/// 512 generated crates agree with the model, each replays to one trace, and the sweep reaches test-only, shipped and shared files.
#[test]
fn sim_scan_tree_reads_test_only_module_files_as_test_code() -> TestResult {
    let mut test_files = 0_usize;
    let mut shipped_files = 0_usize;
    let mut receipts = BTreeSet::new();
    for seed in 0..SEEDS {
        let (hash, tested, shipped) = campaign(seed)?;
        assert_eq!(campaign(seed)?.0, hash, "seed {seed} replays");
        receipts.insert(hash);
        test_files = test_files.saturating_add(tested);
        shipped_files = shipped_files.saturating_add(shipped);
    }
    assert!(
        test_files > 500 && shipped_files > 500,
        "{test_files} test, {shipped_files} shipped"
    );
    assert!(
        receipts.len() > 400,
        "seeds diverge: {} distinct traces",
        receipts.len()
    );
    Ok(())
}

/// One fixed tree, and the files the Reference makes test code in it.
type PathCase = (
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

/// Every row of the Reference's `path` table, `..` in a path, an inner
/// `#![cfg(test)]`, and a shipped declaration inside a test-only file.
const PATHS: [PathCase; 8] = [
    // Non-mod-rs `src/a.rs`: `mod b;` is `src/a/b.rs`; `#[path]` is beside `a.rs`.
    (
        &[
            ("src/lib.rs", "mod a;\n"),
            (
                "src/a.rs",
                "#[cfg(test)]\nmod b;\n#[cfg(test)]\n#[path = \"foo.rs\"]\nmod c;\n",
            ),
            ("src/a/b.rs", ""),
            ("src/foo.rs", ""),
        ],
        &["src/a/b.rs", "src/foo.rs"],
    ),
    // Inside an inline module: mod-rs is `dir/inline/p`, non-mod-rs `dir/a/inline/p`.
    (
        &[
            ("src/lib.rs", "mod a;\nmod d;\n"),
            (
                "src/a/mod.rs",
                "#[cfg(test)]\nmod inline {\n    #[path = \"other.rs\"]\n    mod inner;\n}\n",
            ),
            ("src/a/inline/other.rs", ""),
            (
                "src/d.rs",
                "#[cfg(test)]\nmod inline {\n    #[path = \"other.rs\"]\n    mod inner;\n}\n",
            ),
            ("src/d/inline/other.rs", ""),
        ],
        &["src/a/inline/other.rs", "src/d/inline/other.rs"],
    ),
    // A `#[path]` file is mod-rs: its `mod e;` is beside it.
    (
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"x/load.rs\"]\nmod load;\n",
            ),
            ("src/x/load.rs", "mod e;\n"),
            ("src/x/e.rs", ""),
        ],
        &["src/x/load.rs", "src/x/e.rs"],
    ),
    // `..` walks up, as the integration tests here include their seed file.
    (
        &[
            (
                "crates/a/tests/it/main.rs",
                "#[cfg(test)]\n#[path = \"../../../b/tests/sim/seed.rs\"]\nmod seed;\n",
            ),
            ("crates/b/tests/sim/seed.rs", ""),
        ],
        &["crates/b/tests/sim/seed.rs"],
    ),
    // An inner `#![cfg(test)]` makes every declaration in the file test-only.
    (
        &[
            ("src/lib.rs", "#[cfg(test)]\nmod t;\nmod s;\n"),
            ("src/t.rs", "mod deeper;\n"),
            ("src/t/deeper.rs", ""),
            ("src/s.rs", "#![cfg(test)]\nmod g;\n"),
            ("src/s/g.rs", ""),
        ],
        &["src/t.rs", "src/t/deeper.rs", "src/s/g.rs"],
    ),
    // A file shipped and tested through two declarations ships; a root ships.
    (
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod both;\n#[path = \"both.rs\"]\nmod again;\n",
            ),
            ("src/both.rs", ""),
            ("tests/root.rs", "#[cfg(test)]\nmod helper;\n"),
            ("tests/helper.rs", ""),
        ],
        &["tests/helper.rs"],
    ),
    // `#[path]` on an inline module starts from the file's own directory,
    // whatever the file is called.
    (
        &[
            ("src/lib.rs", "mod a;\n"),
            (
                "src/a.rs",
                "#[cfg(test)]\n#[path = \"p\"]\nmod i {\n    mod b;\n}\n#[cfg(test)]\nmod j {\n    #[path = \"q\"]\n    mod k {\n        mod c;\n    }\n}\n",
            ),
            ("src/p/b.rs", ""),
            ("src/a/j/q/c.rs", ""),
        ],
        &["src/p/b.rs", "src/a/j/q/c.rs"],
    ),
    // A plain module looks below its own name, and one `#[path]` named beside
    // itself.
    (
        &[
            ("src/lib.rs", "mod x;\n#[path = \"k/n.rs\"]\nmod n;\n"),
            ("src/x.rs", "#[cfg(test)]\nmod t;\n"),
            ("src/x/t.rs", ""),
            ("src/t.rs", ""),
            ("src/k/n.rs", "#[cfg(test)]\nmod t;\n"),
            ("src/k/t.rs", ""),
            ("src/k/n/t.rs", ""),
        ],
        &["src/x/t.rs", "src/k/t.rs"],
    ),
];

/// Each row's files, with a helper added to each, are reported or not as the
/// file rustc loads says.
#[test]
fn scan_tree_resolves_every_reference_path_row() -> TestResult {
    for (files, test_only) in PATHS {
        let tree: Files = files
            .iter()
            .map(|&(path, text)| (PathBuf::from(path), format!("{text}{}", twin(1))))
            .collect();
        let mut found = BTreeSet::new();
        for (path, hits) in scan(&tree, &[Rule::UnloggedError]) {
            if hits?.is_empty() {
                found.insert(path);
            }
        }
        let expected: BTreeSet<PathBuf> = test_only.iter().map(PathBuf::from).collect();
        assert_eq!(found, expected, "{files:?}");
    }
    Ok(())
}

/// A file that does not parse declares nothing and is answered with its
/// refusal; the files around it are still read.
#[test]
fn scan_tree_answers_an_unparseable_file_with_its_refusal() -> TestResult {
    let files = Files::from([
        (
            PathBuf::from("src/lib.rs"),
            String::from("#[cfg(test)]\nmod broken;\nfn ok( {\n"),
        ),
        (PathBuf::from("src/broken.rs"), twin(2)),
    ]);
    let scanned = scan(&files, &Rule::ALL);
    assert!(
        scanned
            .get(Path::new("src/lib.rs"))
            .ok_or("no answer")?
            .is_err()
    );
    let broken = scanned.get(Path::new("src/broken.rs")).ok_or("no answer")?;
    let rules: Vec<String> = broken
        .as_ref()
        .map_err(ToString::to_string)?
        .iter()
        .map(|hit| hit.rule().to_owned())
        .collect();
    assert_eq!(
        rules,
        ["ALLOW-SILENCE", "unlogged-err-return"],
        "an unread declarer proves nothing"
    );
    Ok(())
}
