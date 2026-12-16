//! A retired crate name lives on only in history: no tracked file outside
//! `CHANGELOG.md`, `docs/changelog/` and `docs/adr/` spells it, in either form.
//!
//! Source: ADR 0052 decision 2 (no crate under the old name re-exports the
//! runtime) and #989's proof (no tracked file holds the old name outside
//! `CHANGELOG.md` and the ADRs). A stale line in a manifest, a guide or a CI
//! job name is the failure this catches.

use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// Each retired name, snake form split so this file never spells it, and the crate that replaced it.
const RETIRED: [(&str, &str, &str); 1] = [("lgwks_", "bot", "lgwks_runtime")];

/// Tracked paths that keep history and so may spell a retired name: the changelogs, the decisions, and the AI-authoring
/// bench's recorded runs, which are what a model wrote against the old name.
const HISTORY: [&str; 4] = ["CHANGELOG.md", "docs/changelog/", "docs/adr/", "bench/ai-authoring/runs/"];

/// The repository root.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Whether `text` spells `name` with no letter, digit or hyphen before it (a
/// string escape such as `\n` does not count) and no letter or digit after it,
/// the match `crate-rename.mjs` rewrites.
fn spells(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let (head, tail) = text.split_at(at);
        let escaped = ["\\n", "\\r", "\\t"]
            .iter()
            .any(|escape| head.ends_with(escape));
        let before = head
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '-');
        let after = tail
            .chars()
            .nth(name.chars().count())
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        (escaped || !before) && !after
    })
}

/// The tracked files under the root, as `git ls-files` lists them.
fn tracked() -> Result<Vec<String>, Box<dyn Error>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root())
        .args(["ls-files", "-z"])
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

#[test]
fn no_tracked_file_spells_a_retired_crate_name_outside_history() -> TestResult {
    let mut found = Vec::new();
    for path in tracked()? {
        let history = HISTORY
            .iter()
            .any(|kept| path == *kept || path.starts_with(kept));
        if path == "Cargo.lock" || history {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root().join(&path)) else {
            continue;
        };
        for (prefix, stem, new) in RETIRED {
            let snake = format!("{prefix}{stem}");
            let kebab = snake.replace('_', "-");
            let hit = [&path, &text]
                .iter()
                .any(|hay| spells(hay, &snake) || spells(hay, &kebab));
            if hit {
                found.push(format!("{path}: {snake} (now {new})"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} tracked files spell a retired crate name; run crate-rename.mjs:\n{}",
        found.len(),
        found.join("\n")
    );
    Ok(())
}

#[test]
fn the_name_match_skips_longer_identifiers() {
    let name = "lgwks_r";
    assert!(spells("use lgwks_r::rt;", name));
    assert!(spells("crates/lgwks-r/src", "lgwks-r"));
    assert!(spells("lgwks_r_tick", name), "a prefix is the name");
    assert!(spells("every_lgwks_r_test", name), "inside a snake identifier");
    assert!(spells("\"{imports}\\nlgwks_r::x\"", name), "after a string escape");
    assert!(!spells("lgwks_rs", name), "a longer word is not");
    assert!(!spells("mylgwks_r", name), "a longer word on the left is not");
}
