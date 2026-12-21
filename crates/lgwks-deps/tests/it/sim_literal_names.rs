//! Where a literal starts: a name, a lifetime or a space directly before one is read for what it
//! is, so the std-first audit names the reach that follows the literal (#1390).

use crate::directory_fixture::Fixture;
use crate::sim::Rng;
use crate::sim_literal_lexing::{TestResult, audit_workspace, named_lines, run};
use std::collections::BTreeSet;
use std::error::Error;

/// The lines the audit names in a one-file crate holding `library`, and the exit code.
fn audit_named(library: &str) -> Result<(BTreeSet<usize>, Option<i32>), Box<dyn Error>> {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-lexing-words")?;
    let root = fixture.path();
    audit_workspace(root, library)?;
    let output = run(env!("CARGO_BIN_EXE_check-std-first"), &[root])?;
    let (named, _) = named_lines(&String::from_utf8(output.stderr)?);
    Ok((named, output.status.code()))
}

/// A word that ends in `r`, `br` or `cr` is a word, and what follows it is read for what it is;
/// the same letters alone, after a bracket, a comma, a space or an equals sign, open a raw
/// string that hides everything up to its closing quote and hashes.
#[test]
fn sim_a_word_that_ends_in_a_raw_prefix_is_a_word_to_the_audit() -> TestResult {
    for word in [
        "mycr",
        "mybr",
        "myr",
        "abr",
        "acr",
        "xbr",
        "\u{3b1}cr",
        "\u{3b1}br",
        "_cr",
        "_br",
        "x1cr",
        "r2r",
    ] {
        let library = format!("{word}#\"x\" canary::go(); \"#;\n");
        let (named, code) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{word} is a word, so the reach after it is code; {library}"
        );
        assert_eq!(code, Some(1), "{word}: a reach is a refusal");
    }
    for prefix in ["r", "br", "cr"] {
        let library = format!("{prefix}#\"x\" canary::go(); \"#;\n");
        let (named, code) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::new(),
            "{prefix} at the first byte of a file opens a raw string; {library}"
        );
        assert_eq!(code, Some(0), "{prefix} at the first byte: nothing to name");
        for before in ["", " ", "(", "=", ",", "[", "!", "&", "\n"] {
            let library = format!("let text ={before}{prefix}#\"x\" canary::go(); \"#;\n");
            let (named, code) = audit_named(&library)?;
            assert_eq!(
                named,
                BTreeSet::new(),
                "{prefix} after {before:?} opens a raw string; {library}"
            );
            assert_eq!(code, Some(0), "{prefix} after {before:?}: nothing to name");
        }
    }
    Ok(())
}

/// Every white space of the Rust Reference (Pattern_White_Space) directly before a literal: the
/// reach after the literal is code the audit names.
#[test]
fn sim_white_space_before_a_literal_hides_no_code() -> TestResult {
    for space in [
        "\t", "\n", "\u{b}", "\u{c}", "\r", " ", "\u{85}", "\u{200e}", "\u{200f}", "\u{2028}",
        "\u{2029}",
    ] {
        for prefix in ["r", "br", "cr"] {
            let library = format!("let text ={space}{prefix}#\" \" \"#; canary::go(); // \"\n");
            let line = 1_usize.saturating_add(library.matches('\n').count().saturating_sub(1));
            let (named, _) = audit_named(&library)?;
            assert_eq!(
                named,
                BTreeSet::from([line]),
                "{prefix} after {space:?}: {library}"
            );
        }
    }
    Ok(())
}

/// A name, raw or plain, and a lifetime, raw or plain, that ends in a raw prefix, directly before
/// a string (rustc accepts each as macro input): the string is a plain one, its escaped quote does
/// not end it, and the reach after it is code. A seed draws the rest of the name.
#[test]
fn sim_a_raw_name_before_a_string_hides_no_code() -> TestResult {
    let mut rng = Rng::new(0x1395);
    for sigil in ["'", "r#", "'r#"] {
        for prefix in ["r", "br", "cr"] {
            for drawn in 0..3_u32 {
                let front: String = (0..drawn)
                    .map(|_| if rng.below(2) == 0 { 'r' } else { '_' })
                    .collect();
                let name = format!("{sigil}{front}{prefix}");
                let library = format!("m!({name}\"\\\" \"); canary::go(); // \"\n");
                let (named, code) = audit_named(&library)?;
                assert_eq!(named, BTreeSet::from([1]), "{name} is one name: {library}");
                assert_eq!(code, Some(1), "{name}: a reach is a refusal");
            }
        }
    }
    Ok(())
}

/// A script's first line belongs to the shell, quote and all: rustc drops it. An inner attribute
/// on the first line is not one, whatever plain comments and space it holds.
#[test]
fn sim_a_shell_line_hides_no_code() -> TestResult {
    for first in [
        "#!/usr/bin/env -S \"",
        "#!/bin/it's",
        "#! /bin/r#\"",
        "#![allow(unused)]",
    ] {
        let (named, code) = audit_named(&format!("{first}\ncanary::go(); // \"\n"))?;
        assert_eq!(named, BTreeSet::from([2]), "{first:?} is one line");
        assert_eq!(code, Some(1), "{first:?}: a reach is a refusal");
    }
    for first in [
        "#![allow(unused)]",
        "#!/* a */ [allow(unused)]",
        "#! /**/[allow(unused)]",
    ] {
        let (named, code) = audit_named(&format!("{first} canary::go();\n"))?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{first:?} hides nothing after it"
        );
        assert_eq!(code, Some(1), "{first:?}: a reach is a refusal");
    }
    Ok(())
}

/// An editor saves a byte-order mark or a direction mark before the first item; rustc drops or
/// skips it, so the item is public and its file's ceiling of none refuses it.
#[test]
fn sim_a_silent_mark_before_an_item_hides_no_public_item() -> TestResult {
    for mark in ["", "\u{feff}", "\u{200e}", "\u{200f}"] {
        let (_, code) = audit_named(&format!("{mark}pub fn leak() {{}}\n"))?;
        assert_eq!(code, Some(1), "{mark:?} is not part of a word");
    }
    let (_, code) = audit_named("fn kept() {}\n")?;
    assert_eq!(code, Some(0), "the control: a private item is no surface");
    Ok(())
}

/// A decomposed accent is part of a word in Rust, so a raw prefix after one is still a word.
#[test]
fn sim_a_word_with_a_combining_mark_before_a_raw_prefix_is_still_a_word() -> TestResult {
    for word in ["e\u{301}cr", "e\u{301}br", "e\u{301}r", "a\u{20d1}cr"] {
        let library = format!("{word}#\"x\" canary::go(); \"#;\n");
        let (named, _) = audit_named(&library)?;
        assert_eq!(
            named,
            BTreeSet::from([1]),
            "{word:?} is a word, so the reach after it is code; {library}"
        );
    }
    Ok(())
}
