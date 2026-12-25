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
const CASES: [Case; 38] = [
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
    (
        "a mod in a macro repetition may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"t.rs\"]\nmod sim_t;\nmacro_rules! load {\n    ($($name:ident),*) => { $(pub mod $name;)* };\n}\nload!(t);\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "so may one in a repetition of a repetition",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"t.rs\"]\nmod sim_t;\nmacro_rules! load {\n    ($($($name:ident)*),*) => { mod held { $($(pub mod $name;)*)* } };\n}\nload!(t);\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "so may one whose semicolon separates the repetition",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"t.rs\"]\nmod sim_t;\nmacro_rules! load {\n    ($($name:ident),*) => { $(mod $name);*; };\n}\nload!(t);\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "so may one in a macro another macro writes",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\n#[path = \"t.rs\"]\nmod sim_t;\nmake! { macro_rules! load { ($($name:ident)*) => { $(mod $name;)* }; } }\nload!(t);\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a mod written out in a repetition ships its file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($(pub $on:literal)?) => { $(const ON: u8 = $on; pub mod t;)? };\n}\nload!(pub 1);\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a #[path] in a repetition ships its file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($($name:ident)*) => { $(#[path = \"t.rs\"] mod $name { })* };\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "an include in a repetition ships its file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($($name:ident)*) => { $(mod $name { include!(\"t.rs\"); })* };\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "an include of a path a repetition holds may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($($at:literal)*) => { $(include!($at);)* };\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "an include a macro writes is from the file that calls the macro",
        &[
            ("src/lib.rs", "#[macro_use]\nmod load;\nmod a;\n"),
            (
                "src/load.rs",
                "macro_rules! load {\n    () => { include!(\"t.rs\"); };\n}\n",
            ),
            ("src/a/mod.rs", "#[cfg(test)]\nmod t;\nload!();\n"),
            ("src/a/t.rs", HELPER),
        ],
        &["src/a/t.rs"],
    ),
    (
        "a mod whose attribute only a macro knows may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($(#[$on:meta])*) => { $(#[$on])* mod u; };\n}\nload!(#[doc = \"u\"]);\n",
            ),
            ("src/t.rs", HELPER),
            ("src/u.rs", ""),
        ],
        &["src/t.rs"],
    ),
    (
        "so may one whose conditional attribute only a macro knows",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! load {\n    ($on:meta) => { #[cfg_attr(unix, $on)] mod u; };\n}\nload!(path = \"t.rs\");\n",
            ),
            ("src/t.rs", HELPER),
            ("src/u.rs", ""),
        ],
        &["src/t.rs"],
    ),
    (
        "include under another name may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nuse core::include as load;\nload!(\"t.rs\");\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "include handed to a macro may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! call {\n    ($with:ident, $at:literal) => { $with!($at); };\n}\ncall!(include, \"t.rs\");\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "an included file that is no Rust file may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ninclude!(\"parts.in\");\n",
            ),
            ("src/t.rs", HELPER),
            ("src/parts.in", "#[path = \"t.rs\"]\npub mod shipped;\n"),
        ],
        &["src/t.rs"],
    ),
    (
        "so may a module in a file that is no Rust file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\n#[path = \"parts.in\"]\nmod parts;\n",
            ),
            ("src/t.rs", HELPER),
            ("src/parts.in", "#[path = \"t.rs\"]\npub mod shipped;\n"),
        ],
        &["src/t.rs"],
    ),
    (
        "a path only another system reads may name any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\n#[path = r\".\\t.rs\"]\nmod g;\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a shipped module no build has a file for loads nothing",
        &[
            ("src/lib.rs", "#[cfg(test)]\nmod t;\nmod gone;\n"),
            ("src/t.rs", HELPER),
        ],
        &[],
    ),
    (
        "an include of a file a build may write may load any file",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ninclude!(\"gone.rs\");\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "so may one a macro names",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\ncfg_if! { if #[cfg(unix)] { mod gone; } }\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &["src/t.rs"],
    ),
    (
        "a path for each system needs no file by the plain name",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\n#[cfg_attr(unix, path = \"u.rs\")]\n#[cfg_attr(windows, path = \"w.rs\")]\nmod sys;\n",
            ),
            ("src/t.rs", HELPER),
            ("src/u.rs", ""),
            ("src/w.rs", ""),
        ],
        &[],
    ),
    (
        "a mod with a body in a macro loads nothing",
        &[
            (
                "src/lib.rs",
                "#[cfg(test)]\nmod t;\nmacro_rules! hold {\n    ($name:ident) => { mod $name { const INCLUDE: u8 = 1; } };\n}\n",
            ),
            ("src/t.rs", HELPER),
        ],
        &[],
    ),
];

