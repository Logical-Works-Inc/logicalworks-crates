//! What else in the repository decides who reaches the merge token and what the bot may queue.
//!
//! Source: `.github/workflows/dependabot-merge.yml` enqueues every pull request the bot opens;
//! `.github/dependabot.yml` decides which pull requests the bot opens at all, and holds
//! `rustls` below 0.23.48 under the cargo entry for `/`. The merge workflow's own file is held
//! line by line by `sim_dependabot_merge`; these journeys hold the promises that live beside it:
//! a re-run by a person still enqueues the bot's pull request, no other file can read or fan out
//! the merge secret, a bad `dependabot.yml` does not silently stop the updates, and the hold on
//! `rustls` is on every entry whose lockfile the library is in.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::gh_expr::{condition, put};
use crate::merge_box::{Tree, text_of, tree};
use crate::replay::{Failure, refuse};
use crate::sim_dependabot_merge::{BOT, Decoy, FILE, committed, pull_request_event};
use crate::workflow_text::{Verdict, code, indent, job_field, jobs_of, rows_of, unquote};

/// The `if:` of the merge workflow's one job.
fn guard() -> Result<String, Failure> {
    let text = committed()?;
    let rows = rows_of(&text);
    let jobs = jobs_of(&rows);
    match jobs.first().and_then(|job| job_field(&rows, job, "if")) {
        Some((_, value)) => Ok(value),
        None => refuse("the merge job has no `if:`"),
    }
}

#[test]
fn sim_a_person_re_running_the_bots_pull_request_still_enqueues_it() -> Verdict {
    // The enqueue fails on a Tuesday (the queue was off for an hour), the Director presses
    // "Re-run all jobs" on the bot's pull request: the actor, the triggering actor and the sender
    // are now a person, the author is still the bot. A condition that learned to ask who is
    // acting would leave the pull request red forever; every action the workflow listens to must
    // still run the job.
    let guard = guard()?;
    for action in ["opened", "reopened", "synchronize"] {
        for person in ["the-director", "Dependabot", "github-actions[bot]"] {
            let mut event = pull_request_event(BOT, 7, Decoy::Bare);
            for path in [
                "github.actor",
                "github.triggering_actor",
                "github.event.sender.login",
            ] {
                put(&mut event, path, person);
            }
            put(&mut event, "github.event.action", action);
            if !condition(&guard, &event)? {
                return refuse(format!(
                    "{person} re-ran the bot's pull request ({action}) and the job was skipped"
                ));
            }
        }
    }
    Ok(())
}

/// Every workflow and composite action of the committed tree with its text.
fn automation(files: &Tree) -> Result<BTreeMap<String, String>, Failure> {
    let mut found = BTreeMap::new();
    for rel in files.keys() {
        if rel.starts_with(".github/workflows/") || rel.starts_with(".github/actions/") {
            found.insert(rel.clone(), text_of(files, rel)?);
        }
    }
    Ok(found)
}

/// The spellings that hand every secret to something, which no row of any file may carry.
const FAN_OUT: [&str; 4] = [
    "secrets: inherit",
    "secrets:inherit",
    "tojson(secrets",
    "secrets[",
];

#[test]
fn sim_no_other_file_can_read_or_fan_out_the_merge_secret() -> Verdict {
    // An agent adding a notify step to another workflow writes `secrets: inherit` or
    // `toJSON(secrets)` "so it just works": from then on the merge secret reaches that file's
    // runners, and every pull request that file runs on. The secret is named once, in the merge
    // workflow, and no row anywhere enumerates secrets.
    let files = tree()?;
    let found = automation(&files)?;
    if !found.contains_key(FILE) {
        return refuse(format!("{FILE} is not among the files read"));
    }
    let mut leaks = Vec::new();
    for (rel, text) in &found {
        for (row, number) in text.lines().zip(1_usize..) {
            let body = code(row);
            let lowered = body.to_ascii_lowercase();
            if FAN_OUT.iter().any(|spelling| lowered.contains(spelling)) {
                leaks.push(format!("{rel}:{number} fans secrets out: {body}"));
            }
            if rel != FILE && body.contains("DEPENDABOT_MERGE_TOKEN") {
                leaks.push(format!("{rel}:{number} names the merge secret"));
            }
        }
    }
    if leaks.is_empty() {
        Ok(())
    } else {
        refuse(format!(
            "the merge secret can leave its file:\n{}",
            leaks.join("\n")
        ))
    }
}

/// One `package-ecosystem` entry of `dependabot.yml`.
#[derive(Debug)]
struct Entry {
    /// The ecosystem, unquoted.
    ecosystem: String,
    /// The directories it updates, from `directory:` or `directories:`.
    dirs: Vec<String>,
    /// The keys it sets itself, with how often.
    keys: BTreeMap<String, usize>,
    /// Its rows.
    text: String,
}

