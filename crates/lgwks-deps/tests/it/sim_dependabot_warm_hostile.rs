//! The Dependabot warm workflow's inputs mangled, and the guards and names that join its files.
//!
//! Source: `.github/workflows/dependabot-warm.yml` (#1382). The only text that crosses from a
//! pull request into the two jobs is a dated nightly, checked by pattern. These simulations draw
//! mangled values from a seed (look-alike digits, invisible characters, shell syntax, log
//! commands, line breaks, a stray byte) and run them under several locales; and they evaluate
//! each job's `if:` and `group:` over events written for the story and pin the three-file chain
//! (ci.yml's name and run name, the trigger that names it) the retest depends on.

use crate::dependabot_rig::{
    FAILED, FILE, NIGHTLY, Rig, Seen, World, bot_pr, ci_run, committed, dated, expect, indent,
    owed_dispatch, plain_head, sha, toml,
};
use crate::gh_expr::{Ctx, Val, condition, interpolate, put};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// Fragments a hostile or merely clumsy value may carry: look-alike digits and letters, invisible
/// characters, shell syntax, a log command, a line break.
const FRAGMENTS: [&str; 24] = [
    "\u{200b}",
    "\u{a0}",
    "\u{ff12}",
    "\u{0662}",
    "\u{0430}",
    "\u{0131}",
    "\u{ff41}",
    "\r",
    "\t",
    " ",
    "\n",
    "$(touch PWNED)",
    "`touch PWNED`",
    ";",
    "\"",
    "'",
    "\\",
    "*",
    "-",
    "0",
    "a",
    "A",
    "\n::stop-commands::x",
    "\u{202e}",
];

/// The locales a runner's shell may have, the empty one being none.
const LOCALES: [&str; 4] = ["", "C.UTF-8", "en_US.UTF-8", "tr_TR.UTF-8"];

/// `base` with one thing done to it: a fragment put in, a character swapped or cut, the end cut.
fn mutate(rng: &mut Rng, base: &str) -> Result<String, Failure> {
    let chars: Vec<char> = base.chars().collect();
    let length = u32::try_from(chars.len())?;
    let at = usize::try_from(rng.below(length.saturating_add(1)))?;
    let fragment = *rng.pick_named("fragments", &FRAGMENTS)?;
    let head: String = chars.iter().take(at).collect();
    let rest: String = chars.iter().skip(at).collect();
    let after: String = chars.iter().skip(at.saturating_add(1)).collect();
    Ok(match rng.below(5) {
        0 => format!("{head}{fragment}{rest}"),
        1 => format!("{head}{fragment}{after}"),
        2 => format!("{head}{after}"),
        3 => head,
        _ => base.to_owned(),
    })
}

/// Fail if `seen` echoed a log command of an invalid value or the value itself, or left a file.
fn quiet_about(seen: &Seen, hostile: &str, valid: bool) -> Result<(), Failure> {
    let echoed = !valid
        && (seen.said.contains("::stop-commands::")
            || (hostile.len() > 8 && seen.said.contains(hostile)));
    if echoed || !seen.clean() {
        return refuse(format!(
            "{hostile:?} reached the log or the shell: {seen:?}"
        ));
    }
    Ok(())
}

