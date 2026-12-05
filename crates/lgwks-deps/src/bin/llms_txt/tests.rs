//! The index generator's unit tests: table parsing, link reading, and the
//! committed `llms.txt` held to what `generate` renders.

use super::{
    cells, docs_rs_link, first_paragraph, generate, link_row, link_targets, run, title_of,
};
use std::error::Error;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// Catches a run that reports success without generating anything: a root
/// with no `README.md` is refused, and no `llms.txt` appears there.
#[test]
fn a_root_with_no_readme_is_refused_and_writes_nothing() {
    // Under a regular file, so no directory can ever exist there.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml/absent");
    let mut out = Vec::new();
    assert!(run(&root, &mut out).is_err());
    assert!(!root.join("llms.txt").exists());
    assert!(out.is_empty(), "nothing is reported written");
}

#[test]
fn a_row_is_split_into_trimmed_cells_without_its_outer_pipes() {
    assert_eq!(cells("| a | b  |c |"), vec!["a", "b", "c"]);
}

#[test]
fn a_link_row_names_its_target_and_a_plain_row_names_none() {
    assert_eq!(
        link_row("| [`a.md`](guides/a.md) | text |"),
        Some("guides/a.md")
    );
    assert_eq!(link_row("| plain | text |"), None);
    assert_eq!(link_row("| [`a`]() | text |"), None);
}

#[test]
fn a_docs_rs_link_is_read_out_of_its_cell() {
    assert_eq!(
        docs_rs_link("[docs](https://docs.rs/lgwks_std)"),
        Some("https://docs.rs/lgwks_std")
    );
    assert_eq!(docs_rs_link("no link here"), None);
    // Both halves hold: the docs host under another scheme, and https to another host.
    assert_eq!(docs_rs_link("[a](ftp://docs.rs/x)"), None);
    assert_eq!(docs_rs_link("[a](https://docs.rs.example/x)"), None);
}

#[test]
fn link_targets_drop_fragments_and_refuse_a_title_after_a_space() {
    assert_eq!(
        link_targets("see [a](x.md#top) and [b](y.md) and [c](z.md \"t\")"),
        vec!["x.md", "y.md"]
    );
}

#[test]
fn a_title_skips_front_matter_and_falls_back_to_the_name() {
    assert_eq!(title_of("---\nk: v\n---\n# Real\n", "f.md"), "Real");
    assert_eq!(title_of("no heading\n", "f.md"), "f.md");
}

#[test]
fn the_first_paragraph_is_joined_onto_one_line() -> TestResult {
    let text = "# T\n\nfirst\nsecond\n\nthird\n";
    assert_eq!(first_paragraph(text)?, "first second");
    Ok(())
}

/// A record the index omits is a decision nobody arriving at the docs can find.
/// Catches a record landing without its row, which only the llms gate saw before.
#[test]
fn every_decision_record_is_listed_in_the_record_index() -> TestResult {
    let records = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/adr");
    let mut index = std::fs::read_to_string(records.join("README.md"))?;
    for entry in std::fs::read_dir(records.join("index"))? {
        index.push_str(&std::fs::read_to_string(entry?.path())?.replace("](../", "]("));
    }
    let listed = link_targets(&index);
    let mut seen = 0_usize;
    for entry in std::fs::read_dir(&records)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".md") && name != "README.md" {
            seen = seen.saturating_add(1);
            let rows = listed.iter().filter(|target| **target == name).count();
            assert_eq!(
                rows, 1,
                "the record index (docs/adr/README.md, docs/adr/index/) lists {name} {rows} times"
            );
        }
    }
    // The README is linked from the second page, and is no record: a walk that
    // judged only it would see one name, not every record.
    assert!(seen > 100, "the walk judged {seen} records");
    Ok(())
}

/// The committed `llms.txt` is exactly what this binary renders from the
/// repository it sits in: the same check CI runs, as a test.
#[test]
fn the_committed_index_is_what_generate_renders() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let generated = generate(&root)?;
    let committed = std::fs::read_to_string(root.join("llms.txt"))?;
    assert_eq!(generated.text, committed);
    Ok(())
}
