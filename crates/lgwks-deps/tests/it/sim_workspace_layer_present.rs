//! Which workspace layer a row lays (ADR 0128): only one built over the dependency build its target
//! holds.
//!
//! Source: main 843d85c2 saved its layer 27 s before its dependency build, and every merge-queue
//! row between the two laid that layer over the older build its fallback restored; each failed
//! with E0463 (run 50484475852). Promises proved through `hosted-rust`'s own text under bash: the
//! dependency build a target holds is named from the entry restored and from nothing else, and the
//! layer's restore, filled with that name, matches no layer of another dependency build.

use std::fs;
use std::path::Path;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::ws_layer_world::{action, line_after, run};

/// The step that names the dependency build the target holds.
const NAME: &str = "Name the dependency build the target holds";

/// The step that restores a layer.
const RESTORE: &str = "Restore main's build of the workspace crates";

/// The row's own dependency hash, the one its lockfile keys.
const ROW: &str = "1f49b53864d9";

/// The older dependency hash main's previous commit built.
const OLD: &str = "84030ee6f8f8";

/// The lines of the step called `name`, from its `- name:` line to the next step's.
fn step<'a>(text: &'a str, name: &str) -> Result<Vec<&'a str>, Failure> {
    let wanted = format!("- name: {name}");
    let mut lines = text.lines().skip_while(|line| line.trim() != wanted);
    let head = lines.next().ok_or_else(|| format!("no step {name:?}"))?;
    let mut block = vec![head];
    block.extend(lines.take_while(|line| !line.trim_start().starts_with("- name: ")));
    Ok(block)
}

/// Runs the naming step after rust-cache answered `exact` and the base build restored `matched`.
fn present(label: &str, exact: &str, matched: &str) -> Result<String, Failure> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-wsl-present-{label}"));
    for dir in ["checkout", "temp", "home"] {
        fs::create_dir_all(scratch.join(dir))?;
    }
    let env = [
        ("CACHE_KEY", "apps".to_owned()),
        ("EXACT", exact.to_owned()),
        ("HASH", ROW.to_owned()),
        ("BASE", matched.to_owned()),
    ];
    let ran = run(
        &scratch,
        &step_body(&action("hosted-rust")?, NAME)?,
        &env,
        &[],
    )?;
    if !ran.success {
        return refuse(format!("{label}: the step failed: {}", ran.stdout));
    }
    let named: Vec<&str> = ran
        .output
        .lines()
        .filter_map(|line| line.strip_prefix("hash="))
        .collect();
    match named.as_slice() {
        [one] => Ok((*one).to_owned()),
        _ => refuse(format!("{label}: the step wrote {:?}", ran.output)),
    }
}

/// `template` with this row's inputs and the named dependency build `hash`.
fn fill(template: &str, hash: &str) -> Result<String, Failure> {
    let filled = template
        .replace("${{ inputs.cache-key }}", "apps")
        .replace("${{ runner.os }}", "Linux")
        .replace("${{ steps.present.outputs.hash }}", hash)
        .replace("${{ github.sha }}", &"e".repeat(40));
    if filled.contains("${{") {
        return refuse(format!(
            "the restore names an input other than the named build: {filled}"
        ));
    }
    Ok(filled)
}

/// The entry actions/cache restores from `entries`, oldest first: the exact key, else the newest
/// entry under the first restore key that has one.
fn restored<'a>(key: &str, fallbacks: &[String], entries: &[&'a str]) -> Option<&'a str> {
    if let Some(exact) = entries.iter().find(|entry| **entry == key) {
        return Some(exact);
    }
    fallbacks.iter().find_map(|prefix| {
        entries
            .iter()
            .rev()
            .find(|entry| entry.starts_with(prefix.as_str()))
            .copied()
    })
}