#[test]
fn sim_mangled_values_cross_only_as_a_dated_nightly_in_every_locale() -> Result<(), Failure> {
    // Story: a pasted nightly with a zero-width space, a fullwidth or Arabic-Indic digit, a
    // Cyrillic a, a dotless i, a CR, a quote or a command substitution in a toml value, a head
    // commit or a run title, under the locale of whichever runner it lands on: it dispatches or
    // reruns exactly when the value is plain ASCII and dated, and otherwise touches nothing,
    // prints nothing of itself and leaves no file.
    replay_sweep("warm_mangled", 12, |rng: &mut Rng, trace: &mut Trace| {
        let (head, bait) = (sha(0xa), sha(0xb));
        let lang = *rng.pick_named("locales", &LOCALES)?;
        let env: Vec<(&str, &str)> = if lang.is_empty() {
            vec![]
        } else {
            vec![("LC_ALL", lang)]
        };
        let value = mutate(rng, NIGHTLY)?;
        let mut text = toml(&value);
        if rng.coin() {
            let mut stray = vec![0xff_u8, b'\n'];
            stray.append(&mut text);
            text = stray;
        }
        let world = World {
            runs: vec![ci_run(11, &bait, FAILED)],
            prs: vec![bot_pr(7, &bait)],
            tomls: vec![(head.clone(), text), (bait.clone(), toml(NIGHTLY))],
            ..World::default()
        };
        let rig = Rig::new("mangled", &world)?;
        let seen = rig.warm(&head, &env)?;
        let valid = dated(&value);
        let owed: Vec<String> = if valid {
            vec![owed_dispatch(&value)]
        } else {
            vec![]
        };
        let story = format!("toml value {value:?} owes {owed:?}");
        expect(
            seen.code == Some(0) && rig.dispatched()? == owed,
            &story,
            &seen,
        )?;
        quiet_about(&seen, &value, valid)?;
        trace.record_number("toml", owed.len());
        let odd_head = mutate(rng, &head)?;
        let seen = rig.warm(&odd_head, &env)?;
        let plain = plain_head(&odd_head);
        let answered = if plain {
            !seen.calls.is_empty()
        } else {
            seen.code == Some(1) && seen.calls.is_empty()
        };
        expect(answered, &format!("head {odd_head:?} plain {plain}"), &seen)?;
        quiet_about(&seen, &odd_head, plain)?;
        trace.record_number("head", usize::from(plain));
        let title = mutate(rng, &format!("warm {NIGHTLY}"))?;
        let seen = rig.retest(&title, &env)?;
        let named = title.strip_prefix("warm ").filter(|rest| dated(rest));
        let reran = rig.reruns()?;
        let answered = match named {
            Some(channel) => {
                seen.code == Some(0)
                    && !seen.calls.is_empty()
                    && reran.len() == usize::from(channel == NIGHTLY)
            }
            None => seen.code == Some(0) && seen.calls.is_empty() && reran.is_empty(),
        };
        expect(answered, &format!("title {title:?} names {named:?}"), &seen)?;
        quiet_about(&seen, &title, named.is_some())?;
        trace.record_number("title", reran.len());
        Ok(())
    })
}

#[test]
fn sim_a_toolchain_file_of_noise_is_read_once_and_gives_one_answer() -> Result<(), Failure> {
    // Story: a toolchain file that is two megabytes of one line, then the real channel line; and
    // another that repeats the channel line twenty thousand times (a merge gone wrong): the first
    // dispatches once, the second names no single nightly and dispatches nothing.
    let head = sha(0xa);
    let mut big = vec![b'x'; 2_000_000];
    big.push(b'\n');
    big.extend_from_slice(&toml(NIGHTLY));
    let repeated = format!("channel = \"{NIGHTLY}\"\n")
        .repeat(20_000)
        .into_bytes();
    for (text, owed) in [(big, vec![owed_dispatch(NIGHTLY)]), (repeated, vec![])] {
        let world = World {
            tomls: vec![(head.clone(), text)],
            ..World::default()
        };
        let rig = Rig::new("noise", &world)?;
        let seen = rig.warm(&head, &[])?;
        let ok = seen.code == Some(0) && rig.dispatched()? == owed && seen.read_at().len() == 1;
        expect(ok, "one read, one answer", &seen)?;
    }
    Ok(())
}

