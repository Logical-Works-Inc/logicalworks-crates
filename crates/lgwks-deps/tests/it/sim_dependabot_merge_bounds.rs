//! The Dependabot merge workflow's group, triggers and time bound, and the dependency hold
//! the auto-merge leans on.
//!
//! Source: the workflow queues every green bot pull request with no human, so what it may
//! cancel, what may wake it, how long it may hold a runner, and the one `ignore:` between
//! the lock and a rustls the Director has not admitted are each a promise to somebody who
//! never reads the file. The group and the keys are read by indentation and evaluated over
//! events written for the story; `sim_dependabot_merge` holds who reaches the token.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::gh_expr::{Ctx, Val, interpolate, put};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim_dependabot_merge::{BOT, Decoy, FILE, committed, pull_request_event, swapped};
use crate::workflow_text::{
    self, Verdict, children, code, flow_list, indent, items, job_field, jobs_of, rows_of, unquote,
};

/// The update bot's configuration.
const BOT_FILE: &str = ".github/dependabot.yml";

/// The top-level concurrency group of a workflow, and whether it cancels.
fn concurrency_of(text: &str) -> Option<(String, bool)> {
    let rows = rows_of(text);
    let at = rows
        .iter()
        .position(|row| code(row).trim_end() == "concurrency:")?;
    let pairs = children(&rows, at, 0);
    let group = pairs.iter().find(|pair| pair.1 == "group")?.2.clone();
    let cancels = pairs
        .iter()
        .any(|pair| pair.1 == "cancel-in-progress" && pair.2 != "false");
    Some((group, cancels))
}

/// The workflow's `name:`.
fn workflow_name(text: &str) -> String {
    let named = text.lines().find_map(|row| row.strip_prefix("name:"));
    named.map(unquote).into_iter().collect()
}

/// One run of pull request `number`: the run's own identity differs every time.
fn run_of(number: i64, run: i64, name: &str, action: &str) -> Ctx {
    let mut ctx = pull_request_event(BOT, number, Decoy::Bare);
    put(&mut ctx, "github.workflow", name);
    put(&mut ctx, "github.event.action", action);
    put(&mut ctx, "github.ref", &format!("refs/pull/{number}/merge"));
    put(
        &mut ctx,
        "github.head_ref",
        &format!("dependabot/cargo/x-{number}"),
    );
    put(
        &mut ctx,
        "github.sha",
        &format!("{:040x}", run.saturating_mul(7919)),
    );
    ctx.insert("github.run_id".to_owned(), Val::Num(run));
    ctx
}

