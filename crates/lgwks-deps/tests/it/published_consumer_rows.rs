//! `published-consumer`'s rows held to the crates this repository publishes.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::Path;

/// The text of `path` under the repository root.
fn repo_file(path: &str) -> Result<String, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    Ok(fs::read_to_string(root.join(path))?)
}

/// Source: lgwks_auth 0.3.0, published 2026-12-04 with no consumer row while
/// the binary's own test held a hardcoded count of six crates. Proves: the
/// consumer rows name exactly the crates of the root README's crates table,
/// which a test holds to the manifests, so a published crate that no stranger
/// build proves fails here.
#[test]
fn every_published_crate_has_a_consumer() -> Result<(), Box<dyn Error>> {
    let readme = repo_file("README.md")?;
    let published: BTreeSet<&str> = readme
        .lines()
        .filter_map(|line| line.strip_prefix("| `")?.split_once('`'))
        .filter(|&(_, rest)| rest.starts_with(" | ") && rest.contains("docs.rs"))
        .map(|(name, _)| name)
        .collect();
    let rows = repo_file("crates/lgwks-deps/src/bin/published_consumer/consumer.rs")?;
    let consumed: BTreeSet<&str> = rows
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            line.strip_prefix("name: \"")
                .and_then(|rest| rest.strip_suffix("\","))
                .or_else(|| {
                    line.strip_prefix("Row::linked(\"")?
                        .split_once('"')
                        .map(|(name, _)| name)
                })
        })
        .collect();
    assert!(
        published.len() >= 6,
        "the README crates table was not read: {published:?}"
    );
    assert_eq!(consumed, published, "every published crate has a consumer");
    Ok(())
}
