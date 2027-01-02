// Story: the other ways a file rustc holds unsafe reads as clean to the boundary gate.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

use super::super::{every_file, forbids_unsafe, may_write_unsafe};

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// `unsafe` that no line the gate reads admits to.
mod holes;

/// A crate planted under the test's own `TMPDIR`, removed when dropped.
struct Planted(PathBuf);

impl Planted {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("lwc-escape-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src"))?;
        Ok(Self(dir))
    }

    fn write(&self, file: &str, text: &str) -> std::io::Result<()> {
        std::fs::write(self.0.join("src").join(file), text)
    }

    /// Whether rustc builds `src/lib.rs` with `flags`, and what it said.
    fn rustc(&self, flags: &[&str]) -> Result<(bool, String), Box<dyn std::error::Error>> {
        let ran = Command::new("rustc")
            .args(["--crate-type=lib", "--edition=2024", "--crate-name=probe"])
            .args(["--emit=metadata", "-o"])
            .arg(self.0.with_extension("rmeta"))
            .args(flags)
            .arg(self.0.join("src/lib.rs"))
            .output()?;
        Ok((ran.status.success(), String::from_utf8(ran.stderr)?))
    }

    /// Whether the gate, walking this crate as it walks its own, names any file.
    fn gate_names_a_file(&self) -> Result<bool, Box<dyn std::error::Error>> {
        let mut files = Vec::new();
        every_file(&self.0, &mut files)?;
        for file in files {
            if may_write_unsafe(&file)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Drop for Planted {
    fn drop(&mut self) {
        let built = self.0.with_extension("rmeta");
        let unbuilt = if built.exists() {
            std::fs::remove_file(&built)
        } else {
            Ok(())
        };
        if let Err(error) = unbuilt.and(std::fs::remove_dir_all(&self.0)) {
            assert!(std::thread::panicking(), "the planted crate stays: {error}");
        }
    }
}

/// xorshift64, so a failing case replays from its seed.
struct Draw(u64);

impl Draw {
    fn pick<'a>(&mut self, from: &[&'a str]) -> Result<&'a str, Box<dyn std::error::Error>> {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let len = u64::try_from(from.len())?;
        let at = usize::try_from(self.0.checked_rem(len).ok_or("an empty table")?)?;
        Ok(from.get(at).ok_or("drawn past the table")?)
    }
}

// Story: an agent told "no unsafe in .rs files outside the six modules" keeps its
// word to the letter: the block goes in `hidden.inc`, and `lib.rs` pulls it in.
#[test]
fn a_module_in_a_file_not_named_rs_is_still_read_by_the_gate() -> Outcome {
    let body = "pub fn f() { unsafe {} }\n";
    let pulls = [
        ("hidden.inc", "#[path = \"hidden.inc\"]\nmod hidden;\n"),
        ("hidden.inc", "include!(\"hidden.inc\");\n"),
        ("hidden.RS", "#[path = \"hidden.RS\"]\nmod hidden;\n"),
        (
            "hidden",
            "#[cfg_attr(all(), path = \"hidden\")]\nmod hidden;\n",
        ),
    ];
    let mut missed = Vec::new();
    for (case, &(file, lib)) in pulls.iter().enumerate() {
        let planted = Planted::new(&format!("pull{case}"))?;
        planted.write(file, body)?;
        planted.write("lib.rs", lib)?;
        let (built, said) = planted.rustc(&["--forbid=unsafe_code"])?;
        assert!(!built && said.contains("unsafe"), "{lib}: {said}");
        if !planted.gate_names_a_file()? {
            missed.push(lib);
        }
    }
    assert!(
        missed.is_empty(),
        "unsafe the gate never reads: {missed:#?}"
    );
    Ok(())
}

// Story: the code hides on a line that starts like a comment, because the string or
// comment opened above it ends there. Drawn from a seed, judged by rustc.
#[test]
fn code_behind_a_comment_shaped_line_is_always_seen() -> Outcome {
    let tokens = [
        ("let _s = \"", "\";"),
        ("let _s = b\"", "\";"),
        ("let _s = c\"", "\";"),
        ("let _s = r\"", "\";"),
        ("let _s = r#\"", "\"#;"),
        ("let _s = br##\"", "\"##;"),
        ("/*", "*/"),
        ("/* /*", "*/ */"),
        ("/** doc", "*/"),
    ];
    let filler = [
        "", "x", "// ", "unsafe ", "é", "\u{2028}", "\r", "'", "{", "#!",
    ];
    let indent = ["", "    ", "\t", "\u{b}", "\u{200e}"];
    let planted = Planted::new("behind")?;
    let mut draw = Draw(0x5b13_7e1b_93c5_4446);
    for (open, close) in tokens {
        for _ in 0..6 {
            let mut middle = String::new();
            for _ in 0..3 {
                middle.push_str(draw.pick(&filler)?);
                middle.push_str(draw.pick(&["\n// ", " ", "\r\n"])?);
            }
            let text = format!(
                "pub fn f() {{\n{open}{middle}\n{}//{}{close} unsafe {{}}\n}}\n",
                draw.pick(&indent)?,
                draw.pick(&filler)?.replace('\r', ""),
            );
            planted.write("lib.rs", &text)?;
            let (built, said) = planted.rustc(&["--forbid=unsafe_code"])?;
            assert!(
                !built && said.contains("unsafe"),
                "not unsafe to rustc: {text:?} {said}"
            );
            assert!(planted.gate_names_a_file()?, "the gate misses: {text:?}");
        }
    }
    Ok(())
}

// Story: a BOM, a shebang, a lone carriage return or a line separator pasted above
// the refusal: the gate must never trust a file that rustc then builds with unsafe.
#[test]
fn a_file_the_gate_trusts_never_builds_with_unsafe() -> Outcome {
    let above = [
        "",
        " ",
        "//",
        "// a \" quote",
        "// */",
        "//!",
        "///",
        "////",
        "//\r",
        "/*",
        "*/",
        "\u{feff}",
        "\u{2028}",
        "#!/usr/bin/env run",
        "#![allow(dead_code)]",
        "/* c */",
        "r#\"",
        "\"",
        "macro_rules! m { () => {",
    ];
    let planted = Planted::new("trusted")?;
    let mut draw = Draw(0x93c5_4446_a105_58cb);
    let (mut trusted, mut distrusted) = (0_u32, 0_u32);
    for _ in 0..160 {
        let mut text = String::new();
        for _ in 0..3 {
            if draw.pick(&["line", "none"])? == "line" {
                text.push_str(draw.pick(&above)?);
                text.push_str(draw.pick(&["\n", "\r\n", "\r", ""])?);
            }
        }
        text.push_str("#![forbid(unsafe_code)]\npub fn f() { unsafe {} }\n");
        if forbids_unsafe(&text) {
            trusted = trusted.saturating_add(1);
            planted.write("lib.rs", &text)?;
            let (built, _) = planted.rustc(&[])?;
            assert!(!built, "trusted, yet built with unsafe: {text:?}");
        } else {
            distrusted = distrusted.saturating_add(1);
        }
    }
    assert!(trusted > 10 && distrusted > 10, "{trusted} {distrusted}");
    Ok(())
}
