//! The shipped `lgwks-ast scan` beside code it did not read or a macro holds
//! back (#946, ADR 0135): what then exempts nothing, what still does, and the
//! line that names the file to blame.

#![cfg(all(feature = "scan", feature = "tool"))]

use crate::cli::{plant, text, tool};
use crate::scratch::Scratch;

/// What a test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A helper with one unlogged return on its second line.
const HELPER: &str = "fn helper(v: u8) -> Result<(), u8> {\n    return Err(v);\n}\n";

/// Whether a bare scan of `files`, and of [`HELPER`] in `src/t.rs`, reports the
/// helper, and what it wrote to stderr.
fn judges(files: &[(&str, &str)]) -> Result<(bool, String), Box<dyn std::error::Error>> {
    let tree = Scratch::new("scan-module-macro")?;
    plant(tree.path(), "src/t.rs", HELPER)?;
    for &(path, contents) in files {
        plant(tree.path(), path, contents)?;
    }
    let run = tool(tree.path(), &["scan"])?;
    let (out, err) = text(&run);
    Ok((out.contains("src/t.rs:2: [unlogged-err-return]"), err))
}

/// Macro text beside `#[cfg(test)] mod t;`, with an empty `src/u.rs` there, and
/// whether `src/t.rs` may ship through it.
const MACROS: [(&str, &str, bool); 13] = [
    (
        "a mod with a body loads nothing, whatever its attributes",
        "($(#[$on:meta])* $n:ident) => { $(#[$on])* mod $n { const A: u8 = 1; } };",
        false,
    ),
    (
        "an attribute above an item with a body is not the next item's",
        "($(#[$on:meta])* $n:ident) => { $(#[$on])* pub struct $n { a: u8 } mod u; };",
        false,
    ),
    (
        "a mod under a cfg(test) the macro writes loads nothing shipped",
        "($($n:ident)*) => { $(#[cfg(test)] pub(crate) mod $n;)* };",
        false,
    ),
    (
        "nor one under a cfg(all(test, ..)) and what the macro is given",
        "($(#[$on:meta])* $n:ident) => { #[cfg(all(test, unix))] $(#[$on])* mod $n; };",
        false,
    ),
    (
        "an item a repetition may leave out takes no attribute away",
        "($(#[$on:meta])* $($n:ident)*) => { $(#[$on])* $(struct $n { a: u8 })* mod u; };",
        true,
    ),
    (
        "nor does one that ends in a semicolon",
        "($(#[$on:meta])* $($n:path)*) => { $(#[$on])* $(use $n;)* mod u; };",
        true,
    ),
    (
        "an attribute before `pub(..)` is still the mod's",
        "($(#[$on:meta])*) => { $(#[$on])* pub(crate) mod u; };",
        true,
    ),
    (
        "a cfg(test) covers the first mod of a repetition only",
        "($($n:ident)*) => { #[cfg(test)] $(mod $n;)* };",
        true,
    ),
    (
        "a cfg(test) a repetition may leave out covers nothing",
        "($(@ $a:tt)? $n:ident) => { $(#[cfg(test)] #[doc = $a])? mod $n; };",
        true,
    ),
    (
        "a cfg(test) above an item the macro is given is that item's",
        "($i:item $n:ident) => { #[cfg(test)] $i mod $n; };",
        true,
    ),
    (
        "a cfg a shipped build can satisfy covers nothing",
        "($n:ident) => { #[cfg(any(test, unix))] mod $n; };",
        true,
    ),
    (
        "a body a repetition may leave out is none",
        "($n:ident $({ $($b:tt)* })?) => { mod $n $({ $($b)* })? };",
        true,
    ),
    (
        "a path a repetition may leave out leaves the plain name",
        "($(@ $a:tt)?) => { $(#[path = \"u.rs\"] #[doc = $a])? mod gone; };",
        true,
    ),
];

