//! Deterministic simulation of the missing-example detector and its ratchet.
//!
//! Source: Tokio's API documentation, where every public item carries an
//! `# Examples` block a reader copies, and the Director's order of 2026-11-04
//! that the docs be good enough for a model to write the next line from them
//! (ADR 0012). Requirement: INV-DOC-6, a public library item a change adds
//! shows a fenced example, and the items written before the rule are counted,
//! never blocked.
//!
//! One seed draws a file of items: each of the eight item kinds, at one of
//! three visibilities, with no doc, a prose doc or a doc with a fenced block,
//! sometimes `#[doc(hidden)]`, sometimes inside a `#[cfg(test)]` module, and
//! sometimes in a file rustdoc never documents. An independent model, written
//! from the rule's contract, names the line of every item that must be found;
//! the scan must agree line for line and replay to one trace. The shipped binary
//! then holds a change in a scratch repository to its added lines.

#![cfg(feature = "scan")]

use lgwks_ast::scan::{Rule, scan_source, scan_source_with};

#[cfg(feature = "tool")]
use crate::cli::{plant, text, tool};
#[cfg(feature = "tool")]
use crate::scratch::Scratch;
use crate::sim::{Rng, Trace, receipt};

/// What a test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Seeds the agreement family draws, each one whole file.
const SEEDS: u64 = 2_048;

/// The most items one file holds.
const MAX_ITEMS: u32 = 12;

/// Each item kind, as the template its declaration is written from: `#` is
/// the item's index.
const KINDS: [&str; 8] = [
    "fn item_#() {}",
    "struct Item#;",
    "enum Item# { A }",
    "union Item# { a: u8 }",
    "trait Item# {}",
    "type Item# = u8;",
    "const ITEM_#: u8 = 1;",
    "static ITEM_#: u8 = 1;",
];

/// The visibilities an item is drawn at; only the first is judged.
const VISIBILITY: [&str; 3] = ["pub ", "pub(crate) ", ""];

/// The docs an item is drawn with, and whether each shows an example.
const DOCS: [(&str, bool); 5] = [
    ("", false),
    ("/// Says what it is for.\n", false),
    (
        "/// Says what it is for.\n///\n/// # Examples\n///\n/// ```\n/// let _ = 1;\n/// ```\n",
        true,
    ),
    ("/** Block doc.\n```\nlet _ = 1;\n``` */\n", true),
    ("#[doc = \"```\\nlet _ = 1;\\n```\"]\n", true),
];

/// Paths a file is drawn at, and whether rustdoc documents it.
const PATHS: [(&str, bool); 5] = [
    ("crates/a/src/lib.rs", true),
    ("crates/a/src/scan/doc.rs", true),
    ("crates/a/src/bin/tool/main.rs", false),
    ("crates/a/tests/it/main.rs", false),
    ("crates/a/examples/demo.rs", false),
];

/// One drawn file: its text, its path, and the lines the model says the
/// detector must report.
struct Drawn {
    source: String,
    path: &'static str,
    expected: Vec<usize>,
}

/// Draws one file from `seed`, recording every draw in `trace`.
fn draw(seed: u64, trace: &mut Trace) -> Result<Drawn, Box<dyn std::error::Error>> {
    let mut rng = Rng::new(seed);
    let &(path, documented) = rng.pick_named("paths", &PATHS)?;
    trace.record(path);
    let mut source = String::new();
    let mut expected = Vec::new();
    for index in 0..rng.between(1, MAX_ITEMS) {
        let kind = rng.pick_named("kinds", &KINDS)?;
        let visibility = rng.pick_named("visibility", &VISIBILITY)?;
        let &(doc, shows) = rng.pick_named("docs", &DOCS)?;
        let hidden = rng.coin();
        let in_test = rng.below(4) == 0;
        trace.record(&format!(
            "{index}:{kind}:{visibility}:{shows}:{hidden}:{in_test}"
        ));
        if in_test {
            source.push_str("#[cfg(test)]\nmod tests {\n");
        }
        source.push_str(doc);
        if hidden {
            source.push_str("#[doc(hidden)]\n");
        }
        let line = source.lines().count().saturating_add(1);
        source.push_str(visibility);
        source.push_str(&kind.replace('#', &index.to_string()));
        source.push('\n');
        if in_test {
            source.push_str("}\n");
        }
        if documented && *visibility == "pub " && !shows && !hidden && !in_test {
            expected.push(line);
        }
    }
    Ok(Drawn {
        source,
        path,
        expected,
    })
}

