//! The shipped `lgwks-ast scan` over crates whose test code is in files of its
//! own, and over every spelling of a returned failure (#946, ADR 0135).
//!
//! Each case is a crate on disk and the findings its reader sees. A file only a
//! test-only `mod` loads is test code; every other way a file can ship keeps it
//! judged, and what the scan could not read excuses nothing.

#![cfg(all(feature = "scan", feature = "tool"))]

use crate::cli::{plant, text, tool};
use crate::scratch::Scratch;

/// What a test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A helper with one unlogged return on its second line.
const HELPER: &str = "fn helper(v: u8) -> Result<(), u8> {\n    return Err(v);\n}\n";

/// A crate as its files, and the files whose helper is reported.
type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

/// Every way a helper file can be loaded, by name.
const CASES: [Case; 17] = [
    (
        "a file a cfg(test) #[path] mod loads is test code",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"sim_x.rs\"]\nmod sim_x;\n",
            ),
            ("src/sim_x.rs", HELPER),
        ],
        &[],
    ),
    (
        "so is one a cfg(all(test, ..)) mod loads, and what it loads",
        &[
            ("src/lib.rs", "#[cfg(all(test, unix))]\nmod t;\n"),
            ("src/t.rs", "mod deeper;\n"),
            ("src/t/deeper.rs", HELPER),
        ],
        &[],
    ),
    (
        "a cfg a shipped build can satisfy exempts nothing",
        &[
            ("src/lib.rs", "#[cfg(any(test, unix))]\nmod t;\n"),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a file loaded twice ships when one mod ships",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod both;\n#[path = \"both.rs\"]\nmod again;\n",
            ),
            ("src/both.rs", HELPER),
        ],
        &["src/both.rs"],
    ),
    (
        "a file shipped code includes ships",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod both;\nmod shipped {\n    include!(\"both.rs\");\n}\n",
            ),
            ("src/both.rs", HELPER),
        ],
        &["src/both.rs"],
    ),
    (
        "a build script a test loads ships",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"../build.rs\"]\nmod build;\n",
            ),
            ("build.rs", HELPER),
        ],
        &["build.rs"],
    ),
    (
        "a binary a test loads ships",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"bin/tool.rs\"]\nmod tool;\n",
            ),
            ("src/bin/tool.rs", HELPER),
        ],
        &["src/bin/tool.rs"],
    ),
    (
        "a crate root the manifest names ships",
        &[
            ("Cargo.toml", "[[bin]]\nname = \"t\"\npath = 'src/odd.rs'\n"),
            ("src/lib.rs", "#[cfg(test)]\nmod odd;\n"),
            ("src/odd.rs", HELPER),
        ],
        &["src/odd.rs"],
    ),
    (
        "a file no declaration loads ships",
        &[("src/lib.rs", ""), ("src/orphan.rs", HELPER)],
        &["src/orphan.rs"],
    ),
    (
        "a mod a macro writes ships what it names",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ncfg_if! { if #[cfg(unix)] { #[path = \"t.rs\"] mod u; } }\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a mod in a function body loads beside its file",
        &[
            ("src/lib.rs", "mod a;\n#[cfg(test)]\nmod t;\n"),
            (
                "src/a.rs",
                "fn f() {\n    #[path = \"t.rs\"]\n    mod t;\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a conditional path ships both files it can load",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\n#[cfg(test)]\nmod u;\n#[cfg_attr(unix, path = \"t.rs\")]\nmod u;\n",
            ),
            ("src/t.rs", HELPER),
            ("src/u.rs", HELPER),
        ],
        &["src/t.rs", "src/u.rs"],
    ),
    (
        "files that load each other and nothing else ship",
        &[
            ("src/lib.rs", ""),
            ("src/a.rs", "#[cfg(test)]\n#[path = \"b.rs\"]\nmod b;\n"),
            (
                "src/b.rs",
                "#[cfg(test)]\n#[path = \"a.rs\"]\nmod a;\nfn helper(v: u8) -> Result<(), u8> {\n    return Err(v);\n}\n",
            ),
        ],
        &["src/b.rs"],
    ),
    (
        "a path only a macro knows, in shipped code, may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($at:literal) => { #[path = $at] mod u; };\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a generated include names no file here",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/table.rs\"));\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &[],
    ),
    (
        "a test-only path nothing here can read exempts no file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"\\u{74}.rs\"]\nmod t;\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a file that loads itself under test is judged once",
        &[
            ("src/lib.rs", "#[cfg(test)]\nmod t;\n"),
            (
                "src/t.rs",
                "#[path = \"t.rs\"]\nmod t;\nfn helper(v: u8) -> Result<(), u8> {\n    return Err(v);\n}\n",
            ),
        ],
        &[],
    ),
];

/// Every case is judged as a build without `test` would compile it.
#[test]
fn a_file_is_test_code_only_when_nothing_ships_it() -> TestResult {
    for (name, files, reported) in CASES {
        let tree = Scratch::new("scan-module-files")?;
        for &(path, contents) in files {
            plant(tree.path(), path, contents)?;
        }
        let run = tool(tree.path(), &["scan"])?;
        let (out, err) = text(&run);
        for &(path, contents) in files {
            if contents.contains("return Err") {
                assert_eq!(
                    out.contains(&format!("{path}:")),
                    reported.contains(&path),
                    "{name}: {path}\n{out}{err}"
                );
            }
        }
        let expected = i32::from(!reported.is_empty());
        assert_eq!(run.status.code(), Some(expected), "{name}\n{out}{err}");
    }
    Ok(())
}

