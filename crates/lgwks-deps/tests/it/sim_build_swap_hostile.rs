//! The swap that keeps dependency builds apart, under the hands `sim_build_swap` never uses.
//!
//! Source: run 51260749814, where two builds of one crate laid in one `target` failed with E0463,
//! and ADR 0127 point 4, which kept each merged job's builds in folders beside its own and put the
//! job's own back before the cache saves it. A job that ends with another build in `target` saves
//! that build under its own key, and `cache-on-failure` saves it from a red job too. Requirement
//! proved, through the committed scripts under bash: a disk that fills or a runner that dies inside
//! the write of the note leaves every build where it was and the cleanup able to run; a
//! runner killed at any move after a history of swaps still ends on the job's own; and a second `hosted-rust` in one job puts its second restore
//! where `use-build` can name it.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_build_swap::{ASIDE, BACK, KEEP, keep_env};
use crate::swap_world::{
    Model, Ran, Tree, World, lay_build, locate, markers, snapshot, snapshot_or_empty, verify,
    whole, without_work,
};
use crate::ws_layer_world::action;

/// What each test returns.
type TestResult = Result<(), Failure>;

/// Seeds per sweep; each seed spawns one bash per step.
const SEEDS: u64 = 40;

/// The seed of the builds' contents.
const SEED: u64 = 51_265_444;

/// The way a write of the note can end: the disk fills before a byte lands, or the runner is lost
/// after the first line. Each is a shell function standing in for the `printf` that writes it, run
/// through `BASH_ENV`; the shell has opened and emptied the file by the time the function runs.
const CUTS: [(&str, &str); 2] = [
    (
        "a disk full before the first byte",
        "printf() { return 1; }\n",
    ),
    (
        "a runner lost after the first line",
        "printf() { builtin printf '%s\\n' \"$2\"; kill -9 $$; }\n",
    ),
];

/// A `mv` that does the move and then kills the shell that ran it, after its `DIE_AFTER`th call, or
/// kills the shell instead of moving, at its `DIE_BEFORE`th.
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

/// Runs the `use-build` step for `key` with `extra` set beside it.
fn use_with(world: &World, key: &str, extra: &[(&str, &str)]) -> Result<Ran, Failure> {
    let body = step_body(&action("use-build")?, "Put the build in place")?;
    let mut env = vec![("KEY", key)];
    env.extend_from_slice(extra);
    world.run(&body, &env, None)
}

/// The world read whole, but for the note, which a cut write may change and nothing else may.
pub(crate) fn without_note(world: &World) -> Result<Tree, Failure> {
    Ok(whole(world)?
        .into_iter()
        .filter(|pair| !pair.0.starts_with("temp/lgwks-build-note"))
        .collect())
}

/// The text of the marker of the build now in `target`, or why there is none.
pub(crate) fn held(world: &World) -> String {
    match fs::read_to_string(world.target().join("built-by")) {
        Ok(text) => text,
        Err(why) => format!("<{}>", why.kind()),
    }
}

/// Each build that is nowhere or changed in its bytes, modes, links or times since it was laid.
pub(crate) fn drifted(world: &World, model: &Model, laid: &BTreeMap<String, Tree>) -> Vec<String> {
    let mut found = Vec::new();
    for (id, before) in laid {
        match locate(world, model, id).and_then(|dir| without_work(&dir)) {
            Ok(now) if &now == before => {}
            Ok(_) => found.push(format!("{id:?} changed")),
            Err(why) => found.push(format!("{id:?} is gone: {why}")),
        }
    }
    found
}

/// Own in `target` and the builds `names` apart; the model of that, and each build as laid.
fn lay_world(
    world: &World,
    names: &[&str],
    rng: &mut Rng,
) -> Result<(Model, BTreeMap<String, Tree>), Failure> {
    lay_build(&world.target(), "own", rng)?;
    let mut laid = BTreeMap::new();
    laid.insert("own".to_owned(), snapshot(&world.target())?);
    for name in names {
        lay_build(&world.builds().join(name), name, rng)?;
        laid.insert((*name).to_owned(), snapshot(&world.builds().join(name))?);
    }
    let apart = names.iter().map(|name| String::from(*name)).collect();
    Ok((Model::new(Some("own".to_owned()), apart), laid))
}

