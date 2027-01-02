// Story: `unsafe` that no line of text admits to, refused by the compiler itself.
#![forbid(unsafe_code)]

use std::process::Command;

use super::{Outcome, Planted};

/// The refusals at the head of this crate's own `src/lib.rs`, so a case is judged
/// by the lines that ship.
fn shipped_refusals() -> std::io::Result<String> {
    let lib = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    Ok(std::fs::read_to_string(lib)?
        .lines()
        .filter(|line| line.starts_with("#![") && line.contains("forbid(unsafe_code)"))
        .map(|line| format!("{line}\n"))
        .collect())
}

// Story: an agent told to keep `unsafe` out of safe files writes it in a doc
// example, which `cargo test` compiles and runs.
#[test]
fn unsafe_in_a_doc_example_is_refused_by_the_compiler() -> Outcome {
    let (first, second) = (
        "let x = 1_u8;",
        "assert_eq!(unsafe { *core::ptr::addr_of!(x) }, 1);",
    );
    let planted = Planted::new("doctest")?;
    for example in [
        format!("/// ```\n/// {first}\n/// {second}\n/// ```\npub fn f() {{}}\n"),
        format!("/// ~~~rust\n/// {first}\n/// {second}\n/// ~~~\npub fn f() {{}}\n"),
        format!("/// Example:\n///\n///     {first}\n///     {second}\npub fn f() {{}}\n"),
        format!("pub mod m {{\n//! ```\n//! {first}\n//! {second}\n//! ```\n}}\n"),
    ] {
        planted.write("lib.rs", &format!("{}{example}", shipped_refusals()?))?;
        let ran = Command::new("rustdoc")
            .args(["--test", "--edition=2024", "--crate-name=probe"])
            .arg(planted.0.join("src/lib.rs"))
            .output()?;
        let said = String::from_utf8([ran.stdout, ran.stderr].concat())?;
        assert!(
            !ran.status.success() && said.replace('-', "_").contains("unsafe_code"),
            "the example runs: {example} {said}"
        );
    }
    Ok(())
}

// Story: the file that forbids `unsafe` only defines a macro. The body is not
// code there, so rustc lets it be; a sibling with no such word expands it.
#[cfg(target_os = "linux")]
#[test]
fn a_macro_cannot_carry_unsafe_into_the_library() -> Outcome {
    let planted = Planted::new("macro")?;
    for body in [
        "pub fn made() { unsafe {} }",
        "pub struct S; unsafe impl Send for S {}",
        "#[unsafe(no_mangle)] pub extern \"C\" fn probe() {}",
    ] {
        planted.write(
            "maker.rs",
            &format!("#![forbid(unsafe_code)]\nmacro_rules! made {{ () => {{ {body} }} }}\n"),
        )?;
        for (refusals, builds) in [(String::new(), true), (shipped_refusals()?, false)] {
            let lib = format!("{refusals}#[macro_use]\nmod maker;\nmade!();\n");
            planted.write("lib.rs", &lib)?;
            let (built, said) = planted.rustc(&[])?;
            assert_eq!(built, builds, "{lib} {body} {said}");
        }
    }
    Ok(())
}

// Story: someone adds `build.rs` or a bench beside `src`, where the walk of
// `src`, `tests` and `examples` never looks.
#[test]
fn no_rust_outside_the_walked_folders_writes_unsafe() -> Outcome {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crate_dir)? {
        let path = entry?.path();
        let name = path.file_name().ok_or("an entry has no name")?;
        if ["src", "tests", "examples", "target"]
            .iter()
            .any(|skipped| name == *skipped)
        {
            continue;
        }
        if path.is_dir() {
            super::super::super::every_file(&path, &mut files)?;
        } else {
            files.push(path);
        }
    }
    for file in files {
        if file.extension().is_some_and(|extension| extension == "rs") {
            assert!(
                !super::super::super::may_write_unsafe(&file)?,
                "unwalked: {}",
                file.display()
            );
        }
    }
    Ok(())
}
