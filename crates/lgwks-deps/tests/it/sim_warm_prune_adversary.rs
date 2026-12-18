//! The cache pruner that guards a warm set, over the stories the first families did not
//! tell (#1365, #1371).
//!
//! Source: the risk review of #1371 and its recorded lessons. Requirement proved: the
//! pruner, run step for step against a fake `gh`, never trades a warm set for the budget,
//! never deletes on a read it could not make, agrees with a plain-words model of "who is
//! deleted" over drawn histories, behaves the same run twice and run by many copies at
//! once, goes on past an entry GitHub already evicted, and depends neither on what `gh`
//! does with stdin nor on what a run title carries. The oracles are written in words, in
//! `support/prune_world.rs`, and never read back from the workflow.

use std::error::Error;
use std::fs;

use crate::prune_world::{
    Dispatch, MAIN, OLD, PIN, PULL, Seen, World, at, base, cache, deletes, draw_world, exec, ids,
    latest, lay, look, model, prune, push, scratch, toolchain_text, warm_pushes,
};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::warm_world::read;

type TestResult = Result<(), Box<dyn Error>>;

/// The finding's story, kept as one place: a push lands before the bump, so the old set
/// (1), the stale one (3) and the pull request's (4) go, and the warm set (2) stays.
fn held_and_pruned(seen: &Seen, label: &str) {
    let said = &seen.said;
    assert!(seen.ok, "{label}: the pruner failed: {said}");
    assert_eq!(seen.gone, ids(&[1, 3, 4]), "{label}: {said}");
    assert!(
        said.contains(&format!("keeping the {PIN} warm set")),
        "{label}: it never says it keeps the warm set: {said}"
    );
}

/// A store with one push of its own and no warm run, for the stories of the loops.
fn quiet() -> World {
    let mut world = base(0);
    world.dispatches.clear();
    world.ci = vec![push(at(11, 0), "b")];
    world.logical = world.ci.clone();
    world.toolchain.insert("b".to_owned(), toolchain_text(OLD));
    world.lock.insert("b".to_owned(), "lock-1".to_owned());
    world
}

/// `base(1)` with a newer dispatch `id` titled `title`, in front of the warm run, that no
/// job installed.
fn with_newer(id: u32, title: &str) -> World {
    let mut world = base(1);
    let warm = std::mem::take(&mut world.dispatches);
    world.dispatches.push(Dispatch {
        id,
        at: at(11, 30),
        sha: "a".to_owned(),
        title: title.to_owned(),
        end: "failure",
        pinned: false,
        jobs: true,
    });
    world.dispatches.extend(warm);
    world
}

#[test]
fn sim_a_store_over_budget_sheds_main_layers_and_never_the_warm_layer() -> TestResult {
    // The story: a warm run saved its set at 11:00, a push at 12:00 saved main's, and the
    // store holds both toolchains' layers a layer past the budget. The pruner sheds
    // workspace layers oldest first, and the warm layer is the oldest by construction, so
    // the bump queues cold and 222 s of the all-targets row are compiled again.
    let mut world = base(1);
    world.caches = vec![
        cache(1, "v0-ws-test-Linux-hOLD-a", MAIN, at(10, 5)),
        cache(2, "v0-ws-test-Linux-hWARM-a", MAIN, at(11, 5)),
        cache(3, "k3", MAIN, at(9, 0)),
        cache(4, "k4", PULL, at(11, 30)),
        cache(5, "v0-ws-test-Linux-hOLD-b", MAIN, at(12, 5)),
        cache(6, "deps-hOLD", MAIN, at(12, 5)),
        cache(7, "deps-hWARM", MAIN, at(11, 5)),
    ];
    // After the prune 2, 5, 6 and 7 are left: 4000 bytes.
    world.budget = 3500;
    let seen = prune("shed-warm", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "a held warm set is not a red run: {said}");
    assert!(
        !seen.gone.contains(&2) && !seen.gone.contains(&7),
        "the warm set was traded for the budget; deleted {:?}: {said}",
        seen.gone
    );
    assert!(
        seen.gone.is_superset(&ids(&[1, 3, 4])),
        "what no run uses stays pruned: {:?}: {said}",
        seen.gone
    );
    Ok(())
}