/// The value of `key` under `job` (the top level when `job` is empty); a folded scalar is joined.
fn field_of(text: &str, job: &str, key: &str) -> Result<String, Failure> {
    let rows: Vec<&str> = text.lines().collect();
    let start = if job.is_empty() {
        0
    } else {
        let heading = format!("  {job}:");
        rows.iter()
            .position(|row| *row == heading)
            .ok_or("no such job")?
    };
    let own = if job.is_empty() { 2 } else { 4 };
    let marker = format!("{key}:");
    for (at, row) in rows.iter().enumerate().skip(start) {
        if indent(row) != own || !row.trim_start().starts_with(&marker) {
            continue;
        }
        let value = row.trim_start().trim_start_matches(&marker).trim();
        if !value.starts_with('>') {
            return Ok(value.to_owned());
        }
        let folded: Vec<&str> = rows
            .iter()
            .skip(at.saturating_add(1))
            .take_while(|next| indent(next) > own)
            .map(|next| next.trim())
            .collect();
        return Ok(folded.join(" "));
    }
    refuse(format!("{FILE}: no {key} under {job:?}"))
}

/// A workflow event's context for a story.
fn event(pairs: &[(&str, &str)]) -> Ctx {
    let mut ctx = Ctx::new();
    for pair in pairs {
        put(&mut ctx, pair.0, pair.1);
    }
    ctx
}

/// A pull request event by `author`, acted by `actor`.
fn pull_request(author: &str, actor: &str) -> Ctx {
    event(&[
        ("github.event_name", "pull_request"),
        ("github.event.pull_request.user.login", author),
        ("github.actor", actor),
    ])
}

/// A finished run of `kind` started by `by`, ended `conclusion`, titled `title`.
fn finished(kind: &str, by: &str, conclusion: &str, title: &str) -> Ctx {
    event(&[
        ("github.event_name", kind),
        ("github.event.workflow_run.event", by),
        ("github.event.workflow_run.conclusion", conclusion),
        ("github.event.workflow_run.display_title", title),
    ])
}

/// Fail unless `guard` over each context gives its expectation.
fn guard_holds(job: &str, guard: &str, cases: &[(Ctx, bool)]) -> Result<(), Failure> {
    for case in cases {
        if condition(guard, &case.0)? != case.1 {
            return refuse(format!(
                "{job}'s guard `{guard}` over {:?} must give {}",
                case.0, case.1
            ));
        }
    }
    Ok(())
}

#[test]
fn sim_the_guards_hold_over_the_events_a_stranger_can_send() -> Result<(), Failure> {
    // Story: a stranger's pull request, a human's rerun, a commit message, a push run, a
    // cancelled warm run, a pull request run titled like a warm and a merge-queue run arrive at
    // the two jobs' guards; only the bot's own pull request asks, and only a dispatched warm run
    // titled for a nightly that ended in success or failure reruns anything.
    let text = committed(FILE)?;
    let bot = "dependabot[bot]";
    let green = "warm nightly-2026-12-19";
    let warm_cases = [
        (pull_request(bot, bot), true),
        (pull_request(bot, "mallory"), false),
        (pull_request("mallory", bot), false),
        (pull_request("mallory", "mallory"), false),
        (pull_request("dependabot[bot]x", bot), false),
        (pull_request(" dependabot[bot]", bot), false),
        (
            finished("workflow_run", "workflow_dispatch", "success", green),
            false,
        ),
        (
            event(&[("github.event_name", "push"), ("github.actor", bot)]),
            false,
        ),
        (
            event(&[
                ("github.event_name", "pull_request_target"),
                ("github.event.pull_request.user.login", bot),
                ("github.actor", bot),
            ]),
            false,
        ),
    ];
    guard_holds("warm", &field_of(&text, "warm", "if")?, &warm_cases)?;
    let retest_cases = [
        (
            finished("workflow_run", "workflow_dispatch", "success", green),
            true,
        ),
        (
            finished("workflow_run", "pull_request", "success", green),
            false,
        ),
        (finished("workflow_run", "push", "success", green), false),
        (
            finished("workflow_run", "merge_group", "success", green),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "failure", green),
            true,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "timed_out", green),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "skipped", green),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "cancelled", green),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "", green),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "success", "ci"),
            false,
        ),
        (
            finished("workflow_run", "workflow_dispatch", "success", ""),
            false,
        ),
        (
            finished(
                "workflow_run",
                "workflow_dispatch",
                "success",
                " warm nightly-2026-12-19",
            ),
            false,
        ),
        (
            finished(
                "workflow_run",
                "workflow_dispatch",
                "success",
                "Bump rust-toolchain",
            ),
            false,
        ),
        (
            finished("pull_request", "workflow_dispatch", "success", green),
            false,
        ),
    ];
    guard_holds("retest", &field_of(&text, "retest", "if")?, &retest_cases)
}