/// Every `built-by` marker of the world that is not in `target` or one folder under the builds:
/// a build nested in another, or left where no name reaches it.
fn stray(world: &World) -> Result<Vec<String>, Failure> {
    let mut found = Vec::new();
    for path in whole(world)?.into_keys() {
        if path.rsplit('/').next() != Some("built-by") {
            continue;
        }
        let parts: Vec<&str> = path.split('/').collect();
        let home = matches!(parts.as_slice(), ["checkout", "target", "built-by"])
            || matches!(parts.as_slice(), ["temp", "lgwks-builds", _, "built-by"]);
        if !home {
            found.push(path);
        }
    }
    Ok(found)
}

/// The step `use-build ask`; the complaint when it failed, `target` holds another build than
/// `want` or a marker is out of place.
fn asked(world: &World, ask: &str, want: &str) -> Result<Option<String>, Failure> {
    let ran = world.use_build(ask, None)?;
    let (text, strays) = (held(world), stray(world)?);
    if ran.ok && text == want && strays.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "asked for {ask:?}, target holds {text:?}, stray {strays:?}, step ok {}: {}",
        ran.ok,
        ran.out.trim()
    )))
}

/// One cut of the note, on a `target` that holds `a` through an earlier swap or the job's own:
/// what went wrong, by name.
fn cut_case(cut: &str, shim_text: &str, swapped_first: bool) -> Result<Vec<String>, Failure> {
    let case = format!(
        "{cut}, target on {}",
        if swapped_first { "a" } else { "own" }
    );
    let mut wrong: Vec<String> = Vec::new();
    let world = World::new("h-cut")?;
    let mut rng = Rng::new(SEED);
    let (mut model, laid) = lay_world(&world, &["a", "b"], &mut rng)?;
    if swapped_first {
        world.use_build("a", None)?;
        model.swap_in("a");
    }
    let before = without_note(&world)?;
    let shim = world.root.join("cut.sh");
    fs::write(&shim, shim_text)?;
    let path = shim.display().to_string();
    let cut_step = use_with(&world, "b", &[("BASH_ENV", path.as_str())])?;
    if cut_step.ok {
        wrong.push(format!("{case}: the step ended well with its note cut"));
    }
    if without_note(&world)? != before {
        wrong.push(format!("{case}: the cut step moved a build"));
    }
    model.swap_in("own");
    if let Some(why) = asked(&world, "own", "own")? {
        wrong.push(format!("{case}: the cleanup: {why}"));
    }
    if let Err(why) = verify(&world, &model, "after the cleanup") {
        wrong.push(format!("{case}: {why}"));
    }
    for why in drifted(&world, &model, &laid) {
        wrong.push(format!("{case}: {why}"));
    }
    model.swap_in("b");
    if let Some(why) = asked(&world, "b", "b")? {
        wrong.push(format!("{case}: the retry: {why}"));
    }
    world.finish()?;
    Ok(wrong)
}

