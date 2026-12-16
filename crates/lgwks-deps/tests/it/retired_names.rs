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

/// Tracked paths that keep history and so may spell a retired name: the changelogs, the decisions, the dated governance
/// ledgers, the recorded proof runs, and the AI-authoring bench's recorded runs, which are what a model wrote against
/// the old name. Each names releases and builds as they happened, under the name they had. `llms.txt` is rendered
/// from page titles, a changelog page's among them, and `the_committed_index_is_what_generate_renders` holds it to them.
pub(crate) const HISTORY: [&str; 7] = [
    "CHANGELOG.md",
    "llms.txt",
    "docs/changelog/",
    "docs/adr/",
    "docs/governance/ledger-",
    "proofs/wp4fin/",
    "bench/ai-authoring/runs/",
];

/// Persisted format identifiers that spell the old name, each after `lgwks`. They are bytes on disk or inside a
/// digest, not a crate name: a CAS store, a proposal or repair-ticket digest, the start-gate probe and a recorded
/// AI-authoring run written before the rename are read, hashed and resumed only while they stay byte for byte.
const FORMATS: [&str; 6] = [
    "-bot-cas/1",
    "-bot/proposal/artifact",
    "-bot/proposal/plan",
    "-bot/repair-ticket/v1",
    "-bot start-gate barrier probe v1",
    "_bot_sha",
];

/// The repository root.
pub(crate) fn root() -> PathBuf {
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
pub(crate) fn tracked() -> Result<Vec<String>, Box<dyn Error>> {
    // A CI container checks the tree out as another user, and git refuses to read
    // a repository it does not own unless the directory is marked safe.
    let out = Command::new("git")
        .args(["-c", "safe.directory=*", "-C"])
        .arg(root())
        .args(["ls-files", "-z"])
        .output()?;
    out.status.success().then_some(()).ok_or_else(|| {
        format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    })?;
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
        let Ok(mut text) = std::fs::read_to_string(root().join(&path)) else {
            continue;
        };
        for rest in FORMATS {
            text = text.replace(&format!("lgwks{rest}"), "");
        }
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

/// Each format identifier the scan lets through is still written by a crate's source, so the exception cannot
/// outlive the format it names.
#[test]
fn each_kept_format_identifier_is_still_written() -> TestResult {
    let mut sources = Vec::new();
    for path in tracked()? {
        if !(path.starts_with("crates/") && path.contains("/src/")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root().join(&path)) else {
            continue;
        };
        sources.push(text);
    }
    for rest in FORMATS {
        let id = format!("lgwks{rest}");
        assert!(
            sources.iter().any(|text| text.contains(&id)),
            "no crate source writes {id}: drop it from FORMATS"
        );
    }
    Ok(())
}

#[test]
fn the_name_match_skips_longer_identifiers() {
    let name = "lgwks_r";
    assert!(spells("use lgwks_r::rt;", name));
    assert!(spells("crates/lgwks-r/src", "lgwks-r"));
    assert!(spells("lgwks_r_tick", name), "a prefix is the name");
    assert!(
        spells("every_lgwks_r_test", name),
        "inside a snake identifier"
    );
    assert!(
        spells("\"{imports}\\nlgwks_r::x\"", name),
        "after a string escape"
    );
    assert!(!spells("lgwks_rs", name), "a longer word is not");
    assert!(
        !spells("mylgwks_r", name),
        "a longer word on the left is not"
    );
}
