//! Drawn repositories for the Dependabot warm workflow, judged by a model written from the story.
//!
//! Source: `.github/workflows/dependabot-warm.yml` (#1382). Each seed draws a repository (open,
//! closed and merged pull requests by the bot and by a stranger, toolchain files of several
//! nightlies or none, runs of several workflows, events and states, a refused listing, a refused
//! rerun) and runs the two scripts against it with the real `jq` behind a stateful `gh`. The
//! oracle is a few lines of Rust over the drawn world, never the scripts' own cases.

use crate::dependabot_rig::{
    CANCELLED, FAILED, NIGHTLIES, Pr, RETEST_VERBS, Rig, Run, STATES, WARM_VERBS, World, ci_run,
    dispatch_run, expect, only_verbs, owed_dispatch, sha, toml,
};
use crate::replay::{Failure, replay_sweep};
use crate::sim::{Rng, Trace};

/// One drawn pull request and everything the oracle needs to know about it.
#[derive(Debug)]
struct Drawn {
    /// Its number.
    number: u64,
    /// Its head commit.
    head: String,
    /// Who opened it.
    author: &'static str,
    /// OPEN, CLOSED or MERGED.
    state: &'static str,
    /// The nightly its toolchain file names, or none when the file is missing.
    channel: Option<usize>,
    /// The runs listed for its head, newest first.
    runs: Vec<Run>,
    /// Whether listing its runs is refused.
    list_refused: bool,
    /// The runs whose rerun is refused.
    refused_reruns: Vec<u64>,
}

/// What the story owes after the retest of one nightly.
#[derive(Debug, Default)]
struct Owed {
    /// The reruns, as the fake records them.
    reruns: Vec<String>,
    /// How many pull requests end in an error.
    failed: usize,
    /// The commits whose toolchain file is read, in order.
    read: Vec<String>,
    /// The commits whose runs are listed, in order.
    listed: Vec<String>,
}

/// The pull requests of a seed.
fn draw_prs(rng: &mut Rng) -> Result<Vec<Drawn>, Failure> {
    let count = rng.between(3, 16);
    let mut next_run = 1_u64;
    let mut out = Vec::new();
    for index in 0..count {
        let number = 500_u64.saturating_sub(u64::from(index));
        let head = sha(u64::from(index).saturating_add(0x100));
        let channel = if rng.chance(100) {
            None
        } else {
            Some(match rng.below(5) {
                0 => 1,
                1 => 2,
                _ => 0,
            })
        };
        let mut runs = Vec::new();
        let mut refused_reruns = Vec::new();
        for _ in 0..rng.below(4) {
            let state = *rng.pick_named("states", &STATES)?;
            let mut run = ci_run(next_run, &head, state);
            if rng.chance(200) {
                run.event = "push";
            }
            if rng.chance(150) {
                run.workflow = "cache-budget.yml";
            }
            if rng.chance(100) {
                refused_reruns.push(next_run);
            }
            next_run = next_run.saturating_add(1);
            runs.push(run);
        }
        out.push(Drawn {
            number,
            head,
            author: if rng.chance(150) {
                "mallory"
            } else {
                "dependabot"
            },
            state: match rng.below(10) {
                0 => "CLOSED",
                1 => "MERGED",
                _ => "OPEN",
            },
            channel,
            runs,
            list_refused: rng.chance(80),
            refused_reruns,
        });
    }
    Ok(out)
}

/// The repository a draw describes.
fn world_of(drawn: &[Drawn]) -> Result<World, Failure> {
    let mut world = World::default();
    for pr in drawn {
        world.prs.push(Pr {
            number: pr.number,
            head: pr.head.clone(),
            author: pr.author,
            state: pr.state,
        });
        if let Some(index) = pr.channel {
            let name = NIGHTLIES.get(index).ok_or("no such nightly")?;
            world.tomls.push((pr.head.clone(), toml(name)));
        }
        world.runs.extend(pr.runs.iter().cloned());
        if pr.list_refused {
            world
                .flags
                .push((format!("exit.list.{}", pr.head), "1".to_owned()));
        }
        for id in &pr.refused_reruns {
            world
                .flags
                .push((format!("rerun.fail.{id}"), "1".to_owned()));
        }
    }
    Ok(world)
}