#[test]
fn sim_events_that_must_not_cancel_each_other_never_share_a_group() -> Result<(), Failure> {
    // Story: two bump pull requests for two nightlies, and two warm runs that finish together,
    // are four events in flight at once with cancel-in-progress on; each needs its own group.
    let text = committed(FILE)?;
    let group = field_of(&text, "", "group")?;
    let mut groups = Vec::new();
    for (number, id) in [
        (Some(7_i64), None),
        (Some(8), None),
        (None, Some(555_i64)),
        (None, Some(556)),
    ] {
        let mut ctx = Ctx::new();
        if let Some(value) = number {
            ctx.insert(
                "github.event.pull_request.number".to_owned(),
                Val::Num(value),
            );
        }
        if let Some(value) = id {
            ctx.insert("github.event.workflow_run.id".to_owned(), Val::Num(value));
        }
        groups.push(interpolate(&group, &ctx)?);
    }
    let mut unique = groups.clone();
    unique.sort();
    unique.dedup();
    if unique.len() != 4 {
        return refuse(format!(
            "events that must not cancel each other share a group: {groups:?}"
        ));
    }
    Ok(())
}

#[test]
fn sim_a_rename_in_ci_yml_cannot_silently_cut_the_chain() -> Result<(), Failure> {
    // Story: someone renames the CI workflow, rewords its run name or the dispatch input; the
    // warm run still starts, but the held check never finds it and the retest never fires, and
    // every other check in the tree stays green.
    let text = committed(FILE)?;
    let ci = committed(".github/workflows/ci.yml")?;
    let first = ci.lines().next().ok_or("ci.yml is empty")?;
    let run_name =
        "run-name: ${{ inputs.toolchain && format('warm {0}', inputs.toolchain) || '' }}";
    let chain = [
        (
            first == "name: ci" && text.contains("    workflows: [ci]\n"),
            "the trigger names the CI workflow by its name",
        ),
        (
            ci.contains(run_name),
            "ci.yml titles a toolchain dispatch `warm <nightly>`",
        ),
        (
            ci.contains("      toolchain:\n"),
            "ci.yml's dispatch takes the `toolchain` input",
        ),
        (
            text.contains(
                "    types: [opened, reopened, synchronize]\n    paths: [rust-toolchain.toml]\n",
            ),
            "only a toolchain file change on a pull request asks",
        ),
        (
            text.contains("    types: [completed]\n    branches: [main]\n"),
            "only a finished run on main reruns",
        ),
        (
            text.matches("timeout-minutes: 5\n").count() == 2,
            "each job has the five-minute bound",
        ),
        (
            text.contains("  cancel-in-progress: true\n"),
            "a newer event for the same pull request or run replaces the older one",
        ),
        (
            text.contains("\npermissions: {}\n")
                && text.contains(
                    "    permissions:\n      actions: write\n      contents: read\n    steps:\n",
                )
                && text.contains("      contents: read\n      pull-requests: read\n    steps:\n"),
            "no token right beyond actions write, contents read and pull requests read",
        ),
        (
            text.contains("          HEAD: ${{ github.event.pull_request.head.sha }}\n")
                && text
                    .contains("          TITLE: ${{ github.event.workflow_run.display_title }}\n")
                && text
                    .matches("          GH_TOKEN: ${{ github.token }}\n")
                    .count()
                    == 2,
            "the head commit, the run title and the job's own token are all that enter",
        ),
        (
            !text.contains("set -x")
                && !text.contains("eval ")
                && !text.contains("continue-on-error"),
            "no trace, no eval, no swallowed failure",
        ),
    ];
    for entry in chain {
        if !entry.0 {
            return refuse(format!("{FILE} no longer keeps: {}", entry.1));
        }
    }
    Ok(())
}

