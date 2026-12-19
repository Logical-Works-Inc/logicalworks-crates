//! Rule 4: the toolchain pins of every workflow and composite action (ADR 0066).
//!
//! The nightly every job builds on is named in `rust-toolchain.toml` alone, which
//! hosted-rust reads when a job passes no `toolchain`, so a Dependabot bump of
//! that one file moves every job. A workflow may pin only `[toolchain] release`,
//! and each job `release_jobs` names must pin it: with no pin it builds the
//! release's proof on the nightly and goes green (`release_jobs.rs`).

use std::collections::BTreeSet;
use std::path::Path;

use crate::bounded_fetch::{action_files, names, tree_files, workflow_files};
use crate::lanes::{Manifest, channel_faults};
use crate::release_jobs::release_job_problems;
use crate::{ParityError, read};

/// `text` before its YAML comment, which opens at a `#` that starts the text or
/// follows a space or a tab.
pub(crate) fn uncommented(text: &str) -> &str {
    let mut prev = ' ';
    let opens = text.char_indices().find(|&(_, ch)| {
        let comment = ch == '#' && matches!(prev, ' ' | '\t');
        prev = ch;
        comment
    });
    match opens.and_then(|(at, _)| text.get(..at)) {
        Some(kept) => kept,
        None => text,
    }
}

/// The text after a `toolchain` key and its colon, in every spelling YAML reads as
/// that key: quoted or not, with blanks before the colon. Any letter case counts,
/// so a key the runner may bind to the input is never let through unread.
fn after_key(part: &str) -> Option<&str> {
    let key = part.trim_start();
    let (key, quote) = match key.strip_prefix(['"', '\'']) {
        Some(inner) => (inner, key.get(..1)),
        None => (key, None),
    };
    let name = "toolchain";
    if !key.get(..name.len())?.eq_ignore_ascii_case(name) {
        return None;
    }
    let mut rest = key.get(name.len()..)?;
    if let Some(mark) = quote {
        rest = rest.strip_prefix(mark)?;
    }
    rest.trim_start().strip_prefix(':')
}

/// The plain scalar on the line after `at` when it sits deeper than that line and
/// is no mapping key: YAML's spelling of a value on the next line. A comment line
/// between them is skipped, as YAML skips it.
pub(crate) fn next_line_value<'text>(lines: &[&'text str], at: usize) -> Option<&'text str> {
    let line = lines.get(at)?;
    let next = lines
        .iter()
        .skip(at.saturating_add(1))
        .find(|text| structural(text))?;
    let text = uncommented(next).trim();
    (indent(next) > indent(line) && !text.ends_with(':') && !text.contains(": ")).then_some(text)
}

/// Whether `source`, the text holding a `$` toolchain value, is one expression
/// of `through` and evaluates nothing else. Any other expression can name a
/// nightly the gate cannot read (`${{ env.NIGHTLY }}`, `format('nightly-{0}', ..)`).
fn passes_through(source: &str, through: &[&str]) -> bool {
    let squeezed: String = uncommented(source)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    squeezed.matches("${{").count() == 1
        && through
            .iter()
            .any(|expression| squeezed.ends_with(&format!("${{{{{expression}}}}}")))
}

/// The expressions a toolchain value in the file `name` may pass on: the
/// caller's `inputs.toolchain`, and in hosted-rust also its `pin` step's output,
/// which that step resolves from the input or rust-toolchain.toml alone
/// (`sim_toolchain_worst_day_readers`).
fn passthroughs(name: &str) -> &'static [&'static str] {
    if name == crate::wrapper::ACTION_REL {
        &["inputs.toolchain", "steps.pin.outputs.toolchain"]
    } else {
        &["inputs.toolchain"]
    }
}

/// The value of every `toolchain` key in the workflow, block or flow mapping,
/// quoted or not, on its line or the next, without a trailing comment. A key
/// whose next line is a mapping is an input's declaration, not a pin. A `$` value
/// other than one of `through` is a pin, named by its line.
fn toolchain_pins(workflow: &str, through: &[&str]) -> Vec<String> {
    let lines: Vec<&str> = workflow.lines().collect();
    let mut pins = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        for rest in line.split(['{', ',']).filter_map(after_key) {
            let word = uncommented(rest)
                .split([' ', '\t', '}'])
                .find(|word| !word.is_empty());
            let (value, source) = match word {
                Some(word) => (Some(word), Some(*line)),
                None => (next_line_value(&lines, at), next_line_value(&lines, at)),
            };
            let Some(value) = value.map(|value| value.trim().trim_matches(['"', '\''])) else {
                continue;
            };
            let Some(source) = source else {
                continue;
            };
            if value.starts_with('$') {
                if !passes_through(source, through) {
                    pins.push(uncommented(source).trim().to_owned());
                }
            } else if !value.is_empty() {
                pins.push(value.to_owned());
            }
        }
    }
    pins
}

