//! The swap that puts one dependency build in `target` and keeps the others apart.
//!
//! Source: run 51260749814, where two builds of one crate laid in one `target` failed with E0463,
//! and ADR 0127 point 4, which merged jobs over one runner and gave each build another job's
//! lanes need a folder of its own (`hosted-rust`'s `also-cache`, the `use-build` action).
//! Requirement proved, through the committed scripts under bash: a name that is no restored build
//! changes nothing; builds swapped in any order stay whole and keep their work; a runner killed
//! between two moves loses and nests nothing once the always() cleanup has run; a restored entry
//! with no `target` does not fail the job; and one name given twice does not nest a build in
//! itself.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::swap_world::{
    KEYS, Model, Tree, World, lay_build, locate, markers, snapshot, snapshot_or_empty, verify,
    whole, without_work,
};
use crate::ws_layer_world::action;

/// What each test returns.
type TestResult = Result<(), Failure>;

/// Seeds per sweep; each seed spawns one bash per swap.
const SEEDS: u64 = 40;

/// The seed of the builds' contents.
const SEED: u64 = 51_265_442;

/// Story: a matrix key comes out empty, or an agent invents a name that is a folder, a dot or a
/// slash; the swap must change nothing on disk, and a name no build answers to must not fail the
/// job.
#[test]
fn sim_a_name_that_is_no_build_leaves_every_build_where_it_was() -> TestResult {
    let plain = ["nonesuch", "own", "now", "a b", "*", "-x", "$HOME", "a;b"];
    let degenerate = ["", ".", "..", "/", "//", "./", "a/..", "own/../a/.."];
    let keys = plain
        .iter()
        .map(|key| (true, *key))
        .chain(degenerate.iter().map(|key| (false, *key)));
    let mut wrong: Vec<String> = Vec::new();
    for (plain_name, key) in keys {
        let world = World::new("nobuild")?;
        let mut rng = Rng::new(SEED);
        lay_build(&world.target(), "own", &mut rng)?;
        lay_build(&world.builds().join("a"), "a", &mut rng)?;
        let before = whole(&world)?;
        let ran = world.use_build(key, None)?;
        let after = whole(&world)?;
        if before != after {
            let lost = before
                .keys()
                .filter(|path| !after.contains_key(*path))
                .count();
            let target_gone = !after
                .keys()
                .any(|path| path.starts_with("checkout/target/"));
            wrong.push(format!(
                "{key:?} changed the disk: {lost} paths gone, target gone {target_gone}, exit ok {}",
                ran.ok
            ));
        }
        if plain_name && (!ran.ok || !ran.out.contains(key)) {
            wrong.push(format!(
                "{key:?} did not pass and name itself: {}",
                ran.out.trim()
            ));
        }
        world.finish()?;
    }
    assert!(
        wrong.is_empty(),
        "names that are no build changed things:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// Story: an agent asks for builds in any order, twice, for names it invented, between builds that
/// each did work; every build must stay whole and keep its work, as the model of the promise says.
#[test]
fn sim_swaps_in_any_order_keep_every_build_whole() -> TestResult {
    replay_sweep("build swap", SEEDS, |rng: &mut Rng, trace: &mut Trace| {
        let world = World::new("model")?;
        let count = usize::try_from(rng.between(1, 3))?;
        let mut names: Vec<String> = Vec::new();
        while names.len() < count {
            let key = (*rng.pick_named("keys", &KEYS)?).to_owned();
            if !names.contains(&key) {
                names.push(key);
            }
        }
        lay_build(&world.target(), "own", rng)?;
        for name in &names {
            lay_build(&world.builds().join(name), name, rng)?;
        }
        let mut model = Model::new(Some("own".to_owned()), names.iter().cloned().collect());
        let mut laid: BTreeMap<String, Tree> = BTreeMap::new();
        laid.insert("own".to_owned(), snapshot(&world.target())?);
        for name in &names {
            laid.insert(name.clone(), snapshot(&world.builds().join(name))?);
        }
        let mut choices = names.clone();
        choices.extend(["own".to_owned(), "ghost".to_owned()]);
        verify(&world, &model, "the start")?;
        for step in 0..rng.between(6, 14) {
            if rng.chance(300) {
                let file = format!("work-{step}");
                fs::write(world.target().join(&file), "work")?;
                model.compile(&[file]);
                trace.record_number("work", step);
            } else {
                let key = rng.pick_named("choices", &choices)?;
                let ran = world.use_build(key, None)?;
                if !ran.ok || !ran.out.contains(key.as_str()) {
                    return refuse(format!(
                        "use-build {key:?} failed or did not name it: {}",
                        ran.out
                    ));
                }
                model.swap_in(key);
                trace.record(key);
            }
            verify(&world, &model, &format!("step {step}"))?;
        }
        let ran = world.use_build("own", None)?;
        model.swap_in("own");
        verify(&world, &model, "the cleanup")?;
        if !ran.ok || model.holder.as_deref() != Some("own") {
            return refuse(format!("the job did not end on its own build: {}", ran.out));
        }
        for (id, before) in &laid {
            if &without_work(&locate(&world, &model, id)?)? != before {
                return refuse(format!(
                    "the build {id:?} changed, bytes, modes, links or times"
                ));
            }
        }
        if world.checkout().join("injected").exists() {
            return refuse("a key was run as a command".to_owned());
        }
        trace.record_number("end", snapshot(&world.target())?.len());
        world.finish()
    })
}

/// A `mv` that does the move and then kills the shell that ran it, after its `DIE_AFTER`th call, or
/// kills the shell instead of moving, at its `DIE_BEFORE`th: a runner lost between two moves.
const KILLER: &str = "#!/bin/sh
n=$(cat \"$SWAP_COUNT\" 2>/dev/null || echo 0)
n=$((n + 1))
echo \"$n\" > \"$SWAP_COUNT\"
if [ \"$n\" = \"${DIE_BEFORE:-0}\" ]; then kill -9 \"$PPID\"; exit 137; fi
/bin/mv \"$@\"
status=$?
if [ \"$n\" = \"${DIE_AFTER:-0}\" ]; then kill -9 \"$PPID\"; fi
exit \"$status\"
";

/// Story: the runner is killed with SIGKILL between any two moves of the swap, as an out-of-memory
/// kill or a cancelled job does it, and then the always() cleanup runs, with or without the step
/// tried again; no build may be lost or nested in another, and `target` must come back to the
/// job's own.
#[test]
fn sim_a_kill_at_every_step_of_the_swap_loses_and_nests_nothing() -> TestResult {
    let points = [
        ("before the first move", "1", "0"),
        ("after the note", "0", "1"),
        ("after the first move", "0", "2"),
        ("after the second move", "0", "3"),
    ];
    let mut wrong: Vec<String> = Vec::new();
    for (point, before, after) in points {
        for retried in [false, true] {
            let world = World::new("kill")?;
            let mut rng = Rng::new(SEED);
            lay_build(&world.target(), "own", &mut rng)?;
            lay_build(&world.builds().join("a"), "a", &mut rng)?;
            let own = snapshot(&world.target())?;
            let apart = snapshot(&world.builds().join("a"))?;
            let shim = world.root.join("shim");
            fs::create_dir_all(&shim)?;
            fs::write(shim.join("mv"), KILLER)?;
            fs::set_permissions(shim.join("mv"), fs::Permissions::from_mode(0o755))?;
            let count = world.root.join("count").display().to_string();
            let body = step_body(&action("use-build")?, "Put the build in place")?;
            let env = [
                ("KEY", "a"),
                ("SWAP_COUNT", count.as_str()),
                ("DIE_BEFORE", before),
                ("DIE_AFTER", after),
            ];
            if world.run(&body, &env, Some(&shim))?.ok {
                wrong.push(format!("{point}: the shim did not kill the step"));
            }
            if retried {
                world.use_build("a", None)?;
            }
            let cleanup = world.use_build("own", None)?;
            let got_own = snapshot_or_empty(&world.target())?;
            let got_apart = snapshot_or_empty(&world.builds().join("a"))?;
            if !cleanup.ok || got_own != own || got_apart != apart {
                wrong.push(format!(
                    "{point}, retried {retried}: cleanup ok {}; target holds builds at {:?} and \
                     is own whole: {}; a is whole: {}",
                    cleanup.ok,
                    markers(&world.target())?,
                    got_own == own,
                    got_apart == apart
                ));
            }
            world.finish()?;
        }
    }
    assert!(
        wrong.is_empty(),
        "a killed swap lost or nested a build:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// The hosted-rust step that sets the job's own build aside.
pub(crate) const ASIDE: &str = "Set the job's own dependency build aside";

/// The step that keeps `also-cache` apart.
pub(crate) const KEEP: &str = "Keep the dependency build of ${{ inputs.also-cache }} apart";

/// The step that keeps `also-cache-2` apart.
pub(crate) const KEEP_TWO: &str = "Keep the dependency build of ${{ inputs.also-cache-2 }} apart";

/// The step that puts the job's own build back.
pub(crate) const BACK: &str = "Put the job's own dependency build back";

/// The environment of a keep-apart step for the build `key`.
pub(crate) fn keep_env(key: &str) -> [(&str, &str); 3] {
    [
        ("KEY", key),
        ("MATCHED", "v0-rust-matched-kache-0f0f0f0f0f0f-"),
        ("WORKSPACE", "."),
    ]
}

/// Story: a cache entry matched but holds no `target` (a job that failed before it compiled saved
/// it, since cache-on-failure is on); the job must carry on with its own build, not fail on a
/// move of a folder that is not there.
fn an_entry_with_no_target() -> TestResult {
    let mut wrong: Vec<String> = Vec::new();
    for (case, empty_dir) in [("no target at all", false), ("an empty target", true)] {
        let world = World::new("notarget")?;
        let mut rng = Rng::new(SEED);
        lay_build(&world.target(), "own:x", &mut rng)?;
        let own = snapshot(&world.target())?;
        let aside = world.hosted(ASIDE, &[("WORKSPACE", ".")])?;
        if empty_dir {
            fs::create_dir_all(world.target())?;
        }
        let keep = world.hosted(KEEP, &keep_env("other"))?;
        let back = world.hosted(BACK, &[("KEY", "other"), ("WORKSPACE", ".")])?;
        let got = snapshot_or_empty(&world.target())?;
        if !(aside.ok && keep.ok && back.ok) || got != own {
            wrong.push(format!(
                "{case}: aside {}, keep apart {} ({}), put back {}, target holds own: {}",
                aside.ok,
                keep.ok,
                keep.out.trim(),
                back.ok,
                got == own
            ));
        }
        world.finish()?;
    }
    assert!(
        wrong.is_empty(),
        "a build that was never saved failed the job:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// A job whose own build has been set aside, and that build as it was.
fn own_set_aside(label: &str) -> Result<(World, Rng, Tree), Failure> {
    let world = World::new(label)?;
    let mut rng = Rng::new(SEED);
    lay_build(&world.target(), "own:x", &mut rng)?;
    let own = snapshot(&world.target())?;
    let aside = world.hosted(ASIDE, &[("WORKSPACE", ".")])?;
    if !aside.ok {
        return refuse(format!("setting the own build aside failed: {}", aside.out));
    }
    Ok((world, rng, own))
}

/// Story: two inputs name one build (a copied line, `also-cache` and `also-cache-2` the same); the
/// second keep-apart must not move its folder into the first's, and the build asked for must come
/// out whole.
fn one_name_given_twice() -> TestResult {
    let (world, mut rng, own) = own_set_aside("twice")?;
    let mut steps = Vec::new();
    lay_build(&world.target(), "dup", &mut rng)?;
    steps.push(world.hosted(KEEP, &keep_env("dup"))?);
    lay_build(&world.target(), "dup", &mut rng)?;
    steps.push(world.hosted(KEEP_TWO, &keep_env("dup"))?);
    steps.push(world.hosted(BACK, &[("KEY", "dup"), ("WORKSPACE", ".")])?);
    steps.push(world.use_build("dup", None)?);
    let failed: Vec<&str> = steps
        .iter()
        .filter(|ran| !ran.ok)
        .map(|ran| ran.out.as_str())
        .collect();
    let in_target = markers(&world.target())?;
    let apart = markers(&world.builds())?;
    let own_whole = snapshot_or_empty(&world.builds().join("own"))? == own;
    assert!(
        failed.is_empty() && in_target == ["built-by"] && apart == ["own/built-by"] && own_whole,
        "a name given twice: failures {failed:?}; target holds builds at {in_target:?}; \
         apart {apart:?}; own whole {own_whole}"
    );
    world.finish()
}

/// Story: the job has no build of its own and starts from `also-cache`, as hosted-rust says; it
/// moves to the second build for a step, and the first is asked for by name again; it must come
/// back with the work done in it.
#[test]
fn sim_the_build_a_job_starts_from_returns_when_asked_for_by_name() -> TestResult {
    let world = World::new("fallback")?;
    let mut rng = Rng::new(SEED);
    let mut steps = vec![world.hosted(ASIDE, &[("WORKSPACE", ".")])?];
    lay_build(&world.target(), "first", &mut rng)?;
    let first = snapshot(&world.target())?;
    steps.push(world.hosted(KEEP, &keep_env("first"))?);
    lay_build(&world.target(), "second", &mut rng)?;
    let second = snapshot(&world.target())?;
    steps.push(world.hosted(KEEP_TWO, &keep_env("second"))?);
    steps.push(world.hosted(BACK, &[("KEY", "first"), ("WORKSPACE", ".")])?);
    fs::write(world.target().join("work-0"), "work")?;
    steps.push(world.use_build("second", None)?);
    let on_second: Tree = snapshot_or_empty(&world.target())?;
    steps.push(world.use_build("first", None)?);
    let mut on_first = snapshot_or_empty(&world.target())?;
    let work = on_first.remove("work-0");
    let failed = steps.iter().any(|ran| !ran.ok);
    assert!(
        !failed && on_second == second && on_first == first && work.is_some(),
        "the first build was not put back by name: a step failed {failed}; second whole when asked \
         for {}; first whole when asked for again {}, with its work {}",
        on_second == second,
        on_first == first,
        work.is_some()
    );
    world.finish()
}

/// Source: the risk review of PR 1422. `actions/cache` only warns when an extraction fails, so the
/// step passes with no matched key and part of a build in `target`. That part is no build: the job's
/// own comes back whole, a second restore stays whole, and neither lands inside it.
fn an_entry_cut_short() -> TestResult {
    for second in [false, true] {
        let (world, mut rng, own) = own_set_aside("cut-short")?;
        let mut steps = Vec::new();
        lay_build(&world.target(), "part", &mut rng)?;
        let cut = [("KEY", "a"), ("MATCHED", ""), ("WORKSPACE", ".")];
        steps.push(world.hosted(KEEP, &cut)?);
        let mut kept = Tree::new();
        if second {
            lay_build(&world.target(), "b", &mut rng)?;
            kept = snapshot(&world.target())?;
            steps.push(world.hosted(KEEP_TWO, &keep_env("b"))?);
        }
        steps.push(world.hosted(BACK, &[("KEY", "a"), ("WORKSPACE", ".")])?);
        assert!(
            steps.iter().all(|ran| ran.ok),
            "second {second}: a step failed"
        );
        assert_eq!(snapshot(&world.target())?, own, "second {second}");
        for (name, want) in [("a", &Tree::new()), ("b", &kept)] {
            let apart = snapshot_or_empty(&world.builds().join(name))?;
            assert_eq!(&apart, want, "second {second}: {name} apart");
        }
        world.finish()?;
    }
    let text = action("hosted-rust")?;
    for name in [KEEP, KEEP_TWO] {
        let gate = text
            .split_once(&format!("- name: {name}\n        if: "))
            .or_else(|| text.split_once(&format!("- name: {name}\n      if: ")))
            .and_then(|(_, rest)| rest.lines().next())
            .ok_or("the keep step has a condition")?;
        assert!(
            !gate.contains("matched-key"),
            "a cut restore skips the step that clears it: {gate}"
        );
    }
    Ok(())
}

/// The three entries a cache can restore that are no second build: one that holds no `target`, one
/// cut short, and one the job already has. Neither fails the job, and neither touches its own build.
#[test]
fn sim_a_restored_entry_that_is_no_second_build_is_harmless() -> TestResult {
    an_entry_with_no_target()?;
    an_entry_cut_short()?;
    one_name_given_twice()
}
