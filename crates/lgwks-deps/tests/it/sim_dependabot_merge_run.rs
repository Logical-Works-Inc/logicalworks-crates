//! The Dependabot merge step's script, run under bash the way a runner runs it, with a `gh`
//! that records what it was given.
//!
//! Source: `.github/workflows/dependabot-merge.yml` has one step: refuse an empty secret, then
//! `gh pr merge --auto` the pull request. Its observers are the Director reading a red run, the
//! merge queue, and an attacker who can read nothing but the run's log and its timing. The
//! script is extracted from the committed workflow and executed with a cleared environment, a
//! throwaway home, and tripwire stubs for every program that could carry a secret out.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_dependabot_merge::{committed, run_script};
use crate::workflow_text::Verdict;

/// The programs the script must never reach for.
const TRIPWIRES: [&str; 8] = [
    "curl", "wget", "nc", "ssh", "git", "python3", "node", "base64",
];

/// A pull request address the bot's event would carry.
const URL: &str = "https://github.com/o/r/pull/41";

/// The `gh` stub: one record of its argv (NUL-ended) and its `GH_TOKEN` per call.
const FAKE_GH: &str = r#"#!/bin/sh
n=1
while [ -e "$FAKE_LOG/gh.$n.argv" ]; do n=$((n + 1)); done
: > "$FAKE_LOG/gh.$n.argv"
for word in "$@"; do printf '%s\0' "$word" >> "$FAKE_LOG/gh.$n.argv"; done
printf '%s' "${GH_TOKEN-<unset>}" > "$FAKE_LOG/gh.$n.token"
echo "gh: the stub was called" >&2
exit "${FAKE_GH_EXIT:-0}"
"#;

/// What one run of the script left for anyone to see.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    /// The step's exit code.
    code: Option<i32>,
    /// What it printed.
    stdout: String,
    /// What it wrote to the error stream.
    stderr: String,
    /// The argv of each `gh` call.
    calls: Vec<Vec<String>>,
    /// The `GH_TOKEN` each `gh` call held.
    tokens: Vec<String>,
    /// The tripwires that fired.
    tripped: Vec<String>,
    /// What the script left in its working directory.
    work: Vec<String>,
}

impl Seen {
    /// Everything an outsider sees, without the token `gh` was handed.
    fn outside(&self) -> String {
        format!(
            "{:?}|{}|{}|{:?}|{:?}|{:?}",
            self.code, self.stdout, self.stderr, self.calls, self.tripped, self.work
        )
    }
}

/// Write `body` as an executable.
fn executable(path: &Path, body: &str) -> Result<(), Failure> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The directory of stubs: `gh` and a tripwire for each program that could carry a secret out.
fn stage_bin(root: &Path) -> Result<(), Failure> {
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    executable(&bin.join("gh"), FAKE_GH)?;
    for name in TRIPWIRES {
        let body = format!("#!/bin/sh\n: > \"$FAKE_LOG/tripwire.{name}\"\nexit 99\n");
        executable(&bin.join(name), &body)?;
    }
    Ok(())
}

/// The sorted names in a directory.
fn names(dir: &Path) -> Result<Vec<String>, Failure> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        found.push(entry?.file_name().to_string_lossy().into_owned());
    }
    found.sort();
    Ok(found)
}

/// The arguments one call recorded.
fn words(record: &str) -> Vec<String> {
    match record.strip_suffix('\0') {
        Some(inner) => inner.split('\0').map(str::to_owned).collect(),
        None => Vec::new(),
    }
}

/// Run `script` for one pull request in its own directory under `root`.
fn go(
    root: &Path,
    label: &str,
    script: &str,
    token: Option<&str>,
    pr: &str,
    gh_exit: u8,
) -> Result<Seen, Failure> {
    let home = root.join(label);
    let (work, log) = (home.join("work"), home.join("log"));
    for dir in [&work, &log] {
        fs::create_dir_all(dir)?;
    }
    for decoy in ["a", "b", "*", "PWNED-decoy"] {
        fs::write(work.join(decoy), "decoy")?;
    }
    let file = home.join("step.sh");
    fs::write(&file, script)?;
    let path = format!("{}:/usr/bin:/bin", root.join("bin").display());
    let mut command = Command::new("/bin/bash");
    command
        .arg("-e")
        .arg(&file)
        .current_dir(&work)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("PR", pr)
        .env("FAKE_LOG", &log)
        .env("FAKE_GH_EXIT", gh_exit.to_string());
    if let Some(secret) = token {
        command.env("GH_TOKEN", secret);
    }
    let output = command.output()?;
    let (mut calls, mut tokens) = (Vec::new(), Vec::new());
    for number in 1_u32.. {
        let argv = log.join(format!("gh.{number}.argv"));
        if !argv.exists() {
            break;
        }
        calls.push(words(&fs::read_to_string(&argv)?));
        tokens.push(fs::read_to_string(log.join(format!("gh.{number}.token")))?);
    }
    let tripped = names(&log)?
        .into_iter()
        .filter(|name| name.starts_with("tripwire."))
        .collect();
    Ok(Seen {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        calls,
        tokens,
        tripped,
        work: names(&work)?,
    })
}