/// Every seeded file agrees with the model line for line, a whole scan never
/// reports the opt-in rule, and the family reaches both verdicts.
#[test]
fn sim_every_drawn_file_agrees_with_the_model() -> TestResult {
    let (mut found, mut clean) = (0_usize, 0_usize);
    for seed in 0..SEEDS {
        let drawn = draw(seed, &mut Trace::new())?;
        let hits = scan_source_with(&drawn.source, drawn.path, &Rule::OPT_IN)?;
        let lines: Vec<usize> = hits.iter().map(|hit| hit.line()).collect();
        assert_eq!(lines, drawn.expected, "seed {seed}:\n{}", drawn.source);
        assert!(
            hits.iter().all(|hit| hit.rule() == "missing-example"),
            "seed {seed}: {hits:?}"
        );
        assert!(
            scan_source(&drawn.source, drawn.path)?
                .iter()
                .all(|hit| hit.rule() != "missing-example"),
            "seed {seed}: a whole scan ran the opt-in rule"
        );
        if lines.is_empty() {
            clean = clean.saturating_add(1);
        } else {
            found = found.saturating_add(1);
        }
    }
    assert!(found > 0 && clean > 0, "found {found}, clean {clean}");
    Ok(())
}

/// The same seed draws the same file to the same trace; distinct seeds diverge.
#[test]
fn sim_the_same_seed_replays_to_one_trace() -> TestResult {
    let mut receipts = std::collections::BTreeSet::new();
    for seed in 0..SEEDS {
        let (mut first, mut second) = (Trace::new(), Trace::new());
        let drawn = draw(seed, &mut first)?;
        let again = draw(seed, &mut second)?;
        assert_eq!(drawn.source, again.source, "seed {seed}");
        assert_eq!(receipt(&first)?, receipt(&second)?, "seed {seed}");
        receipts.insert(receipt(&first)?);
    }
    assert!(receipts.len() > 1_000, "{} distinct traces", receipts.len());
    Ok(())
}

/// Runs `git` with `args` in `dir` and returns what it printed, refusing a
/// failed run. Auto maintenance is off: after a `commit` it detaches into the
/// background by default (`maintenance.autoDetach`), and churn-slot failed this
/// test on the `git` it left alive (run 45424270372, git 2.47.3).
#[cfg(feature = "tool")]
fn git(dir: &std::path::Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=sim",
            "-c",
            "user.email=sim@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false", "-c", "maintenance.auto=false"])
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(format!("git {args:?} exited {}", output.status).into())
    }
}

/// The helper's git starts no background maintenance after it writes.
#[cfg(feature = "tool")]
#[test]
fn the_test_git_runs_no_detached_maintenance() -> TestResult {
    let tree = Scratch::new("scan-examples-maintenance")?;
    git(tree.path(), &["init", "-q"])?;
    assert_eq!(
        git(tree.path(), &["config", "--get", "maintenance.auto"])?,
        "false"
    );
    Ok(())
}

/// The shipped binary holds a change to the lines it added: an older item with
/// no example is counted by a bare run and passed with `--base`, an added one
/// and an untracked file are refused at their lines, and a base git cannot read
/// is a refusal (exit 2), never a pass.
#[cfg(feature = "tool")]
#[test]
fn the_shipped_scan_holds_a_change_to_its_added_lines() -> TestResult {
    let tree = Scratch::new("scan-examples-base")?;
    let root = tree.path();
    plant(
        root,
        "src/lib.rs",
        "/// Old, with no example.\npub fn old() {}\n",
    )?;
    git(root, &["init", "-q"])?;
    git(root, &["add", "-A"])?;
    git(root, &["commit", "-q", "-m", "base"])?;
    plant(
        root,
        "src/lib.rs",
        "/// Old, with no example.\npub fn old() {}\n\n/// New, with none.\npub fn new() {}\n",
    )?;
    plant(root, "src/fresh.rs", "pub struct Fresh;\n")?;

    let bare = tool(root, &["scan", "--rule", "missing-example", "src"])?;
    let (out, err) = text(&bare);
    assert_eq!(bare.status.code(), Some(1), "{out}{err}");
    assert!(
        err.contains("REFUSED  scan: 3 findings across 2 files"),
        "{out}{err}"
    );

    let held = tool(
        root,
        &["scan", "--rule", "missing-example", "--base", "HEAD", "src"],
    )?;
    let (out, err) = text(&held);
    assert_eq!(held.status.code(), Some(1), "{out}{err}");
    assert!(
        out.contains("src/lib.rs:5: [missing-example] pub fn new"),
        "{out}"
    );
    assert!(
        out.contains("src/fresh.rs:1: [missing-example] pub struct Fresh"),
        "{out}"
    );
    assert!(!out.contains("pub fn old"), "{out}");
    assert!(
        err.contains("REFUSED  scan: 2 findings across 2 files"),
        "{out}{err}"
    );

    let unread = tool(
        root,
        &[
            "scan",
            "--rule",
            "missing-example",
            "--base",
            "no-such-rev",
            "src",
        ],
    )?;
    let (out, err) = text(&unread);
    assert_eq!(unread.status.code(), Some(2), "{out}{err}");
    assert!(err.contains("--base no-such-rev"), "{err}");
    Ok(())
}

