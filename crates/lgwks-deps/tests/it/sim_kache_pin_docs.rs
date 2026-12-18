//! The kache version the docs name, held to the version the runners install.
//!
//! Source: the kache 2.3.1 bump changed the pin in the hosted-rust action and
//! its ADR, and left `docs/workflow/ci-layout.md` saying "kache (2.3.0,
//! checksum-pinned)" to the next engineer who reads how CI caches. Requirement
//! proved: every place a guide, a README or a workflow doc names a kache
//! release by number names the release the install step downloads. ADRs are
//! history and keep the versions they were written under.

use std::fs;
use std::path::{Path, PathBuf};

use crate::kache_world::{action_text, declared_version};
use crate::replay::{Failure, refuse};

/// The documents that describe the present: the repository's own markdown
/// outside the decision records.
fn present_tense_docs(root: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found = Vec::new();
    let mut pending = vec![root.join("docs"), root.join("crates")];
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "md") {
            found.push(path);
        }
    }
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            if path.is_dir() {
                let skip = matches!(
                    name.as_deref(),
                    Some("adr" | "target" | "node_modules" | "tests" | "src")
                );
                if !skip {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "md") {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Each release number written straight after the word kache in `text`, as
/// `(line, number)`: `kache 2.3.1`, `kache (2.3.1`, `**kache** (2.3.1`.
fn named_releases(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        for (start, _) in lower.match_indices("kache") {
            let Some(after) = lower.get(start.saturating_add(5)..) else {
                continue;
            };
            let rest = after.trim_start_matches(['*', ' ', '(', '`', 'v']);
            let number: String = rest
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
                .collect();
            if number.split('.').filter(|part| !part.is_empty()).count() == 3 {
                found.push((
                    at.saturating_add(1),
                    number.trim_end_matches('.').to_owned(),
                ));
            }
        }
    }
    found
}

#[test]
fn every_doc_that_names_a_kache_release_names_the_one_that_is_installed() -> Result<(), Failure> {
    // Story: an engineer bumps the pin and its ADR, ships, and the CI layout
    // guide keeps saying 2.3.0; the next person reading why the merge queue
    // wrote "0 B" debugs the wrong release. The pin is read from the install
    // step's own `env:`, and the scan must have found at least one mention so
    // that a guide reworded out of the scan fails loud and not silent.
    let installed = declared_version(&action_text()?)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut mentions = 0_usize;
    let mut stale = Vec::new();
    for path in present_tense_docs(&root)? {
        for (line, number) in named_releases(&fs::read_to_string(&path)?) {
            mentions = mentions.saturating_add(1);
            if number != installed {
                stale.push(format!("{}:{line} says kache {number}", path.display()));
            }
        }
    }
    if mentions == 0 {
        return refuse("no document names a kache release: the scan found nothing to hold");
    }
    if !stale.is_empty() {
        return refuse(format!(
            "the install step downloads kache {installed}; {stale:?}"
        ));
    }
    Ok(())
}