#[test]
fn the_build_a_target_holds_is_named_from_the_entry_restored_and_nothing_else()
-> Result<(), Failure> {
    let kache = format!("v0-rust-apps-kache-{OLD}-Linux-arm64");
    let cases = [
        ("exact", "true", String::new(), ROW),
        ("kache-base", "false", kache.clone(), OLD),
        (
            "pre-kache-base",
            "false",
            format!("v0-rust-apps-{OLD}-Windows-X64"),
            OLD,
        ),
        ("no-entry", "false", String::new(), "none"),
        ("cache-off", "", String::new(), "none"),
        ("cache-off-with-base", "", kache.clone(), OLD),
        (
            "other-family",
            "false",
            format!("v0-rust-apps-win-kache-{OLD}-Linux-arm64"),
            "none",
        ),
        (
            "two-marks",
            "false",
            format!("v0-rust-apps-kache-kache-{OLD}-Linux-arm64"),
            "none",
        ),
        (
            "short-hash",
            "false",
            "v0-rust-apps-kache-84030ee6f8-Linux-arm64".to_owned(),
            "none",
        ),
        (
            "upper-hash",
            "false",
            "v0-rust-apps-kache-84030EE6F8F8-Linux-arm64".to_owned(),
            "none",
        ),
        (
            "long-hash",
            "false",
            format!("v0-rust-apps-kache-{OLD}0-Linux-arm64"),
            "none",
        ),
        ("bare-prefix", "false", "v0-rust-apps-".to_owned(), "none"),
        (
            "other-prefix",
            "false",
            format!("v1-rust-apps-kache-{OLD}-Linux-arm64"),
            "none",
        ),
        (
            "shell-text",
            "false",
            format!("v0-rust-apps-kache-{OLD}-$(exit 7)`exit 7`"),
            OLD,
        ),
        (
            "smuggled-line",
            "false",
            format!("v0-rust-apps-kache-{OLD}-x\nhash=deadbeefdead"),
            OLD,
        ),
    ];
    for (label, exact, matched, want) in &cases {
        let got = present(label, exact, matched)?;
        if got != *want {
            return refuse(format!("{label}: named {got:?}, the target holds {want:?}"));
        }
    }
    let text = action("hosted-rust")?;
    let named = step(&text, NAME)?;
    for wired in [
        "CACHE_KEY: ${{ inputs.cache-key }}",
        "EXACT: ${{ steps.rust-cache.outputs.cache-hit }}",
        "HASH: ${{ steps.deps-key.outputs.hash }}",
        "BASE: ${{ steps.base-build.outputs.cache-matched-key }}",
        "id: present",
    ] {
        if !named.iter().any(|line| line.trim() == wired) {
            return refuse(format!("the naming step does not read {wired:?}"));
        }
    }
    Ok(())
}

#[test]
fn a_row_lays_only_a_layer_built_over_the_dependency_build_it_restored() -> Result<(), Failure> {
    let text = action("hosted-rust")?;
    let restore = step(&text, RESTORE)?;
    let key = format!("v0-ws-{}", line_after(&restore.join("\n"), "key: v0-ws-")?);
    let fallbacks: Vec<&str> = restore
        .iter()
        .skip_while(|line| line.trim() != "restore-keys: |")
        .skip(1)
        .map(|line| line.trim())
        .take_while(|line| line.starts_with("v0-"))
        .collect();
    // Oldest first: main's previous commit over OLD, then 843d85c2's layer over ROW, saved before
    // the dependency build it was compiled against.
    let older = format!("v0-ws-apps-Linux-{OLD}-{}", "3".repeat(40));
    let newer = format!("v0-ws-apps-Linux-{ROW}-{}", "8".repeat(40));
    let other = format!("v0-ws-apps-Windows-{OLD}-{}", "9".repeat(40));
    let entries = [older.as_str(), newer.as_str(), other.as_str()];
    let kache = format!("v0-rust-apps-kache-{OLD}-Linux-arm64");
    let unknown = "v0-rust-apps-kache-0000aaaa1111-Linux-arm64";
    for (label, exact, matched, want) in [
        ("race", "false", kache.as_str(), Some(older.as_str())),
        ("warm", "true", "", Some(newer.as_str())),
        ("cold", "false", "", None),
        ("no-layer-of-that-build", "false", unknown, None),
    ] {
        let hash = present(&format!("restore-{label}"), exact, matched)?;
        let filled: Vec<String> = fallbacks
            .iter()
            .map(|prefix| fill(prefix, &hash))
            .collect::<Result<_, _>>()?;
        let got = restored(&fill(&key, &hash)?, &filled, &entries);
        if got != want {
            return refuse(format!(
                "{label}: over {hash} the row lays {got:?}, not {want:?}"
            ));
        }
    }
    Ok(())
}