/// Every case is judged as a build without `test` would compile it.
#[test]
fn a_file_is_test_code_only_when_nothing_ships_it() -> TestResult {
    let mut wrong = Vec::new();
    for (name, files, reported) in CASES {
        let tree = Scratch::new("scan-module-files")?;
        for &(path, contents) in files {
            plant(tree.path(), path, contents)?;
        }
        let run = tool(tree.path(), &["scan"])?;
        let (out, err) = text(&run);
        for &(path, contents) in files {
            if contents.contains("return Err") {
                let judged = out.contains(&format!("{path}:"));
                if judged != reported.contains(&path) {
                    wrong.push(format!("{name}: {path}\n{out}{err}"));
                }
            }
        }
        let expected = i32::from(!reported.is_empty());
        if run.status.code() != Some(expected) {
            wrong.push(format!("{name}: {:?}\n{out}{err}", run.status.code()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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

/// The verdict does not depend on the directory the tool runs in: from inside
/// `src` it still finds the manifest above, and reads its roots from there.
#[test]
fn a_scan_from_inside_src_reads_the_same_roots() -> TestResult {
    let tree = Scratch::new("scan-module-inside")?;
    plant(
        tree.path(),
        "Cargo.toml",
        "[[bin]]\nname = \"t\"\npath = \"src/t.rs\"\n",
    )?;
    plant(
        tree.path(),
        "src/lib.rs",
        "#[cfg(test)]\nmod t;\n#[cfg(test)]\nmod u;\n",
    )?;
    plant(tree.path(), "src/t.rs", HELPER)?;
    plant(tree.path(), "src/u.rs", HELPER)?;
    let runs: [&[&str]; 4] = [
        &["scan"],
        &["scan", "lib.rs", "t.rs", "u.rs"],
        &["scan", "../src"],
        &["scan", ".."],
    ];
    for args in runs {
        let run = tool(&tree.path().join("src"), args)?;
        let (out, err) = text(&run);
        assert!(
            out.contains("t.rs:2: [unlogged-err-return]"),
            "{args:?}\n{out}{err}"
        );
        assert!(!out.contains("u.rs:"), "{args:?}\n{out}{err}");
        assert_eq!(run.status.code(), Some(1), "{args:?}\n{out}{err}");
    }
    Ok(())
}

/// A shipped module whose file was not named may load any other, and so may the
/// file a conditional path falls back on.
#[test]
fn a_file_left_out_of_a_partial_scan_exempts_nothing() -> TestResult {
    let left_out = [
        "mod s;\n",
        "#[cfg_attr(windows, path = \"w.rs\")]\nmod s;\n",
    ];
    for declared in left_out {
        let tree = Scratch::new("scan-module-left-out")?;
        let root = format!("#[cfg(test)]\nmod t;\n{declared}");
        plant(tree.path(), "src/lib.rs", &root)?;
        plant(tree.path(), "src/w.rs", "")?;
        plant(tree.path(), "src/t.rs", HELPER)?;
        plant(tree.path(), "src/s.rs", "#[path = \"t.rs\"]\nmod t;\n")?;
        let args = ["scan", "src/lib.rs", "src/w.rs", "src/t.rs"];
        let run = tool(tree.path(), &args)?;
        let (out, err) = text(&run);
        assert!(
            out.contains("src/t.rs:2: [unlogged-err-return]"),
            "{declared}{out}{err}"
        );
    }
    Ok(())
}

/// The walk follows no link, so shipped code behind one is code the scan did
/// not read. A link nothing shipped goes through costs nothing.
#[cfg(unix)]
#[test]
fn a_link_the_walk_does_not_follow_exempts_nothing() -> TestResult {
    use std::os::unix::fs::symlink;
    let links = [
        ("mod s;\n", "t.rs", "src/s.rs", true),
        (
            "#[cfg_attr(windows, path = \"w.rs\")]\nmod s;\n",
            "../held",
            "src/s",
            true,
        ),
        ("", "../held", "src/s", false),
    ];
    for (declared, target, link, reported) in links {
        let tree = Scratch::new("scan-module-link")?;
        let root = format!("#[cfg(test)]\nmod t;\n{declared}");
        plant(tree.path(), "src/lib.rs", &root)?;
        plant(tree.path(), "src/w.rs", "")?;
        plant(tree.path(), "src/t.rs", HELPER)?;
        plant(tree.path(), "held/mod.rs", "")?;
        symlink(target, tree.path().join(link))?;
        let run = tool(tree.path(), &["scan"])?;
        let (out, err) = text(&run);
        assert_eq!(
            out.contains("src/t.rs:2: [unlogged-err-return]"),
            reported,
            "{declared}{out}{err}"
        );
    }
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
