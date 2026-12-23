//! The Dependabot warm workflow's two scripts, read from the committed file, and the fake
//! programs the tests run them beside.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::replay::{Failure, refuse};
use crate::workflow_text::{committed, indent};

/// The workflow under test.
pub(crate) const FILE: &str = ".github/workflows/dependabot-warm.yml";

/// The nightly a bump asks for.
pub(crate) const NIGHTLY: &str = "nightly-2026-12-19";

/// Every `run: |` block of the committed workflow, in file order, dedented: warm, then retest.
pub(crate) fn scripts() -> Result<Vec<String>, Failure> {
    let Some(text) = committed()?.remove(FILE) else {
        return refuse(format!("{FILE} is not in the committed tree"));
    };
    let rows: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        if row.trim() != "run: |" {
            continue;
        }
        let body: Vec<&str> = rows
            .iter()
            .skip(at.saturating_add(1))
            .take_while(|line| line.trim().is_empty() || indent(line) > indent(row))
            .copied()
            .collect();
        let Some(cut) = body
            .iter()
            .filter(|line| !line.trim().is_empty())
            .map(|line| indent(line))
            .min()
        else {
            return refuse(format!("{FILE}: an empty run block"));
        };
        let mut lines = Vec::new();
        for line in &body {
            lines.push(if line.trim().is_empty() {
                ""
            } else {
                line.get(cut..).ok_or("a short line")?
            });
        }
        found.push(format!("{}\n", lines.join("\n")));
    }
    if found.len() != 2 {
        return refuse(format!(
            "{FILE}: {} run blocks, want warm and retest",
            found.len()
        ));
    }
    Ok(found)
}

/// Write `body` as an executable.
pub(crate) fn executable(path: &Path, body: &str) -> Result<(), Failure> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The arguments one call recorded.
pub(crate) fn words(record: &str) -> Vec<String> {
    match record.strip_suffix('\0') {
        Some(inner) => inner.split('\0').map(str::to_owned).collect(),
        None => Vec::new(),
    }
}
