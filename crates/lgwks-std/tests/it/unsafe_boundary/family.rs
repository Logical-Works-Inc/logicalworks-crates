// Story: the boundary gate says a file is clean while rustc knows it holds `unsafe`.
#![forbid(unsafe_code)]

use std::io::Write as _;
use std::process::{Command, Stdio};

use super::{contains_unsafe_opener, forbids_unsafe, rust_files, workspace};

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Whether rustc, told to forbid `unsafe_code`, refuses `source` for that lint.
/// This is the oracle: each spelling is proven real before the gate is judged.
fn compiler_refuses(source: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let out = std::env::temp_dir().join(format!("lwc-boundary-{}.rmeta", std::process::id()));
    let mut child = Command::new("rustc")
        .args(["--crate-type=lib", "--edition=2024", "--crate-name=probe"])
        .args(["--emit=metadata", "--forbid=unsafe_code", "-o"])
        .arg(&out)
        .arg("-")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("rustc has no stdin")?
        .write_all(source.as_bytes())?;
    let ran = child.wait_with_output()?;
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    let said = String::from_utf8(ran.stderr)?;
    Ok(!ran.status.success() && said.replace('-', "_").contains("unsafe_code"))
}

/// Every source is refused by rustc, and the gate must see each one.
fn gate_sees_all(sources: &[String]) -> Outcome {
    let mut missed = Vec::new();
    for source in sources {
        assert!(compiler_refuses(source)?, "not unsafe to rustc: {source:?}");
        if !contains_unsafe_opener(source) {
            missed.push(source);
        }
    }
    assert!(missed.is_empty(), "the gate does not see: {missed:#?}");
    Ok(())
}

// Story: an agent parks the refusal where rustc never hears it (a comment, a
// string, a macro, a false `cfg_attr`) so the gate stops reading the file.
#[test]
fn the_refusal_counts_only_when_the_compiler_hears_it() {
    let refusal = "#![forbid(unsafe_code)]";
    let preambles = ["", "\n\n", "// why\n", "//! docs\n//! more\n\n", "//\r\n"];
    let carriers = [
        ("/* ", " */"),
        ("/*\n", "\n*/"),
        ("/* /*\n*/\n", "\n*/"),
        ("//", ""),
        ("#![doc = \"\n", "\n\"]"),
        ("#![doc = r#\"\n", "\n\"#]"),
        ("const S: &str = \"\n", "\n\";"),
        ("mod inner {\n", "\n}"),
        ("macro_rules! never { () => {\n", "\n} }"),
        ("#![cfg_attr(any(), forbid(unsafe_code))]\n//", ""),
        ("fn first() {}\n", ""),
    ];
    for preamble in preambles {
        for (open, close) in carriers {
            let text = format!("{preamble}{open}{refusal}{close}\n");
            assert!(!forbids_unsafe(&text), "takes as in force: {text:?}");
        }
        for real in [refusal.to_owned(), format!("{refusal}\r\nfn f() {{}}\r\n")] {
            let text = format!("{preamble}{real}");
            assert!(forbids_unsafe(&text), "misses a real refusal: {text:?}");
        }
    }
}

// Story: `unsafe /* /* */ */ {`, or an invisible left-to-right mark pasted after
// the keyword. rustc reads an opener; the gate reads prose.
#[test]
fn no_gap_the_compiler_skips_hides_an_opener() -> Outcome {
    let gaps = [
        " ",
        "\u{b}",
        "\u{c}",
        "\u{85}",
        "\u{2028}",
        "\u{2029}",
        "\u{200e}",
        "\u{200f}",
        "// {\n",
        "/* a */",
        "/* a /* b */ c */",
        "/*/**/*/",
    ];
    let sources: Vec<String> = gaps
        .iter()
        .map(|gap| format!("pub fn f() {{ unsafe{gap}{{}} }}"))
        .collect();
    gate_sees_all(&sources)
}

// Story: the attribute goes behind a `cfg_attr` or a comment, and a symbol of the
// author's choosing is exported from a file no reviewer was asked to read.
#[test]
fn an_unsafe_attribute_is_seen_wherever_the_compiler_takes_it() -> Outcome {
    let item = "pub extern \"C\" fn probe() {}";
    let attributes = [
        "#[unsafe(no_mangle)]",
        "# [ unsafe ( no_mangle ) ]",
        "#[cfg_attr(all(), unsafe(no_mangle))]",
        "#[cfg_attr(all(), cfg_attr(all(), unsafe(export_name = \"x\")))]",
        "#[/* why */ unsafe(no_mangle)]",
        "#[unsafe /* why */ (no_mangle)]",
        "#/* why */[unsafe(no_mangle)]",
    ];
    let sources: Vec<String> = attributes
        .iter()
        .map(|attribute| format!("{attribute}\n{item}\n"))
        .collect();
    gate_sees_all(&sources)
}

// Story: assembly needs no keyword at all, and `unsafe_code` still counts it.
#[test]
fn global_assembly_is_unsafe_code_to_the_gate_too() -> Outcome {
    gate_sees_all(&[
        "core::arch::global_asm!(\"\");\n".to_owned(),
        "use core::arch::global_asm as table;\ntable!(\"\");\n".to_owned(),
    ])
}

// Story: the crate's lint admits `unsafe` everywhere, and the gate walks `src` and
// `tests` alone, so an example is where it could land unread.
#[test]
fn the_examples_the_walk_skips_hold_no_unsafe() -> Outcome {
    let mut files = Vec::new();
    rust_files(&workspace()?.join("crates/lgwks-std/examples"), &mut files)?;
    assert!(!files.is_empty(), "the examples were walked");
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        assert!(
            forbids_unsafe(&text) || !contains_unsafe_opener(&text),
            "{} opens unsafe",
            file.display()
        );
    }
    Ok(())
}
