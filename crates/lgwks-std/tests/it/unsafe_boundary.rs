//! The boundary around the six `unsafe` modules (#345, #263, Director
//! 2026-10-12; larry#1068, Director 2026-12-24).
//!
//! `lgwks_std` carries its own copy of the workspace lint table because Cargo
//! cannot lower one inherited lint, and the copy differs in exactly one entry:
//! `unsafe_code = "allow"`, for the macOS `sysctl` syscall in
//! `src/process/darwin.rs` and the Windows calls in `src/process/windows.rs`
//! (processes), `src/process/windows/launch.rs` (a start inside a job),
//! `src/process/windows/sandbox.rs` (a sandbox for one), `src/fs/windows.rs`
//! (owner-only files and file identity) and `src/fs/capability/windows.rs`
//! (work in a held directory).
//! The compiler no longer refuses `unsafe` anywhere in this crate, so these two
//! tests are what keep the exception to those six files: the table cannot
//! drift from the workspace's, and no other source file may write `unsafe`.
//! Linux reaches its kernel through `rustix` and holds none, so there `src/lib.rs`
//! has the compiler refuse it, in the library and behind any macro; it does the same
//! for the doc examples of every system.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The family of ways past this gate, each proven against the compiler.
mod family;

/// The repository root, two levels above this crate's manifest.
fn workspace() -> Result<PathBuf, Box<dyn std::error::Error>> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("crates/lgwks-std has no workspace above it")?
        .to_path_buf())
}

/// Every `name = "level"` entry under the tables whose header starts with
/// `prefix`, keyed by `<table suffix>.<name>`.
///
/// The manifests write each lint as one `name = "level"` line under a
/// `[...lints.<group>]` header, so a line reader is the whole grammar needed.
fn lint_entries(manifest: &str, prefix: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut group: Option<String> = None;
    for line in manifest.lines().map(str::trim) {
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            group = header.strip_prefix(prefix).map(str::to_owned);
            continue;
        }
        let Some(group) = group.as_deref() else {
            continue;
        };
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((name, level)) = line.split_once('=') {
            entries.insert(
                format!("{group}.{}", name.trim()),
                level.trim().trim_matches('"').to_owned(),
            );
        }
    }
    entries
}

/// Every entry equals the workspace's but `rust.unsafe_code`, which is the
/// one admitted difference; no entry is missing and none is added.
#[test]
fn lint_table_matches_the_workspace_but_for_unsafe() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace()?;
    let mut expected = lint_entries(
        &std::fs::read_to_string(root.join("Cargo.toml"))?,
        "workspace.lints.",
    );
    let mut actual = lint_entries(
        &std::fs::read_to_string(root.join("crates/lgwks-std/Cargo.toml"))?,
        "lints.",
    );
    assert!(
        expected.len() > 60,
        "the workspace table was read whole: {} entries",
        expected.len()
    );
    assert_eq!(
        expected.remove("rust.unsafe_code").as_deref(),
        Some("forbid"),
        "the workspace forbids unsafe everywhere else"
    );
    assert_eq!(
        actual.remove("rust.unsafe_code").as_deref(),
        Some("allow"),
        "lgwks_std admits the darwin and windows syscall modules"
    );
    assert_eq!(
        actual, expected,
        "every other lint in lgwks_std equals the workspace's"
    );
    Ok(())
}

