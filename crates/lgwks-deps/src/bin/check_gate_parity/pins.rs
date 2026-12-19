//! Rule 4: the toolchain pins of every workflow and composite action (ADR 0066).
//!
//! The nightly every job builds on is named in `rust-toolchain.toml` alone, which
//! hosted-rust reads when a job passes no `toolchain`, so a Dependabot bump of
//! that one file moves every job. A workflow may pin only `[toolchain] release`,
//! and each job `release_jobs` names must pin it: with no pin it builds the
//! release's proof on the nightly and goes green.

use std::collections::BTreeSet;
use std::path::Path;

use crate::bounded_fetch::{action_files, workflow_files};
use crate::lanes::{Manifest, channel_faults};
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
fn next_line_value<'text>(lines: &[&'text str], at: usize) -> Option<&'text str> {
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
fn structural(line: &str) -> bool {
    let text = line.trim_start();
    !text.is_empty() && !text.starts_with('#')
}

/// The lines of job `job` in `workflow`: from its `  <job>:` key to the next key
/// at the same indent, or `None` unless the workflow has one top-level `jobs:` and
/// one such key in it. Keys are read only in the `jobs:` section, at its own
/// indent: a block scalar's text there is deeper, so it never reads as a job.
fn job_block<'text>(workflow: &'text str, job: &str) -> Option<Vec<&'text str>> {
    let mut tops = workflow
        .lines()
        .enumerate()
        .filter(|entry| entry.1.trim_end() == "jobs:");
    let (start, _) = tops.next()?;
    if tops.next().is_some() {
        return None;
    }
    let section: Vec<&str> = workflow
        .lines()
        .skip(start.checked_add(1)?)
        .take_while(|line| !structural(line) || line.starts_with(' '))
        .collect();
    let key = format!("  {job}:");
    let mut keys = section
        .iter()
        .enumerate()
        .filter(|entry| entry.1.trim_end() == key);
    let (at, _) = keys.next()?;
    if keys.next().is_some() {
        return None;
    }
    Some(
        section
            .iter()
            .skip(at.checked_add(1)?)
            .take_while(|line| !structural(line) || line.starts_with("   "))
            .copied()
            .collect(),
    )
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
fn indent(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

/// The steps of a job's block, each the lines of one `- ` item of its `steps:`.
/// `steps:` counts only at the job's own key indent, and only once: a block
/// scalar's text sits deeper, and a job with two `steps:` keys yields no steps, so
/// the caller refuses it.
fn steps<'text>(block: &[&'text str]) -> Vec<Vec<&'text str>> {
    let Some(child) = block
        .iter()
        .find(|line| structural(line))
        .map(|line| indent(line))
    else {
        return Vec::new();
    };
    let mut keys = block
        .iter()
        .enumerate()
        .filter(|entry| indent(entry.1) == child && entry.1.trim() == "steps:");
    let (Some((at, _)), None) = (keys.next(), keys.next()) else {
        return Vec::new();
    };
    let body: Vec<&str> = block
        .iter()
        .skip(at.saturating_add(1))
        .take_while(|line| {
            !structural(line)
                || indent(line) > child
                || (indent(line) == child && line.trim_start().starts_with("- "))
        })
        .copied()
        .collect();
    let Some(item) = body.iter().find(|line| line.trim_start().starts_with("- ")) else {
        return Vec::new();
    };
    let at = indent(item);
    let mut found: Vec<Vec<&str>> = Vec::new();
    for line in body {
        let opens = indent(line) == at && line.trim_start().starts_with("- ");
        match found.last_mut() {
            Some(step) if !opens => step.push(line),
            _ if opens => found.push(vec![line]),
            _ => {}
        }
    }
    found
}

/// The key text of one line of a step: past its indent and a leading `-`.
fn key_text(line: &str) -> &str {
    let line = line.trim_start();
    match line.strip_prefix('-') {
        Some(item) => item.trim_start(),
        None => line,
    }
}

/// The value of `key` in one line of a step, without quotes or a trailing comment.
fn value<'text>(line: &'text str, key: &str) -> Option<&'text str> {
    let rest = key_text(line).strip_prefix(key)?;
    Some(uncommented(rest).trim().trim_matches(['"', '\'']))
}