/// What the story owes the retest of `want`: the open pull requests of the bot, in order, each
/// read once; those on `want` have their newest pull request run of ci.yml listed; a red one runs
/// again; every refusal is one counted error and never stops the rest.
fn model_retest(drawn: &[Drawn], want: &str) -> Owed {
    let mut owed = Owed::default();
    for pr in drawn
        .iter()
        .filter(|pr| pr.author == "dependabot" && pr.state == "OPEN")
    {
        owed.read.push(pr.head.clone());
        let Some(index) = pr.channel else {
            owed.failed = owed.failed.saturating_add(1);
            continue;
        };
        if NIGHTLIES.get(index) != Some(&want) {
            continue;
        }
        owed.listed.push(pr.head.clone());
        if pr.list_refused {
            owed.failed = owed.failed.saturating_add(1);
            continue;
        }
        let newest = pr
            .runs
            .iter()
            .find(|run| run.workflow == "ci.yml" && run.event == "pull_request");
        let Some(run) = newest else {
            continue;
        };
        let red = [FAILED, CANCELLED, ("completed", "timed_out")].contains(&run.state);
        if !red {
            continue;
        }
        if pr.refused_reruns.contains(&run.id) {
            owed.failed = owed.failed.saturating_add(1);
        } else {
            owed.reruns.push(format!("{} failed", run.id));
        }
    }
    owed
}

#[test]
fn sim_a_drawn_repository_gets_exactly_the_reruns_its_model_owes() -> Result<(), Failure> {
    // Story: a week of bump pull requests of every kind (a stranger's, a closed one, a missing
    // toolchain file, a refused listing, a refused rerun, a push run newer than the pull request
    // run, another workflow's run) and a warm run of one nightly finishes: exactly the model's
    // reruns happen, every open bot pull request is read once, one failure never hides the next
    // pull request, the exit code is the count of failures, and no other run changes state.
    replay_sweep("retest_model", 40, |rng: &mut Rng, trace: &mut Trace| {
        let drawn = draw_prs(rng)?;
        let want = *rng.pick_named("nightlies", &NIGHTLIES)?;
        let rig = Rig::new("model", &world_of(&drawn)?)?;
        let before = rig.listing()?;
        let seen = rig.retest(&format!("warm {want}"), &[])?;
        let owed = model_retest(&drawn, want);
        let story = format!("{want} over {drawn:?} owes {owed:?}");
        let errors = seen
            .said
            .lines()
            .filter(|line| line.starts_with("::error::pull request "))
            .count();
        let code = if owed.failed == 0 { 0 } else { 1 };
        let moved = before
            .iter()
            .zip(rig.listing()?.iter())
            .filter(|pair| pair.0 != pair.1)
            .count();
        let exact = seen.code == Some(code)
            && rig.reruns()? == owed.reruns
            && seen.read_at() == owed.read
            && seen.after("run list", "--commit") == owed.listed
            && errors == owed.failed
            && moved == owed.reruns.len();
        expect(exact, &story, &seen)?;
        only_verbs(&seen, &RETEST_VERBS, "retest reads and reruns only")?;
        trace.record_number("reruns", owed.reruns.len());
        trace.record_number("failed", owed.failed);
        Ok(())
    })
}

