//! Every row of `contract/PUBLIC_SURFACE.toml` names a file the tree holds (#526).
//!
//! A deleted module leaves its rows behind in both tables, `[ceilings]` and
//! `[examples]`; this holds the committed contract to the tree, for every row.

use std::error::Error;
use std::path::PathBuf;

/// The repository root.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The path each row of `contract` names, or the first line that is neither a
/// row, a comment, a table header nor blank: a line this reader cannot place
/// would otherwise be skipped unchecked.
fn rows(contract: &str) -> Result<Vec<&str>, String> {
    let mut paths = Vec::new();
    for (number, line) in (1_usize..).zip(contract.lines()) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let row = line
            .strip_prefix('"')
            .and_then(|rest| rest.split_once("\" = "))
            .filter(|&(_, count)| {
                !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit())
            });
        match row {
            Some((path, _)) => paths.push(path),
            None => {
                lgwks_std::trace::debug!(number, line, "a contract row could not be parsed");
                return Err(format!("line {number} is not a row: {line}"));
            }
        }
    }
    Ok(paths)
}

#[test]
fn the_row_reader_refuses_a_line_it_cannot_place() {
    let contract = "# note\n[ceilings]\n\"a.rs\" = 3\n\n[examples]\n\"b.rs\" = 1\n";
    assert_eq!(rows(contract), Ok(vec!["a.rs", "b.rs"]));
    for bad in ["a.rs = 3", "\"a.rs\" = x", "\"a.rs\" =", "\"a.rs\" 3"] {
        assert!(rows(bad).is_err(), "{bad:?} must not read as a row");
    }
}

#[test]
fn every_public_surface_row_names_a_file_in_the_tree() -> Result<(), Box<dyn Error>> {
    let root = root();
    let contract = std::fs::read_to_string(root.join("contract/PUBLIC_SURFACE.toml"))?;
    let listed = rows(&contract)?;
    assert!(
        listed.len() > 100,
        "the contract read as only {} rows",
        listed.len()
    );
    let missing: Vec<&str> = listed
        .into_iter()
        .filter(|path| !root.join(path).is_file())
        .collect();
    assert!(
        missing.is_empty(),
        "rows for files the tree does not hold: {missing:?}"
    );
    Ok(())
}

/// Each quoted `crates/` path in `text`, in order.
fn crate_paths(text: &str) -> Vec<&str> {
    text.split("\"crates/")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .map(|(tail, _)| tail)
        .collect()
}

#[test]
fn every_crate_path_a_contract_names_is_in_the_tree() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        crate_paths("a = \"crates/x/src/a.rs\" b = \"crates/y\" c = \"bench/z\""),
        vec!["x/src/a.rs", "y"]
    );
    let root = root();
    let mut named = 0_usize;
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(root.join("contract"))? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        for tail in crate_paths(&text) {
            named = named.saturating_add(1);
            if !root.join("crates").join(tail).exists() {
                missing.push(format!("{}: crates/{tail}", path.display()));
            }
        }
    }
    assert!(named > 100, "the contracts named only {named} crate paths");
    assert!(
        missing.is_empty(),
        "contract paths the tree does not hold: {missing:?}"
    );
    Ok(())
}