/// Every file under `dir`, recursively, whatever its name: `#[path]` and `include!`
/// compile any of them.
fn every_file(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            every_file(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Whether `line` is a comment and nothing else. One that holds a quote or closes a
/// block comment may end a string or a comment of the lines before it, with code
/// behind.
fn is_prose(line: &str) -> bool {
    line.trim_start().starts_with("//") && !line.contains('"') && !line.contains("*/")
}

/// Whether `text` may write `unsafe` code: the word itself, or the one macro that
/// needs no keyword, anywhere but in a comment line. What stands beside the word is
/// not judged, so no spelling hides it.
fn contains_unsafe_opener(text: &str) -> bool {
    text.lines().filter(|line| !is_prose(line)).any(|line| {
        line.split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .any(|word| matches!(word, "unsafe" | "global_asm"))
    })
}

/// Whether the compiler refuses `unsafe` in the whole file `text`: the attribute
/// is its first line of code. Anywhere further down it may be inside a comment, a
/// string, or an inline module that it covers alone.
fn forbids_unsafe(text: &str) -> bool {
    text.lines()
        .find(|line| !line.is_empty() && !line.starts_with("//"))
        .is_some_and(|line| line.starts_with("#![forbid(unsafe_code)]"))
}

/// Whether the file at `path` may write `unsafe`, for itself or in a macro that another
/// file expands. Bytes that are not UTF-8 are no Rust to the compiler, so how they read
/// decides nothing.
fn may_write_unsafe(path: &Path) -> std::io::Result<bool> {
    let bytes = std::fs::read(path)?;
    Ok(contains_unsafe_opener(&String::from_utf8_lossy(&bytes)))
}

/// A folder access whose decisions sit beside its system calls reopens the
/// `unsafe` file at each change of a decision, as the Windows one did three times in
/// two weeks. Each file beside that seam is held to safe code by the compiler.
#[test]
fn the_decisions_beside_a_syscall_module_are_held_to_safe_code()
-> Result<(), Box<dyn std::error::Error>> {
    for partial in [
        "// #![forbid(unsafe_code)]",
        "/*\n#![forbid(unsafe_code)]\n*/",
        "mod inner {\n#![forbid(unsafe_code)]\n}",
        "#![doc = \"\n#![forbid(unsafe_code)]\n\"]",
    ] {
        assert!(!forbids_unsafe(partial), "{partial} covers the file");
    }
    let seam = workspace()?.join("crates/lgwks-std/src/fs/capability/windows");
    let mut beside = Vec::new();
    for entry in std::fs::read_dir(&seam)? {
        let path = entry?.path();
        if path.is_file() && !path.ends_with("tests.rs") {
            let forbids = forbids_unsafe(&std::fs::read_to_string(&path)?);
            assert!(forbids, "{} may write unsafe", path.display());
            beside.push(path);
        }
    }
    let names = seam.join("names.rs");
    assert!(beside.contains(&names), "the decisions are in {beside:?}");
    Ok(())
}

/// No file of this crate writes `unsafe` except the six named syscall modules and their
/// own tests. The tests that quote it are named here, and the compiler holds each to
/// safe code.
#[test]
fn only_the_named_syscall_modules_use_unsafe() -> Result<(), Box<dyn std::error::Error>> {
    let crate_dir = workspace()?.join("crates/lgwks-std");
    let admitted = [
        "process/darwin",
        "process/windows",
        "process/windows/launch",
        "process/windows/sandbox",
        "fs/windows",
        "fs/capability/windows",
    ]
    .map(|module| crate_dir.join("src").join(module));
    let (modules, tests) = (
        admitted
            .each_ref()
            .map(|module| module.with_extension("rs")),
        admitted.each_ref().map(|module| module.join("tests.rs")),
    );
    let mut files = Vec::new();
    every_file(&crate_dir, &mut files)?;
    assert!(
        files.len() > 20,
        "the crate's sources were walked: {}",
        files.len()
    );
    let mut offenders = Vec::new();
    for file in files
        .iter()
        .filter(|file| !modules.contains(file) && !tests.contains(file))
    {
        let inside = file.strip_prefix(&crate_dir)?;
        if ["Cargo.toml", "INVARIANTS.md", "target"]
            .iter()
            .any(|plain| inside.starts_with(plain))
        {
            continue;
        }
        let quotes = [
            "tests/codec_contract.rs",
            "tests/glob_allocation.rs",
            "tests/http_alloc.rs",
            "tests/it/unsafe_boundary.rs",
            "tests/it/unsafe_boundary",
        ]
        .iter()
        .any(|quoting| inside.starts_with(quoting));
        let refused = quotes && forbids_unsafe(&std::fs::read_to_string(file)?);
        if !refused && may_write_unsafe(file)? {
            offenders.push(file.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "unsafe outside the six syscall modules: {offenders:?}"
    );
    let [darwin, windows @ ..] = modules;
    let darwin = std::fs::read_to_string(darwin)?;
    assert!(
        darwin.contains("unsafe extern \"C\""),
        "the admitted macOS module is the one that declares the syscall"
    );
    for module in windows {
        let text = std::fs::read_to_string(&module)?;
        assert_eq!(
            text.matches("unsafe extern \"system\" {").count(),
            1,
            "each admitted Windows module declares its calls in one block: {}",
            module.display()
        );
    }
    Ok(())
}

/// The Windows modules are built for Windows alone, so their `unsafe` reaches no
/// other target; the launch and the sandbox are children of the process one.
#[test]
fn the_windows_modules_are_compiled_on_windows_alone() -> Result<(), Box<dyn std::error::Error>> {
    let parent = std::fs::read_to_string(workspace()?.join("crates/lgwks-std/src/fs.rs"))?;
    assert!(
        parent.contains("#[cfg(all(windows, feature = \"fs-raw\"))]\nmod windows;"),
        "fs.rs declares `mod windows` for Windows alone"
    );
    let parent =
        std::fs::read_to_string(workspace()?.join("crates/lgwks-std/src/fs/capability.rs"))?;
    assert!(
        parent.contains("#[cfg(windows)]\nmod windows;"),
        "capability.rs declares `mod windows` for Windows alone"
    );
    let parent = std::fs::read_to_string(workspace()?.join("crates/lgwks-std/src/process.rs"))?;
    assert!(
        parent.contains("#[cfg(windows)]\nmod windows;"),
        "process.rs declares `mod windows` for Windows alone"
    );
    Ok(())
}

/// A newline between the keyword and its opener hides no block.
#[test]
fn unsafe_across_a_newline_still_opens_a_block() {
    assert!(
        contains_unsafe_opener("unsafe\n{ }"),
        "a newline is still whitespace"
    );
}

/// Repeated spaces and tabs between the keyword and its opener hide no function.
#[test]
fn unsafe_across_spaces_still_opens_a_function() {
    assert!(
        contains_unsafe_opener("unsafe  fn f() {}"),
        "two spaces still separate the keyword"
    );
    assert!(
        contains_unsafe_opener("unsafe\tfn f() {}"),
        "a tab still separates the keyword"
    );
}

/// A Rust 2024 unsafe attribute opens unsafe code even with no keyword.
#[test]
fn an_unsafe_attribute_opens_unsafe_code() {
    assert!(
        contains_unsafe_opener("#[unsafe(no_mangle)]"),
        "the attribute is an opener"
    );
}

/// A refusal inside a line comment asks the compiler for nothing.
#[test]
fn a_commented_refusal_grants_no_cover() {
    assert!(
        !forbids_unsafe("// #![forbid(unsafe_code)]\nunsafe { }"),
        "a comment is not a refusal"
    );
    assert!(
        forbids_unsafe("#![forbid(unsafe_code)]\nunsafe { }"),
        "a real line is a refusal"
    );
    assert!(
        contains_unsafe_opener("// #![forbid(unsafe_code)]\nunsafe { }"),
        "the block after the comment is still caught"
    );
}

/// A comment between the keyword and its opener hides no block, and a macro
/// arm that expands its fragment after `unsafe` is an opener.
#[test]
fn a_comment_or_a_macro_fragment_after_unsafe_still_opens_a_block() {
    for (text, why) in [
        ("unsafe /* hidden */ { }", "a block comment is a gap"),
        ("unsafe // hidden\n{ }", "a line comment is a gap"),
        ("unsafe /* a */ /* b */\nfn f() {}", "comments chain"),
        (
            "($body:block) => { unsafe $body }",
            "a macro fragment expands into a block",
        ),
    ] {
        assert!(contains_unsafe_opener(text), "{why}: {text}");
    }
    assert!(
        !contains_unsafe_opener("/// Callers stay in safe code; unsafe is refused."),
        "a comment line opens nothing"
    );
    for hidden in ["let s = \"\n// \"; unsafe {}", "/*\n// */ unsafe {}"] {
        assert!(contains_unsafe_opener(hidden), "code behind: {hidden}");
    }
}