/// What a read of `kind` looks like in the call log.
fn kind_path(kind: &str) -> &'static str {
    match kind {
        "push" => "event=push",
        "dispatch" => "event=workflow_dispatch",
        "jobs" => "/jobs",
        "toolchain" => "rust-toolchain.toml",
        "lock" => "Cargo.lock",
        _ => "logical_ci.yml",
    }
}

#[test]
fn sim_a_read_that_fails_deletes_nothing_the_warm_set_needs_and_a_retry_recovers() -> TestResult {
    // The story: GitHub answers 502 on one of the pruner's reads; an agent reads the red
    // run and retries. Nothing the warm set or main's current set needs goes on the failed
    // run, the red is visible, and the retry prunes exactly what a clean run would.
    for kind in ["push", "dispatch", "jobs", "toolchain", "lock", "logical"] {
        let mut world = base(1);
        world.fail = vec![kind];
        let root = scratch(&format!("fail-{kind}"))?;
        lay(&root, &world)?;
        let (ok, said) = exec(&root, "first", world.budget)?;
        let seen = look(&root, ok, said)?;
        let said = &seen.said;
        assert!(
            seen.calls.iter().any(|call| call.contains(kind_path(kind))),
            "{kind}: the read was never made, so nothing was tested: {:?}",
            seen.calls
        );
        assert!(
            !seen.gone.contains(&2) && !seen.gone.contains(&5),
            "{kind}: a set a run uses was deleted after a failed read: {:?}: {said}",
            seen.gone
        );
        assert!(
            !seen.ok || said.contains("keeping the"),
            "{kind}: a failed read passed as green with no hold: {said}"
        );
        fs::remove_file(root.join(format!("fail-{kind}")))?;
        let (ok, said) = exec(&root, "second", world.budget)?;
        let again = look(&root, ok, said)?;
        held_and_pruned(&again, &format!("{kind} retry"));
    }
    Ok(())
}

#[test]
fn sim_a_warm_set_outlives_exactly_the_configured_pushes() -> TestResult {
    // The story: an agent merges one push at a time and watches the cache; the warm set
    // is there after one push fewer than the limit and gone at the limit.
    let limit = warm_pushes()?;
    assert!(
        (1..=10).contains(&limit),
        "the hold is a small count: {limit}"
    );
    for after in 1..=u32::try_from(limit)?.saturating_add(2) {
        let held = usize::try_from(after)? < limit;
        let seen = prune(&format!("count-{after}"), &base(after))?;
        let said = &seen.said;
        let mut want = ids(&[1, 3, 4]);
        if !held {
            want.insert(2);
            if after >= 2 {
                // The latest push is past 12:05, so main's first push's set is no longer used.
                want.insert(5);
            }
        }
        assert!(seen.ok, "{after} pushes: {said}");
        assert_eq!(seen.gone, want, "{after} pushes: {said}");
        assert_eq!(
            said.contains(&format!("keeping the {PIN} warm set")),
            held,
            "{after} pushes: {said}"
        );
    }
    Ok(())
}

