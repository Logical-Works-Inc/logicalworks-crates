//! The ADR index (`docs/adr/README.md` and its later pages under
//! `docs/adr/index/`) against the record directory: every `NNNN-*.md` record is
//! linked exactly once and no numbered link names a record that is gone.
//!
//! Source: the merge of main (#925, ADR 0031) into #923 (ADRs 0029 and 0030),
//! where both sides appended rows to the same table end and taking either side
//! alone would have dropped the other's records from the index.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::PathBuf;

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// The record directory of this repository.
fn adr_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/adr")
}

/// Whether `name` is a numbered record: four digits, a dash, and `.md`.
fn is_record(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() > 8
        && bytes.iter().take(4).all(u8::is_ascii_digit)
        && bytes.get(4) == Some(&b'-')
        && name.ends_with(".md")
}

/// The committed records by file name, sorted, and the committed index: the
/// first page (`docs/adr/README.md`) and every later page under
/// `docs/adr/index/`, whose `../NNNN-*.md` links name the same records.
fn committed() -> Result<(Vec<String>, String), Box<dyn Error>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(adr_dir())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if is_record(&name) {
            records.push(name);
        }
    }
    records.sort();
    let mut index = fs::read_to_string(adr_dir().join("README.md"))?;
    let mut pages = Vec::new();
    for entry in fs::read_dir(adr_dir().join("index"))? {
        pages.push(entry?.path());
    }
    pages.sort();
    for page in pages {
        index.push_str(&fs::read_to_string(page)?.replace("](../", "]("));
    }
    Ok((records, index))
}

/// Every way `index` fails to list `records`, sorted: a record linked other
/// than once, and a numbered link that names no record.
fn index_problems(index: &str, records: &[String]) -> BTreeSet<String> {
    let mut problems = BTreeSet::new();
    for record in records {
        let rows = index.matches(&format!("]({record})")).count();
        if rows != 1 {
            problems.insert(format!("{record} is linked {rows} times"));
        }
    }
    let links = index
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next());
    for linked in links {
        if is_record(linked) && !records.iter().any(|record| record == linked) {
            problems.insert(format!("{linked} is linked and no such record exists"));
        }
    }
    problems
}

/// The committed index lists every committed record once and links none that
/// is gone.
#[test]
fn the_adr_index_links_every_record_once() -> TestResult {
    let (records, index) = committed()?;
    assert!(
        records.len() > 30,
        "the records are read: {}",
        records.len()
    );
    assert_eq!(
        index_problems(&index, &records),
        BTreeSet::new(),
        "the committed index lists every record once"
    );
    Ok(())
}

/// Source: SD-7 and the Director's 2026-12-14 rule that a record decides a
/// node of `docs/candidate-architecture.md`. Proves: each record's `Node:`
/// line names a row of that page's table, and the row cites the record's
/// number, so no record decides a node the graph does not draw.
#[test]
fn every_node_a_record_decides_is_a_candidate_architecture_row() -> TestResult {
    let page = fs::read_to_string(adr_dir().join("../candidate-architecture.md"))?;
    let rows: Vec<Vec<&str>> = page
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| Node"))
        .map(|line| line.split('|').map(str::trim).collect())
        .collect();
    let (records, _) = committed()?;
    let mut checked = 0_usize;
    for record in &records {
        let text = fs::read_to_string(adr_dir().join(record))?;
        let Some(node) = text.lines().find_map(|line| line.strip_prefix("Node: ")) else {
            continue;
        };
        let number = record.get(..4).ok_or("a record name is four digits")?;
        let cited = rows.iter().any(|row| {
            row.get(1) == Some(&node.trim()) && row.iter().rev().nth(1) == Some(&number)
        });
        assert!(
            cited,
            "{record} decides node {node}, which no row citing {number} draws"
        );
        checked = checked.saturating_add(1);
    }
    assert!(checked >= 5, "the Node records were not found: {checked}");
    Ok(())
}

/// Source: Director 2026-12-02, after three crates shipped where one was meant:
/// what ships under a public name is the Director's decision, recorded in an
/// ADR as `Approved-By: AskUserQuestion <session>/<tool id>`. lgwks_runtime
/// 0.2.0 was refused at `cargo publish` on 2026-12-22 because no approved
/// record named it. Requirement proved: every workspace member that cargo may
/// publish is named, in backticks, by a record carrying that approval line.
#[test]
fn every_published_crate_is_named_by_an_approved_record() -> TestResult {
    let mut approved = Vec::new();
    for entry in fs::read_dir(adr_dir())? {
        let path = entry?.path();
        let named = path.file_name().and_then(|name| name.to_str());
        if !named.is_some_and(is_record) {
            continue;
        }
        let text = fs::read_to_string(&path)?;
        if text
            .lines()
            .any(|line| line.starts_with("Approved-By: AskUserQuestion "))
        {
            approved.push(text);
        }
    }
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut unnamed = BTreeSet::new();
    for entry in fs::read_dir(crates)? {
        let manifest = entry?.path().join("Cargo.toml");
        let Ok(text) = fs::read_to_string(&manifest) else {
            continue;
        };
        if text.lines().any(|line| line.trim() == "publish = false") {
            continue;
        }
        let Some(name) = text
            .lines()
            .find_map(|line| line.strip_prefix("name = \""))
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            return Err(format!("{} names no package", manifest.display()).into());
        };
        let quoted = format!("`{name}`");
        if !approved.iter().any(|record| record.contains(&quoted)) {
            unnamed.insert(name.to_owned());
        }
    }
    if unnamed.is_empty() {
        Ok(())
    } else {
        Err(format!("no approved record names {unnamed:?}").into())
    }
}