/// The nightly a toolchain file's text names under the one rule the bump may rely on: exactly one
/// line that is `channel = "<dated nightly>"` and nothing else, split at line feeds only.
fn named_by(text: &str) -> Option<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if let Some(inner) = line
            .strip_prefix("channel = \"")
            .and_then(|rest| rest.strip_suffix('"'))
            && dated(inner)
        {
            found.push(inner.to_owned());
        }
    }
    if found.len() == 1 { found.pop() } else { None }
}

#[test]
fn sim_every_fragment_at_every_edge_of_each_value_is_refused() -> Result<(), Failure> {
    // Story: a pasted nightly with one invisible character, look-alike digit, quote, comment or
    // command on either side of it, on either side of the closing quote or the whole line, in a
    // toolchain file, a head commit or a run title: none of those is a dated nightly or a plain
    // head, so none dispatches, reads, lists or reruns, and none is echoed or leaves a file.
    let (head, bait) = (sha(0xa), sha(0xb));
    let mut files: Vec<String> = Vec::new();
    for fragment in FRAGMENTS {
        let line = format!("channel = \"{NIGHTLY}\"");
        files.push(format!("[toolchain]\nchannel = \"{fragment}{NIGHTLY}\"\n"));
        files.push(format!("[toolchain]\nchannel = \"{NIGHTLY}{fragment}\"\n"));
        files.push(format!("[toolchain]\n{line}{fragment}\n"));
        files.push(format!("[toolchain]\n{fragment}{line}\n"));
        files.push(format!("[toolchain]\n{line}\n{fragment}{line}\n"));
    }
    let mut world = World {
        runs: vec![ci_run(11, &bait, FAILED)],
        prs: vec![bot_pr(7, &bait)],
        tomls: vec![(bait.clone(), toml(NIGHTLY))],
        ..World::default()
    };
    let mut heads = Vec::new();
    for (index, text) in files.iter().enumerate() {
        let name = sha(u64::try_from(index)?.saturating_add(0x1000));
        world.tomls.push((name.clone(), text.clone().into_bytes()));
        heads.push(name);
    }
    let rig = Rig::new("edges", &world)?;
    let mut owed_any = false;
    for (name, text) in heads.iter().zip(files.iter()) {
        let seen = rig.warm(name, &[])?;
        let owed = named_by(text);
        owed_any |= owed.is_some();
        let said = if owed.is_some() {
            "ask"
        } else {
            "names no single dated nightly"
        };
        let ok =
            seen.code == Some(0) && seen.clean() && (said == "ask" || seen.said.contains(said));
        expect(ok, &format!("{text:?} owes {owed:?}"), &seen)?;
        quiet_about(&seen, text, owed.is_some())?;
    }
    if rig.dispatched()?.len() != usize::from(owed_any) {
        return refuse(format!("dispatches: {:?}", rig.dispatched()?));
    }
    let upper = sha(0xabc).to_uppercase();
    let mut odd_heads = vec![upper];
    for fragment in FRAGMENTS {
        odd_heads.push(format!("{fragment}{head}"));
        odd_heads.push(format!("{head}{fragment}"));
    }
    for odd in &odd_heads {
        let seen = rig.warm(odd, &[])?;
        expect(
            seen.code == Some(1) && seen.calls.is_empty(),
            &format!("head {odd:?}"),
            &seen,
        )?;
        quiet_about(&seen, odd, false)?;
    }
    for fragment in FRAGMENTS {
        let titles = [
            format!("warm {NIGHTLY}{fragment}"),
            format!("{fragment}warm {NIGHTLY}"),
            format!("warm {fragment}{NIGHTLY}"),
        ];
        for title in &titles {
            let seen = rig.retest(title, &[])?;
            let ok = seen.code == Some(0) && seen.calls.is_empty() && rig.reruns()?.is_empty();
            expect(ok, &format!("title {title:?}"), &seen)?;
            quiet_about(&seen, title, false)?;
        }
    }
    Ok(())
}