/// A shipped file the scan could not read may load any other, so nothing is
/// passed as test code beside it.
#[test]
fn a_shipped_file_the_scan_cannot_read_exempts_nothing() -> TestResult {
    let broken: [&[u8]; 2] = [b"fn broken( {", &[0xff, 0xfe]];
    for contents in broken {
        let tree = Scratch::new("scan-module-unread")?;
        plant(
            tree.path(),
            "src/lib.rs",
            "mod gone;\n#[cfg(test)]\nmod t;\n",
        )?;
        plant(tree.path(), "src/t.rs", HELPER)?;
        std::fs::write(tree.path().join("src/gone.rs"), contents)?;
        let run = tool(tree.path(), &["scan"])?;
        let (out, err) = text(&run);
        assert!(
            out.contains("src/t.rs:2: [unlogged-err-return]"),
            "{out}{err}"
        );
        assert_eq!(run.status.code(), Some(2), "{out}{err}");
    }
    Ok(())
}

/// Files named without their crate root: whether `src/a.rs` is a module or a
/// root is unknown, so its test-only `mod b;` proves nothing of `src/b.rs`.
#[test]
fn a_file_named_without_its_parent_exempts_nothing_it_only_may_load() -> TestResult {
    let tree = Scratch::new("scan-module-partial")?;
    plant(tree.path(), "src/lib.rs", "mod a;\nmod b;\n")?;
    plant(tree.path(), "src/a.rs", "#[cfg(test)]\nmod b;\n")?;
    plant(tree.path(), "src/b.rs", HELPER)?;
    let run = tool(tree.path(), &["scan", "src/a.rs", "src/b.rs"])?;
    let (out, err) = text(&run);
    assert!(
        out.contains("src/b.rs:2: [unlogged-err-return]"),
        "{out}{err}"
    );
    Ok(())
}

/// A scan of `src` alone still learns its crate's roots, from the manifest
/// above it, and does not count that manifest.
#[test]
fn a_scan_below_the_manifest_reads_its_roots() -> TestResult {
    let tree = Scratch::new("scan-module-manifest")?;
    plant(
        tree.path(),
        "a/Cargo.toml",
        "[[bin]]\nname = \"t\"\npath = \"src/odd.rs\"\n",
    )?;
    plant(tree.path(), "a/src/lib.rs", "#[cfg(test)]\nmod odd;\n")?;
    plant(tree.path(), "a/src/odd.rs", HELPER)?;
    let run = tool(tree.path(), &["scan", "a/src"])?;
    let (out, err) = text(&run);
    assert!(
        out.contains("a/src/odd.rs:2: [unlogged-err-return]"),
        "{out}{err}"
    );
    assert!(err.contains("1 findings across 2 files"), "{out}{err}");
    Ok(())
}

/// One failure in every other spelling is reported by the raise rule, and by a
/// whole scan not at all.
#[test]
fn the_raise_rule_reads_what_a_whole_scan_leaves_out() -> TestResult {
    let tree = Scratch::new("scan-raise")?;
    plant(
        tree.path(),
        "src/lib.rs",
        "fn a(v: u8) -> Result<(), u8> {\n    Err(v)?;\n    Ok(())\n}\n\nfn b(v: u8) -> Result<(), u8> {\n    Err(v)\n}\n\nfn c() -> Result<(), E> {\n    step().map_err(|cause| E::Step { cause })?;\n    Ok(())\n}\n",
    )?;
    let whole = tool(tree.path(), &["scan"])?;
    let (out, err) = text(&whole);
    assert_eq!(whole.status.code(), Some(0), "{out}{err}");
    let wide = tool(
        tree.path(),
        &[
            "scan",
            "--rule",
            "unlogged-err-raise",
            "--rule",
            "unlogged-err-return",
        ],
    )?;
    let (out, err) = text(&wide);
    assert_eq!(wide.status.code(), Some(1), "{out}{err}");
    for line in [2, 7, 11] {
        assert!(
            out.contains(&format!("src/lib.rs:{line}: [unlogged-err-raise]")),
            "{out}{err}"
        );
    }
    assert!(err.contains("3 findings across 1 files"), "{out}{err}");
    Ok(())
}

/// A module name long enough to cost its length again for every declaration
/// under it is not followed, and in shipped code nothing is passed beside it.
#[test]
fn a_module_path_past_the_bound_is_not_followed() -> TestResult {
    let long = "a".repeat(5_000);
    let inner = "mod x;\n".repeat(2_000);
    let tree = Scratch::new("scan-module-long")?;
    plant(
        tree.path(),
        "src/lib.rs",
        &format!("#[cfg(test)]\nmod t;\nmod {long} {{\n{inner}}}\n"),
    )?;
    plant(tree.path(), "src/t.rs", HELPER)?;
    let run = tool(tree.path(), &["scan"])?;
    let (out, err) = text(&run);
    assert!(
        out.contains("src/t.rs:2: [unlogged-err-return]"),
        "{out}{err}"
    );
    Ok(())
}