/// Forty distinct pull request numbers from the seed.
fn forty(rng: &mut crate::sim::Rng) -> Vec<i64> {
    let mut numbers: Vec<i64> = Vec::new();
    while numbers.len() < 40 {
        let number = i64::from(rng.between(1, 1_000_000));
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
    numbers
}

#[test]
fn sim_a_push_cancels_its_own_stale_run_and_no_other_pull_requests() -> Verdict {
    // Monday: the bot opens forty pull requests in one minute, then rebases half of them. A push
    // to 31 must find 31's old run (the group may not hold the sha or the run), must not find
    // 30's, and may not be the name another workflow uses for the same pull request.
    let text = committed()?;
    let Some((template, cancels)) = concurrency_of(&text) else {
        return refuse("the workflow has no concurrency group");
    };
    if !cancels {
        return refuse("a stale run is not cancelled, so a rebase queues a second enqueue");
    }
    let name = workflow_name(&text);
    let tree = workflow_text::committed()?;
    replay_sweep("forty at once", 64, |rng, trace| {
        let mut seen: BTreeMap<String, i64> = BTreeMap::new();
        for number in forty(rng) {
            let first = interpolate(&template, &run_of(number, 1, &name, "opened"))?;
            for action in ["synchronize", "reopened"] {
                let run = i64::from(rng.between(2, 9_000));
                let later = interpolate(&template, &run_of(number, run, &name, action))?;
                if later != first {
                    return refuse(format!(
                        "pull request {number}: group {first:?} then {later:?}: a stale run is never cancelled"
                    ));
                }
            }
            if let Some(other) = seen.insert(first.clone(), number) {
                return refuse(format!(
                    "pull requests {other} and {number} share group {first:?}"
                ));
            }
            for (file, other_text) in tree.iter().filter(|&(file, _)| file.as_str() != FILE) {
                let Some((other_template, _)) = concurrency_of(other_text) else {
                    continue;
                };
                let other_run = run_of(number, 1, &workflow_name(other_text), "opened");
                if let Ok(theirs) = interpolate(&other_template, &other_run)
                    && theirs == first
                {
                    return refuse(format!(
                        "{file} uses group {first:?} for pull request {number} too"
                    ));
                }
            }
        }
        trace.record_number("groups", seen.len());
        Ok(())
    })
}

/// The events a workflow wakes for, and the types its `pull_request` filters on.
fn triggers(text: &str) -> Result<(Vec<String>, Vec<String>), Failure> {
    let rows = rows_of(text);
    let Some(at) = rows.iter().position(|row| code(row).starts_with("on:")) else {
        return refuse("the workflow has no `on:`");
    };
    let events = children(&rows, at, 0);
    if events.is_empty() {
        return refuse("the `on:` is not a block of events this reader follows");
    }
    let mut types = Vec::new();
    if let Some(pull) = events.iter().find(|pair| pair.1 == "pull_request")
        && let Some(listed) = children(&rows, pull.0, 2)
            .into_iter()
            .find(|pair| pair.1 == "types")
    {
        types = match flow_list(&listed.2) {
            Some(found) => found,
            None => items(&rows, listed.0, 4)
                .into_iter()
                .map(|item| item.1)
                .collect(),
        };
    }
    Ok((events.into_iter().map(|pair| pair.1).collect(), types))
}

#[test]
fn sim_the_workflow_wakes_for_pull_requests_and_for_nothing_else() -> Verdict {
    // A person adds workflow_dispatch "to retry from the UI", an agent switches to
    // pull_request_target "so the secret reaches forks", another adds issue_comment so a
    // "/merge" comment works: each is a way for someone other than the bot's push to start it.
    let text = committed()?;
    let (events, types) = triggers(&text)?;
    if events != ["pull_request"] {
        return refuse(format!(
            "the workflow wakes for {events:?}, not for pull_request alone"
        ));
    }
    for needed in ["opened", "reopened", "synchronize"] {
        if !types.iter().any(|kind| kind == needed) {
            return refuse(format!(
                "pull_request types {types:?} miss `{needed}`: a rebase or a reopen is not enqueued"
            ));
        }
    }
    let head = "on:\n  pull_request:\n    types: [opened, reopened, synchronize]\n";
    for (story, extra) in [
        ("pull_request_target", "  pull_request_target:\n"),
        ("workflow_dispatch", "  workflow_dispatch:\n"),
        ("issue_comment", "  issue_comment:\n    types: [created]\n"),
        ("schedule", "  schedule:\n    - cron: '0 * * * *'\n"),
        ("workflow_run", "  workflow_run:\n    workflows: [ci]\n"),
    ] {
        let (found, _) = triggers(&format!("{head}{extra}jobs:\n"))?;
        if found == ["pull_request"] {
            return refuse(format!("the reader did not see {story}: {found:?}"));
        }
    }
    let fewer = swapped(
        &text,
        "[opened, reopened, synchronize]",
        "[opened, reopened]",
    )?;
    if triggers(&fewer)?.1.iter().any(|kind| kind == "synchronize") {
        return refuse("the reader did not see a missing type");
    }
    Ok(())
}

#[test]
fn sim_a_hung_gh_cannot_hold_a_runner_for_six_hours() -> Verdict {
    // The upstream accepts the connection and never answers: with no timeout the job holds a
    // runner for the platform's six-hour default, once per pull request, on a public repository.
    let text = committed()?;
    let rows = rows_of(&text);
    let jobs = jobs_of(&rows);
    if jobs.is_empty() {
        return refuse("the workflow has no job");
    }
    for job in jobs {
        let Some((_, limit)) = job_field(&rows, &job, "timeout-minutes") else {
            return refuse(format!("job `{}` has no timeout-minutes", job.name));
        };
        let minutes: u32 = limit.parse()?;
        if !(1..=10).contains(&minutes) {
            return refuse(format!(
                "job `{}` may run {minutes} minutes; one gh call needs seconds",
                job.name
            ));
        }
        let Some((_, runner)) = job_field(&rows, &job, "runs-on") else {
            return refuse(format!("job `{}` names no runner", job.name));
        };
        if !runner.starts_with("ubuntu-") {
            return refuse(format!(
                "job `{}` runs on `{runner}`: the merge token belongs on a hosted Linux runner",
                job.name
            ));
        }
    }
    let unbounded = swapped(&text, "    timeout-minutes: 5\n", "")?;
    let rows = rows_of(&unbounded);
    if jobs_of(&rows)
        .iter()
        .any(|job| job_field(&rows, job, "timeout-minutes").is_some())
    {
        return refuse("the reader cannot see a missing timeout");
    }
    Ok(())
}

/// `1.2.3` as numbers.
fn release(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    let major = parts.next()??;
    let minor = parts.next()??;
    let patch = parts.next()??;
    Some((major, minor, patch))
}

/// A `rustls` hold the bot reads: the row, the ecosystem and directory it sits under, its range.
type Hold = (usize, String, String, String);

/// The rustls holds in the bot's file, how many rows name rustls under an `ignore:`, and the
/// directory of every cargo entry.
fn holds_of(bot: &str) -> (usize, Vec<Hold>, Vec<String>) {
    let (mut ecosystem, mut directory) = (String::new(), String::new());
    let (mut ignoring, mut dependency) = (false, String::new());
    let (mut mentions, mut held, mut cargo) = (0_usize, Vec::new(), Vec::new());
    for (at, row) in bot.lines().enumerate() {
        let body = code(row).trim_start().trim_start_matches("- ");
        let Some((key, value)) = body.split_once(':') else {
            continue;
        };
        let value = unquote(value);
        match (indent(row), key) {
            (2, "package-ecosystem") => {
                (ecosystem, directory, ignoring) = (value, String::new(), false);
            }
            (4, "directory") => {
                if ecosystem == "cargo" {
                    cargo.push(value.clone());
                }
                directory = value;
            }
            (4, other) => ignoring = other == "ignore",
            (6, "dependency-name") if ignoring => {
                mentions = mentions.saturating_add(usize::from(value == "rustls"));
                dependency = value;
            }
            (8, "versions") if ignoring && dependency == "rustls" => {
                for floor in flow_list(&value).into_iter().flatten() {
                    held.push((at, ecosystem.clone(), directory.clone(), floor));
                }
            }
            _ => {}
        }
    }
    (mentions, held, cargo)
}

/// The rustls releases a lockfile holds.
fn rustls_in(lock: &str) -> Vec<(u64, u64, u64)> {
    let lines: Vec<&str> = lock.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter(|&(_, line)| *line == "name = \"rustls\"")
        .filter_map(|(at, _)| lines.get(at.saturating_add(1)))
        .filter_map(|next| next.strip_prefix("version = \"")?.strip_suffix('"'))
        .filter_map(release)
        .collect()
}

/// Why the rustls hold does not do what it says, given the bot's file and the lockfile each
/// entry's directory holds (`None` where there is none).
fn hold_problems(bot: &str, lock_of: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let (mentions, held, cargo) = holds_of(bot);
    let mut out = Vec::new();
    if mentions != held.len() || held.is_empty() {
        out.push(format!(
            "{mentions} rustls ignore(s) the bot reads, {} with a version range",
            held.len()
        ));
    }
    for dir in &cargo {
        let locks_rustls = lock_of(dir).is_some_and(|lock| !rustls_in(&lock).is_empty());
        if locks_rustls && !held.iter().any(|hold| hold.1 == "cargo" && hold.2 == *dir) {
            out.push(format!(
                "the cargo entry `{dir}` locks rustls and holds nothing"
            ));
        }
    }
    for (at, eco, dir, floor) in held {
        let line = at.saturating_add(1);
        let lock = match lock_of(&dir) {
            Some(lock) if eco == "cargo" => lock,
            Some(_) | None => {
                out.push(format!(
                    "[bot:{line}] the hold sits under `{eco}` of `{dir}`, which reads no Cargo.lock"
                ));
                continue;
            }
        };
        let locked = rustls_in(&lock);
        let Some(wanted) = floor.strip_prefix(">=").and_then(release) else {
            out.push(format!("[bot:{line}] `{floor}` is not a `>=` floor"));
            continue;
        };
        if locked.is_empty() || locked.iter().any(|version| *version >= wanted) {
            out.push(format!("[bot:{line}] the lock holds {locked:?}, not strictly below {wanted:?}: the hold protects nothing"));
        }
    }
    out
}

#[test]
fn sim_the_rustls_hold_sits_in_the_entry_that_reads_it_and_the_lock_is_below_it() -> Verdict {
    // The merge workflow lands every green bot pull request, so the one thing between the lock
    // and a ring-deprecating rustls is an `ignore:` the bot has to read: indented a level too
    // shallow it is dead text, under another ecosystem it is read by nobody, and a lock already
    // past the floor says the hold protects nothing.
    let tree = workflow_text::committed()?;
    let Some(bot) = tree.get(BOT_FILE) else {
        return refuse(format!("{BOT_FILE} is not in the committed tree"));
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let lock_of = |dir: &str| {
        fs::read_to_string(root.join(dir.trim_start_matches('/')).join("Cargo.lock")).ok()
    };
    let clean = hold_problems(bot, &lock_of);
    if !clean.is_empty() {
        return refuse(format!("the committed hold fails: {clean:?}"));
    }
    for (story, broken) in [
        (
            "the ignore slid out of its entry",
            swapped(bot, "    ignore:\n", "  ignore:\n")?,
        ),
        (
            "the hold moved under an entry with no lockfile",
            swapped(bot, "directory: \"/\"\n", "directory: \"/no-such-root\"\n")?,
        ),
        (
            "the floor sank below the lock",
            swapped(bot, ">=0.23.48", ">=0.23.40")?,
        ),
        (
            "the floor became a caret",
            swapped(bot, ">=0.23.48", "^0.23.48")?,
        ),
    ] {
        if hold_problems(&broken, &lock_of).is_empty() {
            return refuse(format!("{story}: nothing was refused"));
        }
    }
    Ok(())
}