/// The column a line's key starts at, past its indent and a leading `- `.
fn key_column(line: &str) -> usize {
    line.len().saturating_sub(key_text(line).len())
}

/// The index and value of the step's own `key`: a line at the column the step's
/// `- ` opens, never a key nested in a mapping or written in a block scalar.
fn own<'text>(step: &[&'text str], key: &str) -> Option<(usize, &'text str)> {
    let column = key_column(step.first()?);
    step.iter().enumerate().find_map(|(at, line)| {
        (key_column(line) == column).then_some(())?;
        Some((at, value(line, key)?))
    })
}

/// The values of the `toolchain:` keys among the direct children of the step's
/// own block `with:`, each on its key's line or as the plain scalar on the next; a
/// line deeper than the first child is a block scalar's text, a comment or blank
/// line is no line of YAML, and text inside another key's value is never a pin. A
/// flow `with: {..}` pins nothing.
fn with_pins(step: &[&str]) -> Vec<String> {
    let Some((at, "")) = own(step, "with:") else {
        return Vec::new();
    };
    let Some(column) = step.first().map(|line| key_column(line)) else {
        return Vec::new();
    };
    let inner: Vec<&str> = step
        .iter()
        .skip(at.saturating_add(1))
        .filter(|line| structural(line))
        .take_while(|line| indent(line) > column)
        .copied()
        .collect();
    let Some(child) = inner.first().map(|line| indent(line)) else {
        return Vec::new();
    };
    inner
        .iter()
        .enumerate()
        .filter(|entry| indent(entry.1) == child)
        .filter_map(|(at, line)| match value(line, "toolchain:")? {
            "" => next_line_value(&inner, at),
            pin => Some(pin),
        })
        .map(|pin| pin.trim_matches(['"', '\'']))
        .filter(|pin| !pin.is_empty() && !pin.starts_with('$'))
        .map(str::to_owned)
        .collect()
}

