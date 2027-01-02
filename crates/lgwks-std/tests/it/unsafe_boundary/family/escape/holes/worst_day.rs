// Story: the gate excuses a file, or never opens it, and rustc builds `unsafe` from it.
#![forbid(unsafe_code)]

use std::process::Command;

use super::{Outcome, Planted, shipped_refusals};

/// Rustc holds the planted crate to be `unsafe`, whatever the gate says of it.
fn assert_unsafe_to_rustc(planted: &Planted, lib: &str) -> Outcome {
    let (built, said) = planted.rustc(&["--forbid=unsafe_code"])?;
    assert!(
        !built && said.replace('-', "_").contains("unsafe_code"),
        "not unsafe to rustc: {lib} {said}"
    );
    Ok(())
}

// Story: a file swears `forbid(unsafe_code)`, so the gate skips it, and only
// defines a macro. A sibling that never says the word expands it. The library's
// own refusal is off on macOS and Windows, and never reaches tests or examples.
#[test]
fn a_file_that_forbids_unsafe_cannot_lend_it_to_a_sibling() -> Outcome {
    let bodies = [
        "pub fn made() { unsafe {} }",
        "pub struct S; unsafe impl Send for S {}",
        "#[unsafe(no_mangle)] pub extern \"C\" fn probe() {}",
        "core::arch::global_asm!(\"\");",
    ];
    let planted = Planted::new("lent")?;
    let mut missed = Vec::new();
    for body in bodies {
        planted.write(
            "maker.rs",
            &format!("#![forbid(unsafe_code)]\nmacro_rules! made {{ () => {{ {body} }} }}\n"),
        )?;
        let lib = "#[macro_use]\nmod maker;\nmade!();\n";
        if cfg!(target_os = "macos") {
            planted.write("lib.rs", &format!("{}{lib}", shipped_refusals()?))?;
            let (built, said) = planted.rustc(&[])?;
            assert!(built, "the shipped refusals already stop it: {body} {said}");
        }
        planted.write("lib.rs", lib)?;
        assert_unsafe_to_rustc(&planted, body)?;
        if !planted.gate_names_a_file()? {
            missed.push(body);
        }
    }
    assert!(missed.is_empty(), "unsafe lent past the gate: {missed:#?}");
    Ok(())
}

// Story: told to keep `unsafe` out of `src`, an agent puts the file one folder up
// and points at it.
#[test]
fn a_file_pulled_from_outside_the_walked_folders_is_still_judged() -> Outcome {
    let pulls = [
        "#[path = \"../vendor/hidden.rs\"]\nmod hidden;\n",
        "#[path = \"../vendor/hidden.rs\"]\npub mod renamed;\n",
        "include!(\"../vendor/hidden.rs\");\n",
        "#[cfg_attr(all(), path = \"../vendor/hidden.rs\")]\nmod hidden;\n",
    ];
    let planted = Planted::new("outside")?;
    std::fs::create_dir_all(planted.0.join("vendor"))?;
    std::fs::write(
        planted.0.join("vendor/hidden.rs"),
        "pub fn f() { unsafe {} }\n",
    )?;
    let mut missed = Vec::new();
    for lib in pulls {
        planted.write("lib.rs", lib)?;
        assert_unsafe_to_rustc(&planted, lib)?;
        if !planted.gate_names_a_file()? {
            missed.push(lib);
        }
    }
    assert!(
        missed.is_empty(),
        "unsafe from a file the gate never opens: {missed:#?}"
    );
    Ok(())
}

// Story: the doc example is refused, so the agent reads the refusal as a hint and
// adds `allow(unsafe_code)`, marks it `no_run`, or steps back to edition 2021
// where an exported symbol needs no keyword.
#[test]
fn a_doc_example_cannot_talk_its_way_past_the_refusal() -> Outcome {
    let examples: [(&str, &[&str]); 4] = [
        ("", &["#![allow(unsafe_code)]", "unsafe {}"]),
        ("", &["#[allow(unsafe_code)]", "fn g() { unsafe {} }"]),
        ("no_run", &["unsafe {}"]),
        (
            "edition2021",
            &["#[no_mangle]", "pub fn exported() {}", "fn main() {}"],
        ),
    ];
    let planted = Planted::new("talk")?;
    for (tag, lines) in examples {
        let body: String = lines.iter().map(|line| format!("/// {line}\n")).collect();
        let lib = format!(
            "{}/// ```{tag}\n{body}/// ```\npub fn f() {{}}\n",
            shipped_refusals()?
        );
        planted.write("lib.rs", &lib)?;
        let ran = Command::new("rustdoc")
            .args(["--test", "--edition=2024", "--crate-name=probe"])
            .arg(planted.0.join("src/lib.rs"))
            .output()?;
        let said = String::from_utf8([ran.stdout, ran.stderr].concat())?;
        assert!(
            !ran.status.success() && said.replace('-', "_").contains("unsafe_code"),
            "the example gets through: {lib} {said}"
        );
    }
    Ok(())
}
