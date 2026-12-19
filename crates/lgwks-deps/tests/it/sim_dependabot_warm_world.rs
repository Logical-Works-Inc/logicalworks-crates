//! The Dependabot warm workflow against a repository that answers like GitHub does.
//!
//! Source: `.github/workflows/dependabot-warm.yml` (#1382). `sim_dependabot_warm` runs the two
//! scripts against a `gh` that returns canned answers, so the `--jq` filters, the `--limit`s, the
//! `--event`, `--branch`, `--workflow`, `--commit`, `--author` and `--state` selectors and the
//! Accept header never run. Here the `gh` is a repository model kept in files
//! (`support/dependabot_fake_gh.rs`), the real `jq` runs the scripts' own filters, a dispatch
//! creates a queued run and a rerun turns a finished run into a running one. Oracles come from
//! the world, never from the scripts' text.

use crate::dependabot_rig::{
    CANCELLED, FAILED, NIGHTLY, Pr, QUEUED, RETEST_VERBS, RUNNING, Rig, Run, SKIPPED, SUCCESS,
    TIMED_OUT, WARM_VERBS, World, bot_pr, ci_run, dispatch_run, expect, only_verbs, owed_dispatch,
    sha, toml,
};
use crate::replay::{Failure, refuse};

#[test]
fn sim_a_pull_request_titled_like_a_warm_run_cannot_hold_the_warm_back() -> Result<(), Failure> {
    // Story: anyone can title a pull request "warm nightly-2026-12-19" (its CI run is listed under
    // that title), a commit message can start the same way, a feature branch can dispatch it and
    // another workflow can carry it; none of those is the warm run on main, so none may hold the
    // bump's warm back, while a real warm that is queued, running or green must.
    let title = format!("warm {NIGHTLY}");
    let head = sha(0xa);
    let decoys = vec![
        Run {
            title: title.clone(),
            ..ci_run(1, &sha(0xb), SUCCESS)
        },
        Run {
            event: "push",
            branch: "main".to_owned(),
            title: title.clone(),
            ..ci_run(2, &sha(0xc), SUCCESS)
        },
        Run {
            branch: "feature".to_owned(),
            ..dispatch_run(3, &title, SUCCESS)
        },
        Run {
            workflow: "cache-budget.yml",
            ..dispatch_run(4, &title, RUNNING)
        },
        dispatch_run(5, "warm nightly-2026-12-20", RUNNING),
        dispatch_run(6, &format!("{title} "), SUCCESS),
        dispatch_run(7, &title.to_uppercase(), SUCCESS),
        dispatch_run(8, &title, FAILED),
        dispatch_run(9, &title, CANCELLED),
        dispatch_run(10, &title, TIMED_OUT),
        dispatch_run(11, &title, SKIPPED),
        dispatch_run(12, &title, ("completed", "startup_failure")),
    ];
    let world = World {
        runs: decoys.clone(),
        tomls: vec![(head.clone(), toml(NIGHTLY))],
        ..World::default()
    };
    let rig = Rig::new("warm-decoys", &world)?;
    let seen = rig.warm(&head, &[])?;
    expect(
        seen.code == Some(0) && rig.dispatched()? == [owed_dispatch(NIGHTLY)],
        "no decoy and no failed warm holds a bump back, one dispatch is owed",
        &seen,
    )?;
    only_verbs(&seen, &WARM_VERBS, "warm reads and dispatches only")?;
    let held_states = [
        QUEUED,
        RUNNING,
        ("waiting", ""),
        ("pending", ""),
        ("requested", ""),
        SUCCESS,
    ];
    for held in held_states {
        let mut runs = decoys.clone();
        runs.insert(4, dispatch_run(40, &title, held));
        let rig = Rig::new(
            "warm-held",
            &World {
                runs,
                ..world.clone()
            },
        )?;
        let seen = rig.warm(&head, &[])?;
        expect(
            seen.code == Some(0)
                && rig.dispatched()?.is_empty()
                && seen.said.contains("already running or done"),
            &format!("a warm run that is {held:?} on main holds the bump back"),
            &seen,
        )?;
    }
    Ok(())
}

#[test]
fn sim_a_warm_run_at_the_hundredth_place_still_holds_the_bump_back() -> Result<(), Failure> {
    // Story: ninety-nine other dispatches of ci.yml on main (a busy week of manual runs) sit above
    // the green warm run of the bump's nightly; the listing must reach the hundredth, or every
    // bump event warms the same nightly again.
    let head = sha(0xa);
    let mut runs: Vec<Run> = (100..199)
        .map(|id| dispatch_run(id, "ci", SUCCESS))
        .collect();
    runs.push(dispatch_run(7, &format!("warm {NIGHTLY}"), SUCCESS));
    let world = World {
        runs,
        tomls: vec![(head.clone(), toml(NIGHTLY))],
        ..World::default()
    };
    let rig = Rig::new("warm-deep", &world)?;
    let seen = rig.warm(&head, &[])?;
    expect(
        seen.code == Some(0) && rig.dispatched()?.is_empty(),
        "the 100th run is still looked at",
        &seen,
    )
}