/// The entries of a `dependabot.yml`.
fn entries_of(text: &str) -> Vec<Entry> {
    let mut found: Vec<Entry> = Vec::new();
    let mut key_col = 0_usize;
    let mut listing = false;
    for row in text.lines() {
        let body = code(row).trim();
        if body.is_empty() {
            continue;
        }
        let (own, inner) = match body.strip_prefix("- ") {
            Some(inner) if inner.starts_with("package-ecosystem:") => {
                key_col = indent(row).saturating_add(2);
                found.push(Entry {
                    ecosystem: String::new(),
                    dirs: Vec::new(),
                    keys: BTreeMap::new(),
                    text: String::new(),
                });
                (true, inner)
            }
            _ => (indent(row) == key_col, body),
        };
        let Some(entry) = found.last_mut() else {
            continue;
        };
        entry.text.push_str(row);
        entry.text.push('\n');
        let Some((key, value)) = inner.split_once(':') else {
            if listing && let Some(item) = inner.strip_prefix("- ") {
                entry.dirs.push(unquote(item.trim()));
            }
            continue;
        };
        if !own {
            continue;
        }
        let count = entry.keys.entry(key.trim().to_owned()).or_insert(0);
        *count = count.saturating_add(1);
        listing = key.trim() == "directories" && value.trim().is_empty();
        match key.trim() {
            "package-ecosystem" => entry.ecosystem = unquote(value.trim()),
            "directory" => entry.dirs.push(unquote(value.trim())),
            "directories" => {
                let flow = value.trim().trim_start_matches('[').trim_end_matches(']');
                entry.dirs.extend(
                    flow.split(',')
                        .map(|item| unquote(item.trim()))
                        .filter(|item| !item.is_empty()),
                );
            }
            _ => {}
        }
    }
    found
}

/// Why `dependabot.yml` would silently stop or double some updates.
fn dependabot_problems(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pairs: BTreeMap<(String, String), usize> = BTreeMap::new();
    for entry in entries_of(text) {
        for (key, count) in &entry.keys {
            if *count > 1 {
                out.push(format!("{} sets `{key}` {count} times", entry.ecosystem));
            }
        }
        if entry.keys.contains_key("directory") && entry.keys.contains_key("directories") {
            out.push(format!(
                "{} sets both directory and directories",
                entry.ecosystem
            ));
        }
        if entry.dirs.is_empty() {
            out.push(format!("{} names no directory", entry.ecosystem));
        }
        for dir in &entry.dirs {
            let seen = pairs
                .entry((entry.ecosystem.clone(), dir.clone()))
                .or_insert(0);
            *seen = seen.saturating_add(1);
        }
    }
    for ((ecosystem, dir), count) in pairs {
        if count > 1 {
            out.push(format!("{ecosystem} {dir} is listed {count} times"));
        }
    }
    out
}

#[test]
fn sim_dependabot_yml_has_no_entry_that_silently_stops_an_update() -> Verdict {
    // A YAML mapping with a repeated key keeps the last one without a word, and `directory` with
    // `directories` is refused by GitHub's parser with a banner nobody reads: either way the
    // bot stops opening pull requests for that entry and nothing is red. The committed file must
    // be clean, and the checker must see each fault, so a clean answer means something.
    let text = text_of(&tree()?, ".github/dependabot.yml")?;
    let problems = dependabot_problems(&text);
    if !problems.is_empty() {
        return refuse(format!("dependabot.yml: {problems:?}"));
    }
    let doubled = text.replacen(
        "    open-pull-requests-limit: 10\n",
        "    open-pull-requests-limit: 10\n    open-pull-requests-limit: 0\n",
        1,
    );
    let both = text.replacen(
        "    directory: \"/bench\"\n",
        "    directory: \"/bench\"\n    directories: [\"/bench\"]\n",
        1,
    );
    let twice = text.replacen("\"/bench/async\"", "\"/bench/std-measure\"", 1);
    for (story, broken) in [
        ("a doubled key", doubled),
        ("both spellings", both),
        ("a doubled directory", twice),
    ] {
        if dependabot_problems(&broken).is_empty() {
            return refuse(format!("the checker did not see {story}"));
        }
    }
    Ok(())
}

/// The version `lock` holds of the package `name`, when a `[[package]]` table names it.
fn locked_version(lock: &str, name: &str) -> Option<String> {
    let (_, after) = lock.split_once(&format!("\nname = \"{name}\"\nversion = \""))?;
    let (version, _) = after.split_once('"')?;
    Some(version.to_owned())
}

#[test]
fn sim_the_rustls_hold_is_on_every_cargo_entry_whose_lockfile_holds_rustls() -> Verdict {
    // The hold keeps rustls below 0.23.48 until the Director picks the provider, and the merge
    // workflow queues every bot pull request: a second cargo entry (a bench rig, a nested
    // workspace) whose lockfile also resolves rustls and which carries no hold opens the very
    // bump the hold exists to stop, and the queue lands it as soon as the checks are green.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let text = text_of(&tree()?, ".github/dependabot.yml")?;
    let mut open = Vec::new();
    for entry in entries_of(&text) {
        if entry.ecosystem != "cargo" {
            continue;
        }
        let held =
            entry.text.contains("dependency-name: \"rustls\"") && entry.text.contains(">=0.23.48");
        for dir in &entry.dirs {
            let lock = root.join(dir.trim_start_matches('/')).join("Cargo.lock");
            if !lock.is_file() || held {
                continue;
            }
            if let Some(version) = locked_version(&fs::read_to_string(&lock)?, "rustls") {
                open.push(format!(
                    "{dir}: its Cargo.lock holds rustls {version} and the entry has no hold"
                ));
            }
        }
    }
    if open.is_empty() {
        Ok(())
    } else {
        refuse(format!(
            "rustls can be bumped past the hold:\n{}",
            open.join("\n")
        ))
    }
}
