//! The tests with a wall-clock budget run alone (#1266).
//!
//! `.config/nextest.toml` names them one by one, and a name that matches no
//! test is no error to nextest: a renamed test would go back to the parallel
//! suite, where its budget measures the neighbours (larry#224).

use std::error::Error;
use std::fs;
use std::path::Path;

/// The one override that puts tests in the group, up to the next table.
fn serial_budget(config: &str) -> Vec<&str> {
    config
        .split("\n[")
        .filter(|table| table.contains("\ntest-group = 'serial-budget'"))
        .collect()
}

/// The test names `table` matches whole.
fn names(table: &str) -> Vec<&str> {
    table
        .split("test(/(^|::)")
        .skip(1)
        .filter_map(|rest| rest.split_once("$/)"))
        .map(|(name, _)| name)
        .collect()
}

/// How many functions named `name` the Rust files under `dir` define.
fn defined(dir: &Path, wanted: &[String], found: &mut [usize]) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            defined(&path, wanted, found)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = fs::read_to_string(&path)?;
            for (head, count) in wanted.iter().zip(found.iter_mut()) {
                *count = count.saturating_add(text.matches(head.as_str()).count());
            }
        }
    }
    Ok(())
}

/// Every name in the group is one test of the tree, and each of them gets every
/// slot: a group alone keeps only its own members apart.
#[test]
fn every_budgeted_test_exists_and_runs_alone() -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = fs::read_to_string(root.join(".config/nextest.toml"))?;
    let tables = serial_budget(&config);
    let &[table] = tables.as_slice() else {
        return Err(format!("{} overrides fill the group, expected one", tables.len()).into());
    };
    assert!(
        table.contains("\nthreads-required = 'num-test-threads'"),
        "a budgeted test runs beside the rest of the suite"
    );
    let names = names(table);
    assert_eq!(
        names.len(),
        table.matches("test(").count(),
        "every test is named whole"
    );
    assert!(!names.is_empty(), "the group holds no test");
    let wanted: Vec<String> = names.iter().map(|name| format!("fn {name}(")).collect();
    let mut found = vec![0; wanted.len()];
    defined(&root.join("crates"), &wanted, &mut found)?;
    let wrong: Vec<_> = names
        .iter()
        .zip(&found)
        .filter(|&(_, count)| *count != 1)
        .collect();
    assert!(
        wrong.is_empty(),
        "each name must be exactly one test: {wrong:?}"
    );
    Ok(())
}