/// Each macro text blinds the scan exactly when it may load `src/t.rs`.
#[test]
fn a_macro_blinds_the_scan_only_where_it_may_load_a_file() -> TestResult {
    let mut wrong = Vec::new();
    for (name, arm, ships) in MACROS {
        let root = format!("#[cfg(test)]\nmod t;\nmacro_rules! load {{\n    {arm}\n}}\n");
        let (judged, err) = judges(&[("src/lib.rs", &root), ("src/u.rs", "")])?;
        if judged != ships {
            wrong.push(format!("{name}: {judged}\n{err}"));
        }
        let blamed = err.contains("src/lib.rs may load a file the scan did not read");
        if blamed != ships {
            wrong.push(format!("{name}: blame {blamed}\n{err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A macro from a crate nobody scanned may write `mod t;` from any text that
/// holds the two words, so only a brace right after the name is a body.
#[test]
fn a_brace_after_other_text_is_no_module_body() -> TestResult {
    for (given, ships) in [
        ("mod t;", true),
        ("mod t => { on }", true),
        ("mod t, { on }", true),
        ("mod t { }", false),
    ] {
        let root = format!("#[cfg(test)]\nmod t;\next::mods! {{ {given} }}\n");
        let (judged, err) = judges(&[("src/lib.rs", &root)])?;
        assert_eq!(judged, ships, "{given}\n{err}");
    }
    Ok(())
}

/// The note about a file nobody read is for the rules that pass test code over.
#[test]
fn a_rule_that_judges_test_code_has_no_note_to_give() -> TestResult {
    let tree = Scratch::new("scan-module-note")?;
    plant(tree.path(), "src/lib.rs", "#[cfg(test)]\nmod t;\n")?;
    plant(tree.path(), "Cargo.toml", "[lib]\npath = \"src/root.in\"\n")?;
    plant(tree.path(), "src/root.in", "")?;
    plant(tree.path(), "src/t.rs", HELPER)?;
    for (rule, noted) in [("raw-process", false), ("unlogged-err-return", true)] {
        let run = tool(tree.path(), &["scan", "--rule", rule])?;
        let (out, err) = text(&run);
        assert_eq!(err.contains("scan note:"), noted, "{rule}\n{out}{err}");
    }
    Ok(())
}

/// A file a macro names is looked for beside each shipped file, so one the walk
/// left out is not hidden by another of its name.
#[cfg(unix)]
#[test]
fn a_link_a_macro_names_is_not_hidden_by_a_file_of_its_name() -> TestResult {
    use std::os::unix::fs::symlink;
    // The link, what it leads to, and the unrelated file of the same name.
    let links = [
        ("src/s.rs", "t.rs", "src/o/s.rs"),
        ("src/s", "../held", "src/o/s/mod.rs"),
        ("src/o/s.rs", "../t.rs", "src/s.rs"),
    ];
    for (link, target, twin) in links {
        for linked in [true, false] {
            let tree = Scratch::new("scan-module-twin")?;
            plant(
                tree.path(),
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ni! { mod s; }\nmod o;\n",
            )?;
            plant(tree.path(), "src/o.rs", "")?;
            plant(tree.path(), "src/t.rs", HELPER)?;
            plant(tree.path(), "held/mod.rs", "")?;
            plant(tree.path(), twin, "")?;
            if linked {
                let link = tree.path().join(link);
                if let Some(above) = link.parent() {
                    std::fs::create_dir_all(above)?;
                }
                symlink(target, link)?;
            }
            let run = tool(tree.path(), &["scan"])?;
            let (out, err) = text(&run);
            assert_eq!(
                out.contains("src/t.rs:2: [unlogged-err-return]"),
                linked,
                "{link}\n{out}{err}"
            );
        }
    }
    Ok(())
}

/// A crate root the manifest spells with an escape is a root, and one that is no
/// `.rs` file is code nobody read. A dependency's directory is neither.
#[test]
fn every_spelling_of_a_crate_root_in_a_manifest_is_read() -> TestResult {
    let under_test = ("src/lib.rs", "#[cfg(test)]\nmod t;\n");
    let roots = [
        ("[[bin]]\nname = \"t\"\npath = \"src/\\u0074.rs\"\n", true),
        (
            "bin = [{ name = 't', path = \"src/\\U00000074\\u002ers\" }]\n",
            true,
        ),
        ("[lib]\npath = \"src/root.in\"\n", true),
        ("lib = { \"path\" = 'src/root.in' }\n", true),
        ("[package]\nbuild=\"src/root.in\"\n", true),
        ("[lib]\npath = \"\"\"\nsrc/root.in\"\"\"\n", true),
        ("[lib]\npath = '''\r\nsrc/root.in'''\n", true),
        ("[lib]\npath = \"\"\"\\\n   src/root.in\"\"\"\n", true),
        (
            "[lib]\npath = \"src/lib.rs\"\n[dependencies]\na = { path = \"src\" }\n",
            false,
        ),
        (
            "[package.metadata.a]\nconfig-path = \"src/root.in\"\n",
            false,
        ),
        (
            "[package]\nreadme = \"src/root.in\"\ndescription = \"a \\\"b\\\"\"\n",
            false,
        ),
    ];
    for (manifest, ships) in roots {
        let files = [
            ("Cargo.toml", manifest),
            under_test,
            ("src/root.in", "mod t;\n"),
        ];
        let (judged, err) = judges(&files)?;
        assert_eq!(judged, ships, "{manifest}\n{err}");
        assert_eq!(
            err.contains("Cargo.toml may load a file the scan did not read"),
            ships && manifest.contains("root.in"),
            "{manifest}\n{err}"
        );
    }
    Ok(())
}

/// The paths of one scan's declarations are bounded together. Past the bound
/// nothing is passed as test code, whichever way a small file asks for them.
#[test]
fn a_small_file_cannot_ask_for_unbounded_paths() -> TestResult {
    // Each name is one a disk may hold, and the path they make is a long one.
    let long = format!("mod {} {{\n", "a".repeat(200)).repeat(18);
    let root = |body: &str| {
        let close = "}\n".repeat(18);
        format!("#[cfg(test)]\nmod t;\n{long}{body}{close}")
    };
    let bodies = [
        "mod a;\n".repeat(6_000),
        "mod a { mod b; }\n".repeat(6_000),
        "mod a { }\n".repeat(12_000),
        "fn a() { mod b; }\n".repeat(6_000),
        format!(
            "#[cfg_attr(unix, {})]\nmod a;\n",
            "path = \"b.rs\", ".repeat(12_000)
        ),
    ];
    for body in bodies {
        let (judged, err) = judges(&[("src/lib.rs", &root(&body))])?;
        assert!(judged, "{}\n{err}", body.get(..40).unwrap_or_default());
        assert!(
            err.contains("src/lib.rs may load a file the scan did not read"),
            "{err}"
        );
    }
    let few = root(&"mod a;\n".repeat(100));
    let (judged, err) = judges(&[("src/lib.rs", &few)])?;
    assert!(!judged, "{err}");
    Ok(())
}
