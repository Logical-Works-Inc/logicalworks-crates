//! Each way `unsafe` got past a check that read text (PR #1498), planted in a crate and
//! given to rustc as the lane gives it; then the lane's judgement of what rustc said.

use std::collections::BTreeSet;
use std::process::Command;

use super::{ADMITTED, FEATURES, NEED_A_C_COMPILER, difference, holders};
use crate::fixture::Fixture;

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// One way past: what `lib.rs` says, the file that holds the rest, and that file's text.
type Way = (&'static str, &'static str, &'static str);

const WAYS: [Way; 9] = [
    (
        "pub mod held;",
        "src/held.rs",
        "#![allow(unsafe_code)]\npub fn f() { unsafe {} }",
    ),
    (
        "pub mod held;",
        "src/held.rs",
        "#![cfg_attr(all(), expect(unsafe_code))]\npub fn f() { unsafe {} }",
    ),
    (
        "#[path = \"held.inc\"] pub mod held;",
        "src/held.inc",
        "pub fn f() { unsafe {} }",
    ),
    (
        "include!(\"../target/held.rs\");",
        "target/held.rs",
        "pub fn f() { unsafe {} }",
    ),
    (
        "#[macro_use] mod held; lent!();",
        "src/held.rs",
        "macro_rules! lent { () => { pub fn f() { unsafe {} } } }",
    ),
    (
        "pub mod held;",
        "src/held.rs",
        "/* /*\n// */ */ pub struct S; unsafe impl Send for S {}",
    ),
    (
        "pub mod held;",
        "src/held.rs",
        "#[unsafe(no_mangle)] pub extern \"C\" fn probe() {}",
    ),
    (
        "pub mod held;",
        "src/held.rs",
        "core::arch::global_asm!(\"\");",
    ),
    (
        "pub mod held;",
        "src/held.rs",
        "pub fn f() { unsafe /* \u{200e} */ {} }",
    ),
];

/// Cargo's report when rustc builds `lib`, with `held` at `file` beside it.
fn report(lib: &str, file: &str, held: &str) -> std::io::Result<String> {
    let fixture = Fixture::claim(&std::env::temp_dir(), "unsafe-boundary")?;
    let root = fixture.path();
    for directory in ["src", "target"] {
        std::fs::create_dir_all(root.join(directory))?;
    }
    std::fs::write(root.join("src/lib.rs"), lib)?;
    std::fs::write(root.join(file), held)?;
    let ran = Command::new("rustc")
        .current_dir(root)
        .args(["--crate-type=lib", "--edition=2024", "--crate-name=probe"])
        .args(["--emit=metadata", "--error-format=json", "src/lib.rs"])
        .args(["--force-warn", "unsafe_code"])
        .output()?;
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{lib} does not build: {said}");
    Ok(said
        .lines()
        .map(|line| format!("{{\"reason\":\"compiler-message\",\"message\":{line}}}\n"))
        .collect())
}

/// No spelling, attribute, macro, file name or folder hides `unsafe` from the lane, and a
/// crate that only talks about it is clean.
#[test]
fn every_way_past_a_text_check_is_named_by_the_compiler() -> Outcome {
    for (lib, file, held) in WAYS {
        let found = holders(&report(lib, file, held)?)?;
        let wrong = difference(&found, &[]);
        assert!(
            wrong.is_some_and(|wrong| wrong.contains("held")),
            "{lib} {held}: {found:?}"
        );
    }
    let quoted = "/// unsafe {}\npub const S: &str = \"unsafe {} global_asm!()\";";
    let found = holders(&report("pub mod held;", "src/held.rs", quoted)?)?;
    assert_eq!(found, BTreeSet::new());
    Ok(())
}

/// The list is exact both ways: one file more, or an admitted file that went silent.
#[test]
fn the_list_is_refused_when_a_file_joins_or_leaves_it() {
    for (target, admitted) in ADMITTED {
        let whole: BTreeSet<String> = admitted.iter().map(|&file| file.to_owned()).collect();
        assert_eq!(difference(&whole, admitted), None, "{target}");
        for &gone in admitted {
            let mut fewer = whole.clone();
            fewer.remove(gone);
            let wrong = difference(&fewer, admitted);
            assert!(wrong.is_some_and(|wrong| wrong.contains(gone)), "{gone}");
        }
        let mut more = whole;
        more.insert("crates/lgwks-std/src/fs.rs".to_owned());
        let wrong = difference(&more, admitted);
        assert!(
            wrong.is_some_and(|wrong| wrong.contains("src/fs.rs")),
            "{target}"
        );
    }
}

/// A feature the lane does not build is one whose module forbids `unsafe` itself, so a
/// new feature of `lgwks_std` joins one list or the other.
#[test]
fn every_feature_is_built_or_its_module_forbids_unsafe() -> Outcome {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../lgwks-std");
    let manifest = std::fs::read_to_string(crate_dir.join("Cargo.toml"))?;
    let (_, after) = manifest.split_once("\n[features]\n").ok_or("no features")?;
    let (table, _) = after.split_once("\n[").ok_or("no table after it")?;
    let declared: BTreeSet<&str> = table
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once(" = ").map(|(name, _)| name))
        .filter(|name| !["default", "core", "standard", "full"].contains(name))
        .collect();
    let known: BTreeSet<&str> = FEATURES
        .iter()
        .flat_map(|set| set.split(','))
        .chain(NEED_A_C_COMPILER)
        .collect();
    assert_eq!(declared, known);
    let lib = std::fs::read_to_string(crate_dir.join("src/lib.rs"))?;
    for module in NEED_A_C_COMPILER {
        let held = format!("\n#[forbid(unsafe_code)]\npub mod {module};\n");
        assert!(lib.contains(&held), "{module} is open and never built");
    }
    Ok(())
}

/// A warning with no file is refused, and a line that is not JSON is an error: neither
/// reads as a clean build.
#[test]
fn a_report_the_lane_cannot_read_is_never_clean() -> Outcome {
    let nameless = r#"{"message":{"code":{"code":"unsafe_code"},"spans":[]}}"#;
    assert!(difference(&holders(nameless)?, &[]).is_some(), "{nameless}");
    for broken in ["warning: usage of an `unsafe` block", "{\"message\":"] {
        assert!(holders(broken).is_err(), "{broken}");
    }
    Ok(())
}