/// The `raises` lane's own rule and flag: an older unlogged failure is counted
/// by a bare run and passed with `--base`, and an added one is refused at the
/// line that makes it, which in a closure is not the line its statement starts on.
#[cfg(feature = "tool")]
#[test]
fn an_added_raise_is_refused_and_an_older_one_is_not() -> TestResult {
    let tree = Scratch::new("scan-raise-base")?;
    let root = tree.path();
    let old = "fn old() -> Result<(), E> {\n    Err(E::Old)\n}\n";
    let step = "\nfn step() -> Result<(), E> {\n    call().map_err(|cause| {\n        drop(cause);\n        E::Step\n    })?;\n    Ok(())\n}\n";
    let edited = step.replace("E::Step", "E::Edited");
    plant(root, "src/lib.rs", &format!("{old}{step}"))?;
    git(root, &["init", "-q"])?;
    git(root, &["add", "-A"])?;
    git(root, &["commit", "-q", "-m", "base"])?;
    plant(root, "src/lib.rs", &format!("{old}{edited}"))?;

    let rule = ["scan", "--rule", "unlogged-err-raise"];
    let bare = tool(root, &[&rule[..], &["src"]].concat())?;
    let (out, err) = text(&bare);
    assert_eq!(bare.status.code(), Some(1), "{out}{err}");
    assert!(err.contains("2 findings across 1 files"), "{out}{err}");

    let held = tool(root, &[&rule[..], &["--base", "HEAD", "src"]].concat())?;
    let (out, err) = text(&held);
    assert_eq!(held.status.code(), Some(1), "{out}{err}");
    assert!(
        out.contains("src/lib.rs:8: [unlogged-err-raise]"),
        "{out}{err}"
    );
    assert!(err.contains("1 findings across 1 files"), "{out}{err}");

    // Git names files from the working directory down, so a path spelled any
    // other way is found by where it is, and one outside is not measured.
    let whole = root.join("src").display().to_string();
    let spelled = tool(root, &[&rule[..], &["--base", "HEAD", &whole]].concat())?;
    let (out, err) = text(&spelled);
    assert_eq!(spelled.status.code(), Some(1), "{out}{err}");
    let inside = root.join("src");
    let above = tool(
        &inside,
        &[&rule[..], &["--base", "HEAD", "../src"]].concat(),
    )?;
    let (out, err) = text(&above);
    assert_eq!(above.status.code(), Some(1), "{out}{err}");
    plant(root, "beside/a.rs", old)?;
    let outside = tool(
        &inside,
        &[&rule[..], &["--base", "HEAD", "../beside"]].concat(),
    )?;
    let (out, err) = text(&outside);
    assert_eq!(outside.status.code(), Some(2), "{out}{err}");
    assert!(err.contains("outside the working directory"), "{out}{err}");
    Ok(())
}

/// A moved file is judged by what the move changed, not as a new file: a
/// `mod.rs` renamed to its parent's name keeps its old unexampled item unjudged,
/// and the one item the change wrote beside it is refused at its line.
#[cfg(feature = "tool")]
#[test]
fn the_shipped_scan_judges_a_moved_file_by_the_lines_the_move_changed() -> TestResult {
    let tree = Scratch::new("scan-examples-rename")?;
    let root = tree.path();
    let old_items: String = (0..12)
        .map(|index| format!("/// Old item {index}, with no example.\npub fn old_{index}() {{}}\n"))
        .collect();
    plant(root, "src/walk/mod.rs", &old_items)?;
    git(root, &["init", "-q"])?;
    git(root, &["add", "-A"])?;
    git(root, &["commit", "-q", "-m", "base"])?;
    git(root, &["mv", "src/walk/mod.rs", "src/walk.rs"])?;
    plant(
        root,
        "src/walk.rs",
        &format!("{old_items}\n/// New, with none.\npub fn added() {{}}\n"),
    )?;

    let held = tool(
        root,
        &["scan", "--rule", "missing-example", "--base", "HEAD", "src"],
    )?;
    let (out, err) = text(&held);
    assert_eq!(held.status.code(), Some(1), "{out}{err}");
    assert!(
        // 24 old lines, a blank, the doc, then the item.
        out.contains("src/walk.rs:27: [missing-example] pub fn added"),
        "{out}"
    );
    assert!(
        !out.contains("pub fn old_"),
        "a moved item is not a new one: {out}"
    );
    assert!(
        err.contains("REFUSED  scan: 1 findings across 1 files"),
        "{out}{err}"
    );
    Ok(())
}