#[test]
fn sim_a_drawn_bump_asks_exactly_when_the_model_says_and_for_nothing_else() -> Result<(), Failure> {
    // Story: bump events land on repositories whose run lists hold the warm run of the nightly, of
    // another nightly, the same title with a trailing space, runs of other workflows, events and
    // branches, in every state, whose toolchain file is missing or names no dated nightly, or
    // whose listing is refused: a dispatch happens exactly when the nightly is dated and no queued,
    // running or green warm run of it is on main; a failure of the read or the listing dispatches
    // nothing; and the same event again never dispatches a second time.
    replay_sweep("warm_model", 60, |rng: &mut Rng, trace: &mut Trace| {
        let head = sha(0xa);
        let want = *rng.pick_named("nightlies", &NIGHTLIES)?;
        let own_title = format!("warm {want}");
        let titles = [
            own_title.clone(),
            "ci".to_owned(),
            format!("warm {want} "),
            "warm nightly-2025-01-01".to_owned(),
        ];
        let mut runs = Vec::new();
        for index in 0..rng.between(0, 14) {
            let title = rng.pick_named("titles", &titles)?;
            let state = *rng.pick_named("states", &STATES)?;
            let mut run = dispatch_run(u64::from(index).saturating_add(100), title, state);
            if rng.chance(200) {
                run.branch = "feature".to_owned();
            }
            if rng.chance(100) {
                run.event = "push";
            }
            if rng.chance(100) {
                run.workflow = "cache-budget.yml";
            }
            runs.push(run);
        }
        let held = runs.iter().any(|run| {
            run.workflow == "ci.yml"
                && run.event == "workflow_dispatch"
                && run.branch == "main"
                && run.title == own_title
                && (run.state.0 != "completed" || run.state.1 == "success")
        });
        let kind = rng.below(10);
        let text = match kind {
            0 => None,
            1 => Some(b"[toolchain]\nchannel = 'nightly-2026-12-19'\n".to_vec()),
            _ => Some(toml(want)),
        };
        let refused = rng.chance(100);
        let mut world = World {
            runs,
            ..World::default()
        };
        if let Some(bytes) = text {
            world.tomls.push((head.clone(), bytes));
        }
        if refused {
            world.flags.push(("exit.list".to_owned(), "1".to_owned()));
        }
        let rig = Rig::new("warm-model", &world)?;
        let seen = rig.warm(&head, &[])?;
        let story = format!("kind {kind} refused {refused} held {held} want {want}");
        let exact = match kind {
            0 => seen.code != Some(0) && seen.verbs() == ["api"] && rig.dispatched()?.is_empty(),
            1 => seen.code == Some(0) && seen.verbs() == ["api"] && rig.dispatched()?.is_empty(),
            _ if refused => {
                seen.code != Some(0)
                    && seen.verbs() == ["api", "run list"]
                    && rig.dispatched()?.is_empty()
            }
            _ if held => {
                seen.code == Some(0)
                    && seen.verbs() == ["api", "run list"]
                    && rig.dispatched()?.is_empty()
                    && seen.said.contains("already running or done")
            }
            _ => {
                seen.code == Some(0)
                    && seen.verbs() == ["api", "run list", "workflow run"]
                    && rig.dispatched()? == [owed_dispatch(want)]
            }
        };
        expect(exact, &story, &seen)?;
        only_verbs(&seen, &WARM_VERBS, "warm reads and dispatches only")?;
        let again = rig.warm(&head, &[])?;
        let calls = rig.dispatched()?.len();
        expect(
            calls <= 1,
            &format!("{story}: the same event again dispatched {calls} times"),
            &again,
        )?;
        trace.record_number("kind", kind);
        trace.record_number("dispatched", calls);
        Ok(())
    })
}

#[test]
fn sim_a_pull_request_with_a_mangled_head_is_warned_about_and_never_read() -> Result<(), Failure> {
    // Story: a listing hands the retest a head commit that is upper case, one digit short or long,
    // a branch name, empty, a command substitution or an option: each earns one warning and no
    // read, no run listing and no rerun, and the good pull request listed after them all still
    // runs its red run again and the step passes.
    let good = sha(0xa);
    let short: String = sha(0xc).chars().skip(1).collect();
    let odd = [
        sha(0xb).to_uppercase(),
        short,
        format!("{}0", sha(0xd)),
        "main".to_owned(),
        String::new(),
        "$(touch PWNED)".to_owned(),
        "--repo=other/repo".to_owned(),
    ];
    let mut world = World::default();
    for (index, head) in odd.iter().enumerate() {
        let number = 100_u64.saturating_add(u64::try_from(index)?);
        world.prs.push(Pr {
            number,
            head: head.clone(),
            author: "dependabot",
            state: "OPEN",
        });
    }
    world.prs.push(Pr {
        number: 7,
        head: good.clone(),
        author: "dependabot",
        state: "OPEN",
    });
    world.tomls.push((good.clone(), toml(NIGHTLIES[0])));
    world.runs.push(ci_run(11, &good, FAILED));
    let rig = Rig::new("mangled-heads", &world)?;
    let seen = rig.retest(&format!("warm {}", NIGHTLIES[0]), &[])?;
    let warnings = seen
        .said
        .lines()
        .filter(|line| line.starts_with("::warning::"))
        .count();
    expect(
        seen.code == Some(0)
            && rig.reruns()? == ["11 failed"]
            && seen.read_at() == [good.clone()]
            && seen.after("run list", "--commit") == [good]
            && warnings == odd.len(),
        "every mangled head is warned about once and never reaches a call",
        &seen,
    )?;
    only_verbs(&seen, &RETEST_VERBS, "retest reads and reruns only")
}