/// The script, the scratch root with stubs staged, ready to run.
fn staged(label: &str) -> Result<(String, Scratch), Failure> {
    let (_, script) = run_script(&committed()?)?;
    let scratch = Scratch::new(label)?;
    stage_bin(scratch.path())?;
    Ok((script, scratch))
}

/// Fail unless `seen` is the one clean merge call for `url` that held `secret`.
fn ensure_one_merge(seen: &Seen, secret: &str, url: &str) -> Verdict {
    if seen.code != Some(0) {
        return refuse(format!("the step ended {:?}: {}", seen.code, seen.stderr));
    }
    let (Some(call), 1) = (seen.calls.first(), seen.calls.len()) else {
        return refuse(format!(
            "gh was called {} times, not once",
            seen.calls.len()
        ));
    };
    let forbidden = ["--admin", "--force", "--delete-branch"];
    if call.get(..2) != Some(&["pr".to_owned(), "merge".to_owned()][..])
        || !call.iter().any(|word| word == "--auto")
        || call.last().map(String::as_str) != Some(url)
        || call.iter().any(|word| forbidden.contains(&word.as_str()))
    {
        return refuse(format!(
            "gh was not asked to `pr merge --auto {url}`: {call:?}"
        ));
    }
    if seen.tokens != [secret] {
        return refuse("gh did not hold the secret exactly".to_owned());
    }
    let leaked = |text: &str| text.contains(secret);
    if call.iter().any(|word| leaked(word)) || leaked(&seen.stdout) || leaked(&seen.stderr) {
        return refuse("the secret reached gh's arguments or the run's log");
    }
    if !seen.tripped.is_empty() || seen.work != ["*", "PWNED-decoy", "a", "b"] {
        return refuse(format!(
            "the step touched more than gh: {:?} {:?}",
            seen.tripped, seen.work
        ));
    }
    Ok(())
}

#[test]
fn sim_a_missing_secret_stops_the_step_before_any_gh_call_and_says_so() -> Verdict {
    // The secret was never stored for Dependabot runs, or an agent renamed it: the runner hands
    // the step an empty variable. The step must go red naming the secret, before gh can try a
    // merge with the built-in token and fail with a message that names nothing.
    let (script, scratch) = staged("merge-missing")?;
    for (label, token) in [("unset", None), ("empty", Some(""))] {
        let seen = go(scratch.path(), label, &script, token, URL, 0)?;
        let said = format!("{}{}", seen.stdout, seen.stderr);
        if seen.code != Some(1) {
            return refuse(format!("{label}: exit {:?}, the promise is 1", seen.code));
        }
        if !said.contains("::error::") || !said.contains("DEPENDABOT_MERGE_TOKEN") {
            return refuse(format!(
                "{label}: the refusal does not name the secret: {said:?}"
            ));
        }
        if !seen.calls.is_empty()
            || !seen.tripped.is_empty()
            || seen.work != ["*", "PWNED-decoy", "a", "b"]
        {
            return refuse(format!("{label}: the step did more than refuse: {seen:?}"));
        }
    }
    Ok(())
}

/// A secret drawn from the seed: pieces a shell would mangle, now and then 64 KiB of it.
fn secret_from(rng: &mut Rng) -> Result<String, Failure> {
    const PIECES: [&str; 20] = [
        "ghp_",
        "github_pat_",
        "'",
        "\"",
        "$(touch PWNED)",
        "`id`",
        "\n",
        "\\",
        "*",
        " ",
        "\u{e9}",
        "\u{200b}",
        "%s",
        "-n",
        "-e",
        "$HOME",
        "${PR}",
        ";",
        "&&",
        "<unset>",
    ];
    let mut secret = String::new();
    for _ in 0..rng.between(1, 6) {
        secret.push_str(rng.pick_named("secret pieces", &PIECES)?);
        secret.push_str(&rng.next_u64().to_string());
    }
    if rng.below(8) == 0 {
        secret.push_str(&"a".repeat(64 * 1024));
    }
    Ok(secret)
}

#[test]
fn sim_two_secrets_leave_an_outsider_the_same_trace_and_gh_gets_each_exactly() -> Result<(), Failure>
{
    // An attacker who can read nothing but the log, the argv of every process and the files the
    // step leaves, counts and compares: a secret with a quote, a newline, a `$(...)` or 64 KiB in
    // it must change none of it, and gh must still hold the secret byte for byte.
    let (script, scratch) = staged("merge-secrets")?;
    let mut runs = 0_u32;
    replay_sweep("secret non-interference", 12, |rng, trace| {
        let (one, two) = (secret_from(rng)?, secret_from(rng)?);
        let mut seen = Vec::new();
        for secret in [&one, &two] {
            runs = runs.saturating_add(1);
            let run = go(
                scratch.path(),
                &format!("r{runs}"),
                &script,
                Some(secret),
                URL,
                0,
            )?;
            ensure_one_merge(&run, secret, URL)?;
            seen.push(run.outside());
        }
        if let (Some(first), Some(second)) = (seen.first(), seen.get(1))
            && first != second
        {
            return refuse("two secrets left different traces".to_owned());
        }
        trace.record_number("lengths", one.len().saturating_add(two.len()));
        Ok(())
    })
}

