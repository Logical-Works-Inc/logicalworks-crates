//! The two hand-written readers the gates share, held to every file they are pointed at:
//! the Rust lexer to `lgwks_ast`'s grammar, the TOML reader to the repository's own files.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use lgwks_ast::{Language, parse, tree_recovery_count};
use lgwks_deps::release_pins::files_under;

use super::rust_code::code_only;
use super::toml_subset::read_tables;

/// The error type of the tests here.
type TestResult = Result<(), Box<dyn Error>>;

/// The node kinds of the Rust grammar that are comments or literals which can hide code.
const HIDDEN: [&str; 6] = [
    "line_comment",
    "block_comment",
    "string_literal",
    "raw_string_literal",
    "char_literal",
    "shebang",
];

/// The most directory entries the walk visits.
const WALK_LIMIT: usize = 200_000;

/// Every file of the repository `keep` takes, by name.
fn repository_files(keep: fn(&str) -> bool) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = files_under(&root, 32, keep, WALK_LIMIT)?;
    for hidden in [".cargo", ".config"] {
        found.extend(files_under(&root.join(hidden), 4, keep, WALK_LIMIT)?);
    }
    Ok(found)
}

/// `source` with every comment and literal the grammar names blanked, or none when the
/// grammar could not read it whole.
fn blanked_by_the_grammar(source: &str) -> Option<String> {
    let tree = parse(source, Language::Rust);
    if tree_recovery_count(&tree) > 0 {
        return None;
    }
    let mut ranges = Vec::new();
    for node in tree.root().dfs() {
        if HIDDEN.contains(&node.kind().as_ref()) {
            ranges.push(node.range());
        }
    }
    let mut ranges = ranges.into_iter().peekable();
    let mut out = String::with_capacity(source.len());
    for (at, ch) in source.char_indices() {
        while ranges.next_if(|range| range.end <= at).is_some() {}
        let hidden = ranges.peek().is_some_and(|range| range.contains(&at));
        out.push(if hidden && ch != '\n' { ' ' } else { ch });
    }
    Some(out)
}

/// The first line on which two blanked texts differ.
fn first_difference(ours: &str, theirs: &str) -> Option<String> {
    let at = ours
        .lines()
        .zip(theirs.lines())
        .position(|(left, right)| left != right)?;
    let line = |text: &str| text.lines().nth(at).map(str::to_owned);
    Some(format!(
        "line {}: the lexer reads {:?}, the grammar {:?}",
        at.saturating_add(1),
        line(ours),
        line(theirs)
    ))
}

/// Over every Rust file here the lexer hides exactly what the grammar calls a comment or
/// a literal, and keeps every offset. A file the grammar cannot read whole is not
/// compared, and those are few.
#[test]
fn sim_the_lexer_and_the_grammar_agree_on_every_source_file() -> TestResult {
    let files = repository_files(|name| name.ends_with(".rs"))?;
    let mut skipped = Vec::new();
    let mut apart = Vec::new();
    for path in &files {
        let source = fs::read_to_string(path)?;
        let ours = code_only(&source).map_err(|error| format!("{}: {error}", path.display()))?;
        match blanked_by_the_grammar(&source) {
            None => skipped.push(path),
            Some(theirs) if theirs != ours => {
                apart.push((path, first_difference(&ours, &theirs)));
            }
            Some(_) => {}
        }
    }
    assert!(apart.is_empty(), "{apart:#?}");
    assert!(files.len() > 1_000, "only {} files", files.len());
    assert!(
        skipped.len().saturating_mul(50) < files.len(),
        "the grammar could not read {skipped:#?}"
    );
    Ok(())
}