/// Git names a file by where it is, so a path spelled through a link is held to
/// its change whichever side the link is on, and is never passed unread.
#[cfg(all(feature = "tool", unix))]
#[test]
fn a_change_is_found_through_a_linked_directory() -> TestResult {
    use std::os::unix::fs::symlink;
    let tree = Scratch::new("scan-base-link")?;
    let real = tree.path().join("real");
    let failing = "fn new() -> Result<(), E> {\n    Err(E::New)\n}\n";
    plant(&real, "src/lib.rs", "")?;
    git(&real, &["init", "-q"])?;
    git(&real, &["add", "-A"])?;
    git(&real, &["commit", "-q", "-m", "base"])?;
    plant(&real, "src/lib.rs", failing)?;
    symlink("real", tree.path().join("link"))?;
    symlink("src", real.join("inner"))?;
    symlink("src/lib.rs", real.join("one.rs"))?;
    plant(tree.path(), "beside/a.rs", failing)?;
    symlink("../beside", real.join("beside"))?;

    let through = tree.path().join("link/src").display().to_string();
    let rows = [
        (through.as_str(), 1),
        ("inner", 1),
        ("one.rs", 1),
        ("src", 1),
        ("beside", 2),
    ];
    for from in [tree.path().join("link"), real] {
        for (root, code) in rows {
            let args = [
                "scan",
                "--rule",
                "unlogged-err-raise",
                "--base",
                "HEAD",
                root,
            ];
            let run = tool(&from, &args)?;
            let (out, err) = text(&run);
            assert_eq!(run.status.code(), Some(code), "{root}\n{out}{err}");
        }
    }
    Ok(())
}

/// An added failure is found in a file of any name, under any diff setting of
/// the repository, and beside text that looks like a header of the diff.
#[cfg(all(feature = "tool", unix))]
#[test]
fn a_change_is_found_whatever_git_calls_the_file() -> TestResult {
    let settings: [&[&str]; 6] = [
        &["config", "user.name", "a"],
        &["config", "diff.noprefix", "true"],
        &["config", "diff.mnemonicPrefix", "true"],
        &["config", "diff.srcPrefix", "x/"],
        &["config", "diff.dstPrefix", "y/"],
        &["config", "core.quotePath", "true"],
    ];
    let names = [
        "src/lib.rs",
        "src/\u{e9}.rs",
        "src/a b.rs",
        "src/a\"b\\c\td\u{e9}.rs",
        "src/nul.rs",
        "src/attr.rs",
        "src/header.rs",
        "src/new \"\u{e9}\".rs",
    ];
    for setting in settings {
        let tree = Scratch::new("scan-base-names")?;
        let root = tree.path();
        plant(root, ".gitattributes", "src/attr.rs binary\n")?;
        for name in names.iter().filter(|name| !name.contains("new")) {
            plant(root, name, "// one\n// two\n")?;
        }
        git(root, &["init", "-q"])?;
        git(root, setting)?;
        git(root, &["add", "-A"])?;
        git(root, &["commit", "-q", "-m", "base"])?;
        for name in names {
            let first = match name {
                "src/nul.rs" => "const A: &str = \"\0\";\n",
                "src/header.rs" => "/*\n++ b/src/other.rs\n*/\n",
                _ => "",
            };
            let failing = "fn new() -> Result<(), E> {\n    Err(E::New)\n}\n";
            plant(root, name, &format!("// one\n{first}// two\n{failing}"))?;
        }
        let args = [
            "scan",
            "--rule",
            "unlogged-err-raise",
            "--base",
            "HEAD",
            "src",
        ];
        let run = tool(root, &args)?;
        let (out, err) = text(&run);
        for name in names {
            let found = out
                .lines()
                .any(|line| line.starts_with(&format!("{name}:")));
            assert!(found, "{setting:?} {name}\n{out}{err}");
        }
    }
    Ok(())
}