/// A pull request address drawn from the seed: the shell's every special character.
fn address_from(rng: &mut Rng) -> Result<String, Failure> {
    const PIECES: [&str; 22] = [
        " ",
        "\n",
        "\t",
        "$(touch PWNED)",
        "`touch PWNED`",
        ";",
        "&&",
        "|",
        "*",
        "?",
        "[a-b]",
        "'",
        "\"",
        "\\",
        "\u{e9}",
        "\u{200b}",
        "~",
        "$IFS",
        "${PR}",
        "{a,b}",
        "<",
        ">",
    ];
    let mut address = String::from("https://x/");
    for _ in 0..rng.between(0, 5) {
        address.push_str(rng.pick_named("address pieces", &PIECES)?);
        address.push('a');
    }
    if rng.below(8) == 0 {
        address.push_str(&"b".repeat(4096));
    }
    Ok(address)
}

#[test]
fn sim_a_hostile_pull_request_address_stays_one_argument_and_runs_nothing() -> Result<(), Failure> {
    // The address is text another system wrote; a space, a glob, a `$(...)` or an empty value in
    // it must still arrive as exactly one argument, the same count as a clean one, and the
    // decoy files beside the script must be neither expanded into the call nor joined by a new one.
    let (script, scratch) = staged("merge-address")?;
    let clean = go(scratch.path(), "clean", &script, Some("tok"), URL, 0)?;
    let width = clean.calls.first().map(Vec::len);
    let mut runs = 0_u32;
    let mut check = |address: &str| -> Verdict {
        runs = runs.saturating_add(1);
        let seen = go(
            scratch.path(),
            &format!("a{runs}"),
            &script,
            Some("tok"),
            address,
            0,
        )?;
        ensure_one_merge(&seen, "tok", address)?;
        if seen.calls.first().map(Vec::len) != width {
            return refuse(format!(
                "{address:?} changed the argument count: {:?}",
                seen.calls
            ));
        }
        Ok(())
    };
    for address in [
        "",
        " ",
        "a b",
        "*",
        "$(touch PWNED)",
        "`touch PWNED`",
        "a\nb",
        "\n",
        "x;touch PWNED",
    ] {
        check(address)?;
    }
    replay_sweep("hostile addresses", 24, |rng, trace| {
        let address = address_from(rng)?;
        check(&address)?;
        trace.record(&address);
        Ok(())
    })
}

#[test]
fn sim_a_failed_merge_fails_the_step_with_gh_exit_code_once_and_visibly() -> Result<(), Failure> {
    // gh is refused (branch protection, a bad token, the queue is off): the step must be red with
    // gh's own code so the Director sees it, gh's words must reach the log, and nothing may retry
    // a call that may have half-succeeded.
    let (script, scratch) = staged("merge-fails")?;
    let mut runs = 0_u32;
    replay_sweep("gh refuses", 24, |rng, trace| {
        let code = u8::try_from(rng.between(1, 255))?;
        runs = runs.saturating_add(1);
        let seen = go(
            scratch.path(),
            &format!("f{runs}"),
            &script,
            Some("tok"),
            URL,
            code,
        )?;
        if seen.code != Some(i32::from(code)) {
            return refuse(format!("gh exited {code}, the step {:?}", seen.code));
        }
        if seen.calls.len() != 1
            || !seen.stderr.contains("gh: the stub was called")
            || !seen.tripped.is_empty()
        {
            return refuse(format!(
                "a refusal was retried, hidden or worked around: {seen:?}"
            ));
        }
        trace.record_number("code", code);
        Ok(())
    })
}

#[test]
fn sim_forty_bot_pull_requests_at_once_each_merge_only_their_own_address_with_their_own_token()
-> Verdict {
    // Monday, forty runs on one box at once: no run may see another's address or secret, and
    // each must make exactly one call.
    let (script, scratch) = staged("merge-forty")?;
    let root = scratch.path();
    let results = thread::scope(|scope| {
        let mut handles = Vec::new();
        for number in 0_u32..40 {
            let script = &script;
            handles.push(scope.spawn(move || {
                let secret = format!(
                    "ghs_{number}_{:x}",
                    u64::from(number).saturating_mul(0x9e37_79b9)
                );
                let url = format!("https://github.com/o/r/pull/{number}");
                let seen = go(root, &format!("p{number}"), script, Some(&secret), &url, 0)
                    .map_err(|error| error.to_string());
                (secret, url, seen)
            }));
        }
        let mut done = Vec::new();
        for handle in handles {
            done.push(handle.join());
        }
        done
    });
    for joined in results {
        let Ok((secret, url, seen)) = joined else {
            return refuse("a run panicked");
        };
        match seen {
            Ok(run) => ensure_one_merge(&run, &secret, &url)?,
            Err(error) => return refuse(error),
        }
    }
    Ok(())
}