#[test]
fn sim_forty_retries_of_one_event_dispatch_and_rerun_once() -> Result<(), Failure> {
    // Story: an agent retries every step forty times in a row; the repository's own state (a
    // queued warm run, a rerunning run) must stop the second and the fortieth, and a warm that
    // succeeds again after the rerun failed again earns exactly one more rerun.
    let (head, other) = (sha(0xa), sha(0xb));
    let world = World {
        runs: vec![ci_run(11, &head, FAILED), ci_run(21, &other, SUCCESS)],
        prs: vec![bot_pr(7, &head), bot_pr(8, &other)],
        tomls: vec![
            (head.clone(), toml(NIGHTLY)),
            (other.clone(), toml(NIGHTLY)),
        ],
        ..World::default()
    };
    let rig = Rig::new("storm", &world)?;
    for round in 0..40_u32 {
        let seen = rig.warm(&head, &[])?;
        expect(
            seen.code == Some(0),
            &format!("warm round {round} passes"),
            &seen,
        )?;
    }
    if rig.dispatched()? != [owed_dispatch(NIGHTLY)] {
        return refuse(format!(
            "forty bump events dispatched {:?}",
            rig.dispatched()?
        ));
    }
    rig.finish_dispatches()?;
    let title = format!("warm {NIGHTLY}");
    for round in 0..40_u32 {
        let seen = rig.retest(&title, &[])?;
        expect(
            seen.code == Some(0),
            &format!("retest round {round} passes"),
            &seen,
        )?;
        only_verbs(&seen, &RETEST_VERBS, "retest reads and reruns only")?;
    }
    if rig.reruns()? != ["11 failed"] {
        return refuse(format!("forty retests reran {:?}", rig.reruns()?));
    }
    rig.settle(11, FAILED)?;
    let again = rig.retest(&title, &[])?;
    expect(
        again.code == Some(0) && rig.reruns()? == ["11 failed", "11 failed"],
        "the same warm run, finished again, reruns the red run one more time",
        &again,
    )?;
    if rig.listing()?
        != [
            "9000 completed success",
            "11 in_progress ",
            "21 completed success",
        ]
    {
        return refuse(format!("the runs ended as {:?}", rig.listing()?));
    }
    Ok(())
}

/// The twelve pull requests of the journey: who, whose, in what state, on which nightly, with what runs.
fn journey() -> World {
    let mut world = World::default();
    let (bot, open) = ("dependabot", "OPEN");
    let target = &mut world;
    add(
        target,
        (20, 0xa, bot, open, NIGHTLY),
        vec![ci_run(11, &sha(0xa), FAILED)],
    );
    let green_then_red = vec![
        ci_run(21, &sha(0xb), SUCCESS),
        ci_run(20, &sha(0xb), FAILED),
    ];
    add(target, (19, 0xb, bot, open, NIGHTLY), green_then_red);
    add(
        target,
        (18, 0xc, bot, open, "nightly-2026-12-14"),
        vec![ci_run(31, &sha(0xc), FAILED)],
    );
    add(
        target,
        (17, 0xd, "mallory", open, NIGHTLY),
        vec![ci_run(41, &sha(0xd), FAILED)],
    );
    add(
        target,
        (16, 0xe, bot, "CLOSED", NIGHTLY),
        vec![ci_run(51, &sha(0xe), FAILED)],
    );
    let push_newer = vec![
        Run {
            event: "push",
            ..ci_run(62, &sha(0xf), FAILED)
        },
        ci_run(61, &sha(0xf), CANCELLED),
    ];
    add(target, (15, 0xf, bot, open, NIGHTLY), push_newer);
    let other_newer = vec![
        Run {
            workflow: "cache-budget.yml",
            ..ci_run(71, &sha(0x10), FAILED)
        },
        ci_run(70, &sha(0x10), RUNNING),
    ];
    add(target, (14, 0x10, bot, open, NIGHTLY), other_newer);
    add(
        target,
        (13, 0x11, bot, open, NIGHTLY),
        vec![ci_run(81, &sha(0x11), TIMED_OUT)],
    );
    add(target, (12, 0x12, bot, open, NIGHTLY), vec![]);
    add(
        target,
        (11, 0x13, bot, "MERGED", NIGHTLY),
        vec![ci_run(91, &sha(0x13), FAILED)],
    );
    add(
        target,
        (10, 0x14, bot, open, NIGHTLY),
        vec![ci_run(95, &sha(0x14), QUEUED)],
    );
    add(
        target,
        (9, 0x15, bot, open, NIGHTLY),
        vec![ci_run(96, &sha(0x15), SKIPPED)],
    );
    world
}

/// A pull request of `spec` (number, head, author, state, channel) with the runs `mine` added.
fn add(world: &mut World, spec: (u64, u64, &'static str, &'static str, &str), mine: Vec<Run>) {
    let (number, head, author, state, channel) = spec;
    world.prs.push(Pr {
        number,
        head: sha(head),
        author,
        state,
    });
    world.tomls.push((sha(head), toml(channel)));
    world.runs.extend(mine);
}