#[test]
fn sim_a_run_twice_or_by_eight_copies_prunes_what_one_run_prunes() -> TestResult {
    // The story: an agent retries a half-finished prune, then runs eight copies in
    // parallel. Every copy ends green; a delete GitHub already answers 404 is a warning,
    // not an abort; the store ends where one run leaves it; the warm set is never touched.
    let world = base(1);
    let root = scratch("twice")?;
    lay(&root, &world)?;
    let (ok, said) = exec(&root, "one", world.budget)?;
    let first = look(&root, ok, said)?;
    held_and_pruned(&first, "first run");
    let before = first.calls.len();
    let (ok, said) = exec(&root, "two", world.budget)?;
    let second = look(&root, ok, said)?;
    let said = &second.said;
    assert!(second.ok, "the second run failed: {said}");
    assert_eq!(
        second.gone,
        ids(&[1, 3, 4]),
        "the second run changed the store: {said}"
    );
    assert!(
        deletes(second.calls.iter().skip(before)).is_empty(),
        "the second run deleted what was already gone: {:?}",
        second.calls
    );
    assert!(
        said.contains(&format!("keeping the {PIN} warm set")),
        "the second run forgot the warm set: {said}"
    );

    let root = scratch("copies")?;
    lay(&root, &world)?;
    let copies: Vec<Result<(bool, String), String>> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for copy in 0..8 {
            let root = &root;
            let budget = world.budget;
            handles.push(scope.spawn(move || {
                exec(root, &format!("copy{copy}"), budget).map_err(|error| error.to_string())
            }));
        }
        let mut done = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(result) => done.push(result),
                Err(_) => done.push(Err("a copy panicked".to_owned())),
            }
        }
        done
    });
    let seen = look(&root, true, String::new())?;
    for (copy, done) in copies.iter().enumerate() {
        let (ok, said) = match done.as_ref() {
            Ok(pair) => (pair.0, &pair.1),
            Err(error) => return refuse(format!("copy {copy}: {error}")),
        };
        assert!(ok, "copy {copy} failed: {said}");
        assert!(
            said.contains(&format!("keeping the {PIN} warm set")),
            "copy {copy} forgot the warm set: {said}"
        );
    }
    assert_eq!(
        seen.gone,
        ids(&[1, 3, 4]),
        "the copies left a different store"
    );
    for id in [2, 5] {
        assert!(
            !deletes(&seen.calls).contains(&id),
            "a copy asked to delete {id}, a set a run uses: {:?}",
            seen.calls
        );
    }
    Ok(())
}

#[test]
fn sim_an_entry_github_already_evicted_does_not_stop_the_prune_or_the_count() -> TestResult {
    // The story: between the pruner's list and its delete, GitHub evicts entry 1 (the
    // delete answers 404) and refuses to delete entry 3; the loop goes on to entry 4,
    // says which two did not go, and the budget it reports counts what really remains.
    let mut world = quiet();
    world.evict = vec![1];
    world.refuse = vec![3];
    world.budget = 2500;
    let seen = prune("evicted", &world)?;
    let said = &seen.said;
    assert_eq!(
        deletes(&seen.calls),
        vec![1, 3, 4],
        "the loop stopped at a refused delete: {:?}: {said}",
        seen.calls
    );
    assert_eq!(seen.gone, ids(&[1, 4]), "{said}");
    assert!(
        said.contains("k1 on refs/heads/main was not deleted")
            && said.contains("k3 on refs/heads/main was not deleted"),
        "a delete that did not happen is not said: {said}"
    );
    assert!(
        !seen.ok
            && said
                .contains("::error::the current set holds 3000 bytes, past the 2500-byte budget"),
        "the budget is over by what remains, and the run says so: {said}"
    );
    Ok(())
}