/// Each job of the workflow `name` that `release_jobs` names and that the
/// workflow lacks, that runs no hosted-rust step, or whose hosted-rust step's
/// own `with:` does not pin `release`: hosted-rust resolves an empty input to
/// the nightly, so a pin anywhere else (another step, an `env:`) pins nothing.
fn release_job_problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
    let release = manifest.release.as_str();
    let mut found = Vec::new();
    for entry in &manifest.release_jobs {
        let Some(job) = entry
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(' '))
        else {
            continue;
        };
        let Some(block) = job_block(text, job) else {
            found.push(format!(
                "{name} has no single job {job:?} under one `jobs:` key, which release_jobs names"
            ));
            continue;
        };
        let all = steps(&block);
        let is_hosted = |step: &Vec<&str>| {
            own(step, "uses:").is_some_and(|(_, used)| used == "./.github/actions/hosted-rust")
        };
        // Only a checkout may run before the pin: any other step builds on the nightly.
        let before = match all.iter().position(is_hosted) {
            Some(first) => all.get(..first),
            None => None,
        };
        let early = before.into_iter().flatten().any(|step| {
            !own(step, "uses:").is_some_and(|(_, used)| used.starts_with("actions/checkout@"))
        });
        if early {
            found.push(format!(
                "{name} job {job:?} runs a step before its hosted-rust step pins \
                 toolchain.release {release:?}, so that step builds on the nightly"
            ));
        }
        let hosted: Vec<Vec<&str>> = all.into_iter().filter(|step| is_hosted(step)).collect();
        // A step that may be skipped or may fail quietly installs nothing for the steps after it.
        if hosted
            .iter()
            .any(|step| own(step, "if:").is_some() || own(step, "continue-on-error:").is_some())
        {
            found.push(format!(
                "{name} job {job:?} runs its hosted-rust step under `if:` or \
                 `continue-on-error:`, so the release {release:?} may never be installed"
            ));
        }
        if hosted.is_empty() {
            found.push(format!(
                "{name} job {job:?} runs no hosted-rust step, so nothing pins toolchain.release {release:?}"
            ));
        }
        let unpinned = |step: &Vec<&str>| {
            let pins = with_pins(step);
            pins.is_empty() || pins.iter().any(|pin| pin != release)
        };
        if hosted.iter().any(unpinned) {
            found.push(format!(
                "{name} job {job:?} runs a hosted-rust step whose own `with:` does not pin \
                 toolchain.release {release:?}, so it builds the release's proof on the nightly"
            ));
        }
    }
    found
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
    let mut names = Vec::new();
    for rel in workflow_files(root)? {
        let name = rel.trim_start_matches(".github/workflows/").to_owned();
        let text = read(&root.join(&rel))?;
        found.extend(pin_problems(manifest, &name, &text));
        found.extend(release_job_problems(manifest, &name, &text));
        found.extend(crate::overrides::override_problems(manifest, &name, &text));
        names.push(name);
    }
    for rel in action_files(root)?.files {
        let text = read(&root.join(&rel))?;
        found.extend(pin_problems(manifest, &rel, &text));
        found.extend(crate::overrides::override_problems(manifest, &rel, &text));
    }
    for entry in &manifest.release_jobs {
        if !names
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
    use super::{job_block, passthroughs, pin_problems, release_job_problems, toolchain_pins};
    use crate::lanes::{Manifest, read_manifest};

    /// Both rules over one workflow, as `committed_problems` runs them.
    fn problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
        let mut found = pin_problems(manifest, name, text);
        found.extend(release_job_problems(manifest, name, text));
        found
    }

    const MANIFEST: &str = "[toolchain]\nrelease = \"1.2.3\"\nrelease_jobs = [\"ci.yml ship\"]\n";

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

    /// A job's block ends at the next job, and a missing job is `None`.
    #[test]
    fn a_job_block_ends_at_the_next_job() {
        let text = "jobs:\n  ship:\n    steps:\n      - run: a\n\n  next:\n    steps: []\n";
        assert_eq!(
            job_block(text, "ship"),
            Some(vec!["    steps:", "      - run: a", ""])
        );
        assert_eq!(job_block(text, "gone"), None);
    }

    /// A release job with its one hosted-rust step pinning the release.
    const GOOD: &str = "jobs:\n  ship:\n    env:\n      A: b\n    steps:\n      - uses: actions/checkout@v6\n\
                        \x20       with:\n          fetch-depth: 1\n      - name: Pin\n\
                        \x20       uses: ./.github/actions/hosted-rust\n        with:\n\
                        \x20         toolchain: \"1.2.3\"\n          cache-key: docs\n      - run: cargo doc\n\
                        \x20 other:\n    steps: []\n";

    const UNPINNED: &str = "ci.yml job \"ship\" runs a hosted-rust step whose own `with:` does not \
                            pin toolchain.release \"1.2.3\", so it builds the release's proof on the nightly";

    /// A release job that loses its pin, a pin of the nightly in any job, and a
    /// release job the workflow lacks are each refused by name.
    #[test]
    fn a_release_job_without_its_pin_is_refused() {
        let manifest = read_manifest(MANIFEST);
        assert_eq!(problems(&manifest, "ci.yml", GOOD), Vec::<String>::new());
        let lost = GOOD.replace("          toolchain: \"1.2.3\"\n", "");
        assert_eq!(problems(&manifest, "ci.yml", &lost), [UNPINNED]);
        let moved = format!("{lost}      toolchain: \"1.2.3\"\n");
        assert_eq!(
            problems(&manifest, "ci.yml", &moved).len(),
            1,
            "a pin in another job"
        );
        let nightly = GOOD.replace(
            "other:\n    steps: []",
            "other:\n    with:\n      toolchain: nightly-2026-01-01",
        );
        assert_eq!(
            problems(&manifest, "ci.yml", &nightly),
            [
                "ci.yml pins {\"nightly-2026-01-01\"}, but a workflow may pin only toolchain.release \
              \"1.2.3\"; the nightly is named in rust-toolchain.toml alone"
            ]
        );
        assert_eq!(
            problems(&manifest, "ci.yml", "jobs:\n  other: {}\n"),
            ["ci.yml has no single job \"ship\" under one `jobs:` key, which release_jobs names"]
        );
        for twice in [
            "jobs:\n  ship:\n    steps: []\n  ship:\n    steps: []\n",
            "jobs:\n  ship:\n    steps: []\njobs:\n  ship:\n    steps: []\n",
        ] {
            assert_eq!(
                problems(&manifest, "ci.yml", twice),
                [
                    "ci.yml has no single job \"ship\" under one `jobs:` key, which release_jobs names"
                ],
                "{twice}"
            );
        }
        assert_eq!(
            problems(&manifest, "pages.yml", &lost),
            Vec::<String>::new()
        );
    }

    /// The pin counts only in the hosted-rust step's own `with:`: one moved to
    /// another step, to the step's or the job's `env:`, under a `with:` that opens
    /// the step, inside a block scalar, behind a nested `with:` in a block scalar,
    /// or a second hosted-rust step with none
    /// (however its `uses:` is commented) leaves an input that resolves to the nightly.
    #[test]
    fn a_release_pin_counts_only_in_the_hosted_rust_with() {
        let manifest = read_manifest(MANIFEST);
        let pin = "          toolchain: \"1.2.3\"\n";
        let lost = GOOD.replace(pin, "");
        let elsewhere = [
            lost.replace("          fetch-depth: 1\n", &format!("          fetch-depth: 1\n{pin}")),
            lost.replace("      A: b\n", "      A: b\n      toolchain: \"1.2.3\"\n"),
            lost.replace(
                "        with:\n          cache-key",
                "        env:\n          toolchain: \"1.2.3\"\n        with:\n          cache-key",
            ),
            GOOD.replace(
                "      - run: cargo doc\n",
                "      - uses: ./.github/actions/hosted-rust\n        with:\n          cache-key: x\n      - run: cargo doc\n",
            ),
            GOOD.replace("          toolchain: \"1.2.3\"", "          toolchain: \"1.2.4\""),
            GOOD.replace(
                "      - name: Pin\n        uses: ./.github/actions/hosted-rust\n        with:\n\
                 \x20         toolchain: \"1.2.3\"\n          cache-key: docs\n",
                "      - with:\n          cache-key: docs\n        env:\n          toolchain: \"1.2.3\"\n\
                 \x20       uses: ./.github/actions/hosted-rust\n",
            ),
            lost.replace("          cache-key: docs\n", "          cache-key: |\n            toolchain: \"1.2.3\"\n"),
            GOOD.replace(
                "      - run: cargo doc\n",
                "      - uses: ./.github/actions/hosted-rust # note\n        with:\n          cache-key: x\n\
                 \x20     - run: cargo doc\n",
            ),
            lost.replace(
                "        with:\n          cache-key: docs\n",
                "        env:\n          NOTE: |\n            with:\n              toolchain: \"1.2.3\"\n\
                 \x20       with:\n          cache-key: docs\n",
            ),
            lost.replace("cache-key: docs", "cache-key: \"docs,toolchain: 1.2.3\""),
            lost.replace("cache-key: docs", "cache-key: \"docs{toolchain: 1.2.3\""),
            lost.replace(
                "        with:\n          cache-key: docs\n",
                "        with: { cache-key: \"a,toolchain: 1.2.3\" }\n",
            ),
        ];
        for (case, text) in elsewhere.iter().enumerate() {
            assert!(
                problems(&manifest, "ci.yml", text)
                    .iter()
                    .any(|problem| problem == UNPINNED),
                "case {case} must be refused: {text}"
            );
        }
        let quoted = GOOD.replace(
            "      - run: cargo doc\n",
            "      - run: cargo doc\n        env:\n          NOTE: |\n\
             \x20           uses: ./.github/actions/hosted-rust\n",
        );
        assert_eq!(
            problems(&manifest, "ci.yml", &quoted),
            Vec::<String>::new(),
            "a `uses:` inside a block scalar is text, not the step's own key"
        );
        let no_step = GOOD.replace(
            "./.github/actions/hosted-rust",
            "dtolnay/rust-toolchain@stable",
        );
        assert_eq!(
            problems(&manifest, "ci.yml", &no_step),
            [
                "ci.yml job \"ship\" runs no hosted-rust step, so nothing pins toolchain.release \"1.2.3\""
            ]
        );
    }
}