/// Every literal prefix rustc has, every count of `#` up to three, every body that could
/// end or open something, and every kind of code before it.
#[test]
fn sim_the_lexer_and_the_grammar_agree_on_every_literal_form() -> TestResult {
    let bodies = [
        "",
        "x",
        "// x",
        "/* x",
        "*/",
        "'",
        "\n// \n",
        "use a::b;",
        "#[cfg(test)] mod t {",
        "r#",
        "\u{e9}\u{1F980}",
    ];
    let mut literals = Vec::new();
    for body in bodies {
        for prefix in ["", "b", "c"] {
            for tail in ["", "\\\\", "\\\""] {
                literals.push(format!("{prefix}\"{body}{tail}\""));
            }
        }
        for prefix in ["r", "br", "cr"] {
            literals.push(format!("{prefix}\"{body}\\\""));
            for count in 1..=3 {
                let hashes = "#".repeat(count);
                let fewer = "#".repeat(count.saturating_sub(1));
                literals.push(format!("{prefix}{hashes}\"{body}\"{fewer} \\\"{hashes}"));
            }
        }
    }
    for escaped in ["x", "\"", "\\'", "\\\\", "\\n", "/", "{", "\\u{1F980}"] {
        literals.push(format!("'{escaped}'"));
        literals.push(format!("b'{escaped}'"));
    }
    literals.push("/* a /* b */ \" */ 1".to_owned());
    for literal in literals {
        for (before, after) in [
            ("fn f() { let v = ", "; g::<'static>(); }"),
            ("fn r#type<'cr>(r#br: &'cr u8) { r#br; ", "; }"),
            ("fn f() { m!('r ", " mybr); } // \""),
            ("#!/bin/sh \" '\nfn f() { let _r = ", "; }"),
        ] {
            let source = format!("{before}{literal}{after}\nfn next() {{}}\n");
            let theirs = blanked_by_the_grammar(&source)
                .ok_or_else(|| format!("the grammar refuses {source:?}"))?;
            assert_eq!(code_only(&source)?, theirs, "{source:?}");
        }
    }
    Ok(())
}

/// The first line is a shell's or an attribute's by the rule of rustc's `strip_shebang`:
/// what follows `#!` past whitespace and plain comments is a `[`, or the line is hidden.
#[test]
fn a_first_line_is_a_shells_unless_its_bracket_opens_an_attribute() -> TestResult {
    for (line, code) in [
        ("#![a] x", "#![a] x"),
        ("#! [a] x", "#! [a] x"),
        ("#!/**/[a] x", "#!    [a] x"),
        ("#!/* /* */ \n */ [a] x", "#!         \n    [a] x"),
        ("#!/***/[a] x", "#!     [a] x"),
        ("#! // c\n[a] x", "#!     \n[a] x"),
        ("#!//// c\n// d\n[a] x", "#!      \n    \n[a] x"),
        ("\u{feff}#!/**/[a] x", "\u{feff}#!    [a] x"),
        (
            "#!\u{85}\u{200e}\u{2028}[a] x",
            "#!\u{85}\u{200e}\u{2028}[a] x",
        ),
        // No whitespace to rustc, though Unicode calls it so.
        ("#!\u{a0}[a] x", "        "),
        ("#!/bin/sh [a] x", "               "),
        ("#!/** d */[a] x", "               "),
        ("#!/*! d */[a] x", "               "),
        ("#!/// d\n[a] x", "       \n[a] x"),
        ("#!//! d\n[a] x", "       \n[a] x"),
        ("#!/* open", "         "),
        ("#!", "  "),
        ("\u{feff}#!/bin/sh", "          "),
        (" #!/**/[a] x", " #!    [a] x"),
        ("x\n#!/bin/sh", "x\n#!/bin/sh"),
    ] {
        let read = code_only(line).map_err(|error| format!("{line:?}: {error}"))?;
        assert_eq!(read, code, "{line:?}");
    }
    Ok(())
}

/// A file whose last literal or comment never closes is refused by the line it opens on.
#[test]
fn a_literal_nothing_closes_is_refused_by_its_line() {
    for open in [
        "\"x",
        "\"x\\",
        "\"x\\\"",
        "b\"x",
        "c\"x",
        "r\"x",
        "r#\"x\"",
        "br##\"x\"#",
        "cr#\"x\"",
        "b'\\",
        "'\\'",
        "/* x",
        "/* /* x */",
    ] {
        let refused = code_only(&format!("fn a() {{}}\n\nlet v = {open}"));
        assert!(
            refused.is_err_and(|error| error.to_string().starts_with("line 3: ")),
            "{open:?}"
        );
    }
}

/// Every TOML file here is one the gates' reader takes whole.
#[test]
fn every_toml_file_of_the_repository_is_read_whole() -> TestResult {
    let files = repository_files(|name| name.ends_with(".toml") || name == "Cargo.lock")?;
    for expected in [
        "scripts/gate-lanes.toml",
        "contract/APPROVED.toml",
        ".cargo/config.toml",
    ] {
        assert!(
            files.iter().any(|path| path.ends_with(expected)),
            "{expected} is among the files read"
        );
    }
    for path in files {
        read_tables(&fs::read_to_string(&path)?)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}
