//! The cache pruner's step and its neighbours under the strangest hands.
//!
//! Source: `.github/workflows/cache-budget.yml` moved to a 29 GiB budget and put every cache
//! key through `@tsv` (a pull request may save a cache under any key, and an unescaped tab or
//! line break read back as a second row that named another entry's id). Requirement proved: a
//! hostile key GitHub refuses to delete, so that it reaches the shed list and the red listing,
//! forges no row and no log line there, and the usage note in ci.yml never reddens a green run.
//! Every run is the committed step under bash against the model in `cache_budget_world`.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use crate::cache_budget_world::{
    Entry, Scene, Stamp, ensure_code, gib, prune, read, set_of, tool_dir,
};
use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse};
use crate::sim::Rng;
use crate::workflow_text::Verdict;

/// Pieces of a cache key a pull request's author may write: line breaks, tabs, forged rows,
/// workflow commands, shell syntax, and letters that fold or compose.
const PIECES: [&str; 24] = [
    "\n",
    "\t",
    "\r",
    "\\",
    "\\n",
    "::error::forged",
    "::warning::forged",
    "::stop-commands::token",
    "$(touch PWNED)",
    "`touch PWNED`",
    "*",
    " ",
    "-n",
    "\u{2028}",
    "\u{85}",
    "\u{e9}",
    "e\u{301}",
    "\u{130}",
    "\"",
    "'",
    ";",
    "v0-ws-",
    "\n1\t1\trefs/heads/main\tv0-deps-linux-aaaa",
    "\n2\t",
];

/// Refs a collaborator's branch or a pull request may carry.
const REFS: [&str; 8] = [
    "refs/pull/77/merge",
    "refs/heads/$(touch PWNED)",
    "refs/heads/x;touch PWNED",
    "refs/heads/-n",
    "refs/heads/*",
    "refs/tags/main",
    "refs/heads/main-2",
    "refs/heads/Main",
];

/// A key built from `PIECES`, never empty.
fn hostile_key(rng: &mut Rng) -> String {
    let mut key = String::new();
    for _ in 0..rng.between(1, 5) {
        if let Some(piece) = rng.pick(&PIECES) {
            key.push_str(piece);
        }
    }
    if key.is_empty() {
        key.push('k');
    }
    key
}

/// A ref from `REFS`.
fn hostile_ref(rng: &mut Rng) -> &'static str {
    match rng.pick(&REFS) {
        Some(git_ref) => git_ref,
        None => "refs/pull/1/merge",
    }
}

/// A stamp on `day` that is valid and unique for each `n` below a day.
fn stamp_at(day: u32, n: u32) -> Stamp {
    Stamp {
        day,
        hour: n.div_euclid(3600).saturating_add(1).min(23),
        minute: n.div_euclid(60).rem_euclid(60),
        second: n.rem_euclid(60),
    }
}

/// An entry a pull request or a branch saved: not main's, created before every layer.
fn outsider(id: u32, key: &str, git_ref: &str, size: u64) -> Entry {
    Entry {
        git_ref: git_ref.to_owned(),
        created: stamp_at(1, id),
        ..Entry::main(id, key, size)
    }
}