#[test]
fn sim_a_layer_that_will_not_delete_does_not_stop_the_shed() -> TestResult {
    // The story: three layers over a budget one delete would meet; GitHub refuses the
    // oldest; the next must go, and the third must stay.
    let mut world = quiet();
    world.caches = vec![
        cache(1, "v0-ws-x-Linux-h1-s", MAIN, at(12, 1)),
        cache(2, "v0-ws-y-Linux-h2-s", MAIN, at(12, 2)),
        cache(3, "v0-ws-z-Linux-h3-s", MAIN, at(12, 3)),
    ];
    world.refuse = vec![1];
    world.budget = 2500;
    let seen = prune("shed-refused", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert_eq!(deletes(&seen.calls), vec![1, 2], "{said}");
    assert_eq!(seen.gone, ids(&[2]), "{said}");
    assert!(
        said.contains("deleted the workspace layer v0-ws-y-Linux-h2-s"),
        "{said}"
    );
    Ok(())
}

#[test]
fn sim_a_gh_that_drains_stdin_leaves_the_decisions_as_they_were() -> TestResult {
    // The story: an agent's `gh` is a wrapper that reads whatever stdin it is handed (a
    // retry shim, a tee). The pruner feeds its loops through stdin and calls `gh` inside
    // them, so the first call eats the rest of the list: the newest dispatch is unpinned,
    // the older is the warm that holds, and three entries are to go. The decisions must
    // match the ones a quiet `gh` gets.
    let world = with_newer(2, "warm nightly-2026-12-13");
    let mut chatty = world.clone();
    chatty.chatty = true;
    let want = prune("stdin-quiet", &world)?;
    held_and_pruned(&want, "a quiet gh");
    let got = prune("stdin-chatty", &chatty)?;
    let said = &got.said;
    assert_eq!(got.ok, want.ok, "{said}");
    assert_eq!(
        got.gone, want.gone,
        "a gh that reads stdin changed what is deleted: {said}"
    );
    assert_eq!(
        said.contains("keeping the"),
        want.said.contains("keeping the"),
        "{said}"
    );
    Ok(())
}

#[test]
fn sim_a_dispatch_title_with_a_newline_cannot_red_the_pruner() -> TestResult {
    // The story: someone with write access dispatches ci.yml through the API with a
    // toolchain input that has a newline in it. The run is refused at its first step, but
    // its title `warm nightly-...` plus a line is listed as two lines, and the second is
    // read as a run id; the jobs read of that id fails and the pruner stays red for as
    // long as the run is among the newest twenty, while the store passes its cap. The
    // warm run behind it still holds.
    let world = with_newer(9, "warm nightly-2026-13-01\nnightly-x");
    let seen = prune("newline", &world)?;
    assert!(
        seen.calls
            .iter()
            .all(|call| !call.contains("runs/nightly-x")),
        "a run id was read out of a title: {:?}",
        seen.calls
    );
    held_and_pruned(&seen, "a title with a newline");
    Ok(())
}

#[test]
fn sim_the_title_ci_yml_names_a_warm_run_is_one_the_pruner_holds() -> TestResult {
    // The story: someone renames the run, or the pruner's pattern, and the two files stop
    // agreeing; no test notices until a bump queues cold. The title is read from ci.yml's
    // `run-name` for a real nightly and handed to the pruner as a dispatch.
    let text = read(".github/workflows/ci.yml")?;
    let Some(line) = text.lines().find(|line| line.starts_with("run-name:")) else {
        return refuse("ci.yml has no run-name");
    };
    let Some((_, after)) = line.split_once("format('") else {
        return refuse(format!("the run-name does not format a title: {line}"));
    };
    let Some((format, _)) = after.split_once('\'') else {
        return refuse(format!("the run-name's format has no end: {line}"));
    };
    let title = format.replace("{0}", PIN);
    let mut world = base(1);
    if let Some(warm) = world.dispatches.first_mut() {
        warm.title.clone_from(&title);
    }
    let seen = prune("run-name", &world)?;
    held_and_pruned(&seen, &format!("the title `{title}`"));
    Ok(())
}

#[test]
fn sim_the_pruner_deletes_what_the_words_say_over_drawn_histories() -> Result<(), Failure> {
    // The story: any history the repository can have (reds, cancels, several warms of
    // several nightlies, moved lockfiles, two workflows on two commits, entries touched at
    // the very second a run began) deletes exactly the entries no current run uses and
    // holds exactly the warm set a bump still needs.
    let limit = warm_pushes()?;
    replay_sweep(
        "sim_the_pruner_deletes_what_the_words_say",
        24,
        |rng, trace| {
            let world = draw_world(rng)?;
            let (gone, ok, held) = model(&world, limit);
            let seen = prune("model", &world)?;
            trace.record(&format!("{:?} {} {held}", seen.gone, seen.ok));
            let said = &seen.said;
            if seen.gone != gone {
                return refuse(format!(
                    "deleted {:?}, wanted {gone:?}: {world:?}: {said}",
                    seen.gone
                ));
            }
            if seen.ok != ok {
                return refuse(format!(
                    "green was {}, wanted {ok}: {world:?}: {said}",
                    seen.ok
                ));
            }
            let kept = said.contains("keeping the");
            if latest(&world).is_some() && kept != held {
                return refuse(format!("keeping {kept}, wanted {held}: {world:?}: {said}"));
            }
            Ok(())
        },
    )
}

#[test]
fn sim_the_drawn_histories_reach_a_held_warm_and_a_red_run() -> Result<(), Failure> {
    // The story: a model family whose seeds never draw a hold, or never a red run, checks
    // nothing; the same seeds must reach both ends or the family is blind.
    let limit = warm_pushes()?;
    let (mut held, mut red, mut kept) = (0u32, 0u32, 0u32);
    for seed in 1..=24 {
        let world = draw_world(&mut Rng::new(seed))?;
        let (gone, ok, was_held) = model(&world, limit);
        held = held.saturating_add(u32::from(was_held));
        red = red.saturating_add(u32::from(!ok));
        let keeps = world
            .caches
            .iter()
            .any(|cache| cache.git_ref == MAIN && !gone.contains(&cache.id));
        kept = kept.saturating_add(u32::from(keeps));
    }
    assert!(held >= 2, "only {held} of 24 seeds hold a warm set");
    assert!(red >= 1, "only {red} of 24 seeds end red");
    assert!(kept >= 4, "only {kept} of 24 seeds keep a main entry");
    Ok(())
}

#[test]
fn sim_a_push_that_moved_the_lockfile_or_carried_the_nightly_retires_the_warm_hold() -> TestResult {
    // The story: after the warm, a dependency bump lands, and later another push lands
    // with the nightly itself. The warm set's keys name a lockfile or a toolchain no
    // restore will ever ask for again, so keeping it only crowds the store.
    let mut moved = base(1);
    moved.lock.insert("s1".to_owned(), "lock-2".to_owned());
    let seen = prune("lock-moved", &moved)?;
    let said = &seen.said;
    assert!(seen.ok, "a retired hold is not a red run: {said}");
    assert_eq!(seen.gone, ids(&[1, 2, 3, 4]), "{said}");
    assert!(!said.contains("warm set"), "no hold is claimed: {said}");

    let mut carried = base(1);
    carried
        .toolchain
        .insert("s1".to_owned(), toolchain_text(PIN));
    let seen = prune("nightly-carried", &carried)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert_eq!(seen.gone, ids(&[1, 2, 3, 4]), "{said}");
    assert!(!said.contains("warm set"), "no hold is claimed: {said}");
    Ok(())
}

#[test]
fn sim_a_push_that_began_the_second_the_warm_began_does_not_age_the_hold() -> TestResult {
    // The story: the queue starts a push in the very second a warm is dispatched. It
    // began no later than the warm, so the warm set does not owe it a push of its life,
    // and the hold lasts as long as the configuration promises.
    let limit = u32::try_from(warm_pushes()?)?;
    let mut world = base(limit);
    // `s1` begins at 11:00, the second of the warm; the other `limit - 1` pushes follow it.
    for run in &mut world.ci {
        if run.sha == "s1" {
            run.at = at(11, 0);
        }
    }
    let seen = prune("same-second", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert_eq!(seen.gone, ids(&[1, 3, 4]), "{said}");
    assert!(
        said.contains(&format!("keeping the {PIN} warm set")),
        "the hold ended a push early: {said}"
    );
    Ok(())
}

#[test]
fn sim_an_entry_touched_the_second_the_cutoff_run_began_is_kept() -> TestResult {
    // The story: a restore lands in the very second a push begins, with a fraction GitHub
    // prints and the run's own stamp lacks. It was touched by the run, not before it; the
    // entry one second earlier was not.
    let mut world = quiet();
    let mut late = cache(1, "k1", MAIN, at(11, 0));
    late.accessed = at(11, 0);
    let mut early = cache(2, "k2", MAIN, at(11, 0).saturating_sub(1));
    early.accessed = at(11, 0).saturating_sub(1);
    world.caches = vec![late, early, cache(3, "k3", PULL, at(11, 0))];
    let seen = prune("cutoff-second", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert_eq!(seen.gone, ids(&[2, 3]), "{said}");
    Ok(())
}

#[test]
fn sim_a_dispatch_that_only_starts_with_warm_holds_nothing() -> TestResult {
    // The story: someone dispatches ci.yml by hand with a title that begins with the word
    // warm, a release warm-up rather than a nightly, and its jobs did pin a toolchain. It
    // is no toolchain warm, so the store keeps nothing for it.
    for title in [
        "warm up the runners",
        "warm release-2026-12-14",
        "Warm nightly-2026-12-14",
        " warm nightly-2026-12-14",
    ] {
        let mut world = base(1);
        for run in &mut world.dispatches {
            title.clone_into(&mut run.title);
        }
        let seen = prune("not-a-warm", &world)?;
        let said = &seen.said;
        assert!(seen.ok, "{title}: {said}");
        assert_eq!(seen.gone, ids(&[1, 2, 3, 4]), "{title}: {said}");
        assert!(
            !said.contains("warm set"),
            "{title}: a hold is claimed: {said}"
        );
    }
    Ok(())
}

#[test]
fn sim_a_store_exactly_at_its_budget_sheds_nothing() -> TestResult {
    // The story: the store lands on the byte of the budget. The cap is a cap, not a
    // target, so no workspace layer is deleted to be under it by one.
    let mut world = quiet();
    world.caches = vec![
        cache(1, "v0-ws-test-Linux-hA-a", MAIN, at(11, 5)),
        cache(2, "v0-ws-test-Linux-hB-a", MAIN, at(11, 6)),
        cache(3, "deps-h", MAIN, at(11, 7)),
    ];
    world.budget = 3000;
    let seen = prune("at-budget", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert!(
        seen.gone.is_empty(),
        "a store at its cap lost {:?}: {said}",
        seen.gone
    );
    Ok(())
}

#[test]
fn sim_a_layer_a_newer_commit_replaced_goes_but_its_neighbours_stay() -> TestResult {
    // The story: three commits land and each saves a workspace layer of one family; the
    // two older layers are still being restored by pull requests' cousins this minute, but
    // main's newest layer of the family replaced them. Another family's lone layer, and
    // two entries that merely share a prefix without being layers, are not replaced.
    let mut world = quiet();
    world.caches = vec![
        cache(1, "v0-ws-test-Linux-hX-c1", MAIN, at(11, 20)),
        cache(2, "v0-ws-test-Linux-hX-c2", MAIN, at(11, 21)),
        cache(3, "v0-ws-test-Linux-hX-c3", MAIN, at(11, 22)),
        cache(4, "v0-ws-test-Linux-hY-c1", MAIN, at(11, 23)),
        cache(5, "deps-hX-c1", MAIN, at(11, 24)),
        cache(6, "deps-hX-c2", MAIN, at(11, 25)),
    ];
    let seen = prune("replaced", &world)?;
    let said = &seen.said;
    assert!(seen.ok, "{said}");
    assert_eq!(seen.gone, ids(&[1, 2]), "{said}");
    Ok(())
}