#[test]
fn sim_a_finished_warm_run_reruns_exactly_the_failed_bumps_that_wait_for_it() -> Result<(), Failure>
{
    // Story: a cold bump failed on the 5-minute limit; the warm run succeeds; a person, a closed
    // pull request, a cargo bump, a pull request whose newest run is green, a failed push run and
    // another workflow's failure are all in the repository too, and only the open bot pull
    // requests that name the warmed nightly and whose newest pull request CI run ended red may
    // run again, each once, and nothing else changes state.
    let rig = Rig::new("journey", &journey())?;
    let before = rig.listing()?;
    let seen = rig.retest(&format!("warm {NIGHTLY}"), &[])?;
    expect(
        seen.code == Some(0) && rig.reruns()? == ["11 failed", "61 failed", "81 failed"],
        "runs 11, 61 and 81 run their failed jobs again, in the pull requests' order, and no other",
        &seen,
    )?;
    only_verbs(&seen, &RETEST_VERBS, "retest reads and reruns only")?;
    let after = rig.listing()?;
    let moved: Vec<(&String, &String)> = before
        .iter()
        .zip(after.iter())
        .filter(|pair| pair.0 != pair.1)
        .collect();
    let owed = [
        "11 completed failure",
        "61 completed cancelled",
        "81 completed timed_out",
    ];
    let only_owed = moved
        .iter()
        .all(|pair| owed.contains(&pair.0.as_str()) && pair.1.ends_with("in_progress "));
    if before.len() != after.len() || moved.len() != 3 || !only_owed {
        return refuse(format!(
            "only the three red runs may change state: {moved:?}"
        ));
    }
    if seen.after("run list", "--commit").len() != 8
        || seen.after("pr list", "--author") != ["app/dependabot"]
    {
        return refuse(format!("the listing selectors changed: {seen:?}"));
    }
    Ok(())
}

#[test]
fn sim_a_hundred_open_bumps_all_get_looked_at_and_the_last_still_reruns() -> Result<(), Failure> {
    // Story: a week of Dependabot's pull requests piled up: a hundred open, ninety-seven on the
    // old nightly and three (the newest, the middle and the oldest) on the warmed one with red
    // runs. Each of the three must run again and every pull request is read exactly once.
    let mut world = World::default();
    for index in 0..100_u64 {
        let number = 300_u64.saturating_sub(index);
        let head = sha(index.saturating_add(0x1000));
        let mine = matches!(index, 0 | 50 | 99);
        world.prs.push(bot_pr(number, &head));
        world.tomls.push((
            head.clone(),
            toml(if mine { NIGHTLY } else { "nightly-2026-12-14" }),
        ));
        if mine {
            world
                .runs
                .push(ci_run(index.saturating_add(1), &head, FAILED));
        }
    }
    let rig = Rig::new("hundred", &world)?;
    let seen = rig.retest(&format!("warm {NIGHTLY}"), &[])?;
    let mut heads = seen.read_at();
    let reads = heads.len();
    heads.sort();
    heads.dedup();
    expect(
        seen.code == Some(0)
            && rig.reruns()? == ["1 failed", "51 failed", "100 failed"]
            && heads.len() == 100
            && reads == 100,
        "all hundred are read once and the three red runs run again",
        &seen,
    )
}

#[test]
fn sim_the_token_is_not_an_observable() -> Result<(), Failure> {
    // Story: an attacker who cannot read GH_TOKEN reads the log and counts the calls: two tokens
    // through the same two steps must leave the same exit code, text and calls, and neither token
    // may appear in an argument, a line of output or a file the run wrote.
    let head = sha(0xa);
    let world = World {
        runs: vec![ci_run(11, &head, FAILED)],
        prs: vec![bot_pr(7, &head)],
        tomls: vec![(head.clone(), toml(NIGHTLY))],
        ..World::default()
    };
    let tokens = ["first-test-credential", "second-test-credential"];
    let mut traces = Vec::new();
    for token in tokens {
        let rig = Rig::new("token", &world)?;
        let warm = rig.warm(&head, &[("GH_TOKEN", token)])?;
        let retest = rig.retest(&format!("warm {NIGHTLY}"), &[("GH_TOKEN", token)])?;
        for seen in [&warm, &retest] {
            let argv = seen.calls.concat().join(" ");
            if seen.said.contains(token) || argv.contains(token) || !seen.clean() {
                return refuse(format!("the token leaked: {seen:?}"));
            }
        }
        for name in ["reruns", "dispatched"] {
            if rig.lines(name)?.concat().contains(token) {
                return refuse(format!("the token reached the state file {name}"));
            }
        }
        let first = (warm.code, warm.said, warm.calls);
        traces.push((
            first,
            retest.code,
            retest.said,
            retest.calls,
            rig.reruns()?,
            rig.dispatched()?,
        ));
    }
    if traces.first() != traces.get(1) {
        return refuse(format!("two tokens left different traces: {traces:?}"));
    }
    Ok(())
}