/// Story: the disk of a hosted runner fills inside the write of the note, or the runner dies in it,
/// after the shell has emptied the file; the step fails, which is right, and moves nothing. The
/// always() cleanup then runs `use-build own`, which must put the job's own build back: left with
/// `a` in `target`, rust-cache saves `a` under the job's own key, and `cache-on-failure` saves it
/// from a red job. Before the cut, `target` held `a` through an earlier swap, or the job's own.
#[test]
fn sim_a_note_cut_short_leaves_every_build_where_it_was_and_the_cleanup_able_to_run() -> TestResult
{
    let mut wrong: Vec<String> = Vec::new();
    for (cut, shim_text) in CUTS {
        for swapped_first in [false, true] {
            wrong.extend(cut_case(cut, shim_text, swapped_first)?);
        }
    }
    assert!(
        wrong.is_empty(),
        "a note cut short stranded a build:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// Story: a job runs `hosted-rust` twice (the mark step's own comment allows it). The first had no
/// build of its own, so it started from `a`, and `use-build` has read `a` as the job's own ever
/// since. The second restores `a` again as a build apart, and a step that names `a` must now get
/// that restore, not the job's own build under the other name.
#[test]
fn sim_a_second_restore_of_a_build_is_the_one_a_later_step_names() -> TestResult {
    let world = World::new("h-again")?;
    let mut rng = Rng::new(SEED);
    let mut steps = vec![world.hosted(ASIDE, &[("WORKSPACE", ".")])?];
    lay_build(&world.target(), "a", &mut rng)?;
    steps.push(world.hosted(KEEP, &keep_env("a"))?);
    steps.push(world.hosted(BACK, &[("KEY", "a"), ("WORKSPACE", ".")])?);
    fs::write(world.target().join("work-first"), "compiled")?;
    steps.push(world.hosted(ASIDE, &[("WORKSPACE", ".")])?);
    lay_build(&world.target(), "a", &mut rng)?;
    fs::write(world.target().join("restored-twice"), "second")?;
    steps.push(world.hosted(KEEP, &keep_env("a"))?);
    steps.push(world.hosted(BACK, &[("KEY", "a"), ("WORKSPACE", ".")])?);
    steps.push(world.use_build("a", None)?);
    let on_a = snapshot_or_empty(&world.target())?;
    steps.push(world.use_build("own", None)?);
    let on_own = snapshot_or_empty(&world.target())?;
    let failed: Vec<&str> = steps
        .iter()
        .filter(|ran| !ran.ok)
        .map(|ran| ran.out.as_str())
        .collect();
    assert!(
        failed.is_empty()
            && on_a.contains_key("restored-twice")
            && !on_a.contains_key("work-first")
            && on_own.contains_key("work-first")
            && !on_own.contains_key("restored-twice"),
        "the second restore of `a` was not the build named `a`: failed steps {failed:?}; asked for \
         a, target held its second restore {}, and the first's work {}; asked for own, it held the \
         work {}",
        on_a.contains_key("restored-twice"),
        on_a.contains_key("work-first"),
        on_own.contains_key("work-first")
    );
    world.finish()
}

/// One draw of the kill family: a history of swaps, then a swap killed at a drawn move.
fn kill_sweep(rng: &mut Rng, trace: &mut Trace) -> Result<(), Failure> {
    let world = World::new("h-kill")?;
    let (mut model, laid) = lay_world(&world, &["a", "b", "c"], rng)?;
    for _ in 0..rng.between(0, 5) {
        let key = rng.pick_named("history", &["a", "b", "c", "own"])?;
        world.use_build(key, None)?;
        model.swap_in(key);
        trace.record(key);
    }
    let shim = world.root.join("shim");
    fs::create_dir_all(&shim)?;
    fs::write(shim.join("mv"), KILLER)?;
    fs::set_permissions(shim.join("mv"), fs::Permissions::from_mode(0o755))?;
    let count = world.root.join("count");
    if count.exists() {
        fs::remove_file(&count)?;
    }
    let aim = *rng.pick_named("aims", &["a", "b", "c", "own"])?;
    let point = rng.between(1, 3).to_string();
    let count_text = count.display().to_string();
    let (before, after) = if rng.coin() {
        (point.as_str(), "0")
    } else {
        ("0", point.as_str())
    };
    let env = [
        ("KEY", aim),
        ("SWAP_COUNT", count_text.as_str()),
        ("DIE_BEFORE", before),
        ("DIE_AFTER", after),
    ];
    let body = step_body(&action("use-build")?, "Put the build in place")?;
    world.run(&body, &env, Some(&shim))?;
    trace.record(&format!("{aim}:{before}:{after}"));
    let cleanup = world.use_build("own", None)?;
    model.swap_in("own");
    let lost = drifted(&world, &model, &laid);
    if !cleanup.ok || !lost.is_empty() || held(&world) != "own" {
        return refuse(format!(
            "after a kill at {before}/{after} asking for {aim}: cleanup ok {}, target holds {:?}, {lost:?}",
            cleanup.ok,
            held(&world)
        ));
    }
    verify(&world, &model, "the cleanup after the kill")?;
    trace.record_number("markers", markers(&world.target())?.len());
    world.finish()
}

/// Story: the runner is killed with SIGKILL between any two moves of a swap that follows a history
/// of swaps, not the fresh start `sim_build_swap` kills; the cleanup that follows must still end
/// with every build whole and the job's own in `target`.
#[test]
fn sim_a_kill_after_a_history_of_swaps_still_ends_on_the_jobs_own() -> TestResult {
    replay_sweep("kill after history", SEEDS, kill_sweep)
}