/// Whether `line` holds YAML structure: neither blank nor only a comment.
pub(crate) fn structural(line: &str) -> bool {
    let text = line.trim_start();
    !text.is_empty() && !text.starts_with('#')
}

/// The pins of the workflow `name` (its file name) other than
/// `toolchain.release`. Every pin, not any pin: one job left on another
/// toolchain builds a different compiler's output while the manifest names another.
pub(crate) fn pin_problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
    let release = manifest.release.as_str();
    let drifted: BTreeSet<String> = toolchain_pins(text, passthroughs(name))
        .into_iter()
        .filter(|pin| pin.as_str() != release)
        .collect();
    if drifted.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "{name} pins {drifted:?}, but a workflow may pin only toolchain.release {release:?}; \
         the nightly is named in rust-toolchain.toml alone"
    )]
}

/// The indent of `line`, in spaces.
pub(crate) fn indent(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

/// The rule-4 violations of every workflow committed under `root`, and each
/// `release_jobs` entry that names no workflow there.
pub(crate) fn committed_problems(
    root: &Path,
    manifest: &Manifest,
) -> Result<Vec<String>, ParityError> {
    let mut found = manifest.faults.clone();
    let toolchain = root.join("rust-toolchain.toml");
    let source = if toolchain.exists() {
        Some(read(&toolchain)?)
    } else {
        None
    };
    found.extend(channel_faults(source.as_deref()));
    let entries = names(root, "")?;
    let mut held = Vec::new();
    for rel in workflow_files(root)? {
        let name = rel.trim_start_matches(".github/workflows/").to_owned();
        let text = read(&root.join(&rel))?;
        found.extend(pin_problems(manifest, &name, &text));
        found.extend(release_job_problems(manifest, &name, &text, &entries));
        found.extend(crate::overrides::override_problems(manifest, &name, &text));
        held.push(name);
    }
    for rel in action_files(root)?.files {
        let text = read(&root.join(&rel))?;
        found.extend(pin_problems(manifest, &rel, &text));
    }
    // Every file a step can run: each action's own files, and every script. A link
    // there is refused by rule 12, which walks the same trees.
    for rel in tree_files(root)?.0 {
        let text = read(&root.join(&rel))?;
        found.extend(crate::overrides::override_problems(manifest, &rel, &text));
    }
    // The cargo configs a workspace build reads, past the user's own.
    for rel in [".cargo/config.toml", ".cargo/config"] {
        let path = root.join(rel);
        if path.exists() {
            let text = read(&path)?;
            found.extend(crate::overrides::override_problems(manifest, rel, &text));
        }
    }
    for entry in &manifest.release_jobs {
        if !held
            .iter()
            .any(|name| entry.starts_with(&format!("{name} ")))
        {
            found.push(format!(
                "release_jobs names {entry:?}, which no workflow holds"
            ));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{passthroughs, toolchain_pins};

    /// Every spelling YAML allows is one pin; an input's mapping and an
    /// expression are not.
    #[test]
    fn every_spelling_of_a_pin_is_read() {
        let text = "a:\n  toolchain: \"x\"\n  toolchain: 'y'\n  toolchain: z # old\n\
                    toolchain:\n  toolchain: ${{ inputs.toolchain }}\n\
                    \x20 with: { cache-key: k, toolchain: \"w\" }\n  with: {toolchain: v}\n";
        assert_eq!(
            toolchain_pins(text, passthroughs("ci.yml")),
            ["x", "y", "z", "w", "v"]
        );
    }

    /// The `pin` step's output passes through hosted-rust alone: in any other
    /// file a step named `pin` is one the gate never read.
    #[test]
    fn only_hosted_rust_passes_its_pin_step_on() {
        let text = "  with:\n    toolchain: ${{ steps.pin.outputs.toolchain }}\n";
        assert!(toolchain_pins(text, passthroughs(crate::wrapper::ACTION_REL)).is_empty());
        assert_eq!(
            toolchain_pins(text, passthroughs("ci.yml")),
            ["toolchain: ${{ steps.pin.outputs.toolchain }}"]
        );
    }
}