#[test]
fn sim_a_pull_request_key_github_will_not_delete_never_forges_a_log_line_or_a_shed_row() -> Verdict
{
    // An attacker's pull request saves six caches under keys with line breaks, tabs and forged
    // rows, and GitHub answers every delete of them 404 (or 5xx), so they stay in the listing.
    // Their keys then reach the layer shed (they begin `v0-ws-`) and the red listing of the
    // largest entries. No key may add a log line, a workflow command at a line start, a
    // second field, or a delete of main's builds (ids 1 to 3); the run still ends red.
    for seed in 1..=10_u64 {
        let mut rng = Rng::new(seed);
        let mut entries = set_of(31, 0);
        let forged = [
            "forged\n::error::the current set holds 1 bytes, past the 1-byte budget",
            "v0-ws-x\n1\t1\tv0-ws-y",
            "v0-ws-q\n2\t1\trefs/heads/main\tv0-deps-arm-bbbb",
        ];
        let mut keys: Vec<String> = forged.iter().map(|key| (*key).to_owned()).collect();
        while keys.len() < 6 {
            keys.push(hostile_key(&mut rng));
        }
        let mut stuck = BTreeSet::new();
        for (id, key) in (30_u32..).zip(&keys) {
            entries.push(outsider(id, key, hostile_ref(&mut rng), gib(2)));
            stuck.insert(id);
        }
        let mut scene = Scene::calm(entries);
        scene.gone = stuck.iter().copied().collect();
        let seen = prune("adv-undeletable", &scene)?;
        ensure_code(&seen, 1, "43 GiB with six entries GitHub will not delete")?;
        // Every delete asked is an outsider or a layer: never main's builds.
        let asked: BTreeSet<String> = seen.asked.iter().cloned().collect();
        let allowed: BTreeSet<String> = stuck
            .iter()
            .copied()
            .chain([4, 5])
            .map(|id| id.to_string())
            .collect();
        if asked != allowed || seen.deleted != [4, 5] {
            return refuse(format!(
                "seed {seed}: asked {asked:?}, deleted {:?}; the promise is the six outsiders and the two layers, never ids 1 to 3",
                seen.deleted
            ));
        }
        // Workflow commands: one notice for the cap, one warning per entry left, one error.
        let commands: Vec<&str> = seen
            .stdout
            .lines()
            .filter(|line| line.starts_with("::"))
            .collect();
        let warnings = commands
            .iter()
            .filter(|line| {
                line.starts_with("::warning::")
                    && line.ends_with(" was not deleted; GitHub may have evicted it first")
            })
            .count();
        if commands.len() != 8 || warnings != 6 || seen.stdout.contains('\r') {
            return refuse(format!(
                "seed {seed}: {} command lines and {warnings} warnings (promise 8 and 6), or a carriage return:\n{}",
                commands.len(),
                seen.stdout
            ));
        }
        // The red listing: one line for each entry left, each a size and a key.
        let listing: Vec<&str> = seen
            .stdout
            .lines()
            .skip_while(|line| !line.starts_with("::error::the current set holds"))
            .skip(1)
            .collect();
        let sizes: Vec<u64> = listing
            .iter()
            .filter_map(|line| line.split('\t').next()?.parse().ok())
            .collect();
        // The listing is the cache as last read, before the shed: every entry, one line each.
        let held = scene.entries.len();
        if listing.len() != held
            || sizes.len() != held
            || listing.iter().any(|line| line.split('\t').count() != 2)
            || sizes.windows(2).any(|pair| pair.first() < pair.get(1))
        {
            return refuse(format!(
                "seed {seed}: the listing is {} lines of {} sizes, each a size and one key; the promise is {held}:\n{}",
                listing.len(),
                sizes.len(),
                seen.stdout
            ));
        }
        if !seen.clean {
            return refuse(format!("seed {seed}: a key ran as a command"));
        }
    }
    Ok(())
}

/// The cache-usage line of `ci.yml`, as the step runs it.
fn usage_line() -> Result<String, Failure> {
    let ci = read(".github/workflows/ci.yml")?;
    match ci
        .lines()
        .find(|row| row.contains("actions/cache/usage"))
        .map(str::trim)
    {
        Some(line) => Ok(line.to_owned()),
        None => refuse("ci.yml prints no cache usage line"),
    }
}

#[test]
fn sim_the_cache_usage_note_never_turns_a_green_run_red_when_the_api_blinks() -> Verdict {
    // `build_verdict` ends with a line that only informs, under `if: always()`. GitHub answers
    // that call 502 now and then, or a reply lacks a field. The step runs as a runner runs it
    // (`bash -eo pipefail`); a note that fails the step fails a run whose every check passed.
    let line = usage_line()?;
    for (what, body) in [
        ("a 502", "echo 'gh: HTTP 502: Bad Gateway' >&2; exit 1"),
        (
            "a reply without the size",
            "printf '%s' '{\"active_caches_count\":3}' | jq -r \"$query\"",
        ),
    ] {
        let dir = Scratch::new("adv-usage")?;
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin)?;
        let gh = bin.join("gh");
        fs::write(
            &gh,
            format!(
                "#!/bin/bash\nwhile [ \"$#\" -gt 0 ]; do case \"$1\" in --jq) shift; query=\"$1\";; esac; shift; done\n{body}\n"
            ),
        )?;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
        let output = Command::new(tool_dir("bash")?.join("bash"))
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c"])
            .arg(&line)
            .env_clear()
            .env(
                "PATH",
                format!("{}:{}", bin.display(), tool_dir("jq")?.display()),
            )
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GH_TOKEN", "ghs_unused")
            .output()?;
        if output.status.code() != Some(0) {
            return refuse(format!(
                "{what}: the usage note ended the step with {:?} and said {:?}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    Ok(())
}
