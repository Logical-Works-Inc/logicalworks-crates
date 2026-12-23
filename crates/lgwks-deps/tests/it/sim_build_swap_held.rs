//! The swap's wait for a folder the system will not let go, under refusals the author's two journeys
//! never draw: each folder on its own clock, a runner lost in the wait, a move-in that never comes,
//! and the price a healthy swap pays.
//!
//! Source: run 51356092122, where Windows refused to rename `target` while a test program that had
//! just run in it was still being let go. Requirement proved, through the committed `use-build`
//! step under bash with a `mv` that refuses and a `sleep` that counts: a swap that is not held
//! waits for nothing; each of the two folder moves is tried again on its own; a move that is never
//! allowed fails the step, in bounded time, with the system's own words, and loses no build; a
//! runner killed in the wait leaves the cleanup able to put the job's own build back.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};
use crate::sim_build_swap_hostile::{drifted, held, without_note};
use crate::swap_world::{Model, Ran, Tree, World, lay_build, snapshot, verify, whole};
use crate::ws_layer_world::action;

/// What each test returns.
type TestResult = Result<(), Failure>;

/// Seeds per sweep; each seed spawns one bash per step.
const SEEDS: u64 = 40;

/// The seed of the builds' contents.
const SEED: u64 = 51_356_092;

/// A `mv` that refuses the first `REFUSE_OUT` moves of a folder into the builds and the first
/// `REFUSE_IN` moves of a folder into `target`, as Windows does while a file in it is open. Every
/// call is written to `MOVES`; the note is a file and moves at once.
const PICKY_MV: &str = "#!/bin/sh
if [ \"$1\" = -f ]; then exec /bin/mv \"$@\"; fi
case \"$2\" in
  target | */target) way=in; limit=$REFUSE_IN ;;
  *) way=out; limit=$REFUSE_OUT ;;
esac
echo \"$way\" >> \"$MOVES\"
n=$(grep -c \"^$way\\$\" \"$MOVES\")
if [ \"$n\" -le \"$limit\" ]; then echo \"mv: cannot move: Permission denied\" >&2; exit 1; fi
exec /bin/mv \"$@\"
";

/// A `sleep` that waits for nothing, writes what it was asked to `PAUSES`, and kills the shell that
/// ran it at its `DIE_AT_PAUSE`th call.
const COUNTING_SLEEP: &str = "#!/bin/sh
echo \"$*\" >> \"$PAUSES\"
n=$(wc -l < \"$PAUSES\" | tr -d ' ')
if [ \"$n\" = \"${DIE_AT_PAUSE:-0}\" ]; then kill -9 \"$PPID\"; fi
exit 0
";

/// The folder moves a step tried and the pauses it took.
struct Trial {
    /// What the step did.
    ran: Ran,
    /// Tries to move a folder into the builds.
    out: usize,
    /// Tries to move a folder into `target`.
    into: usize,
    /// The seconds of each pause.
    pauses: Vec<u64>,
}

/// Puts `text` on the path of a step as the command `name`.
fn stand_in(world: &World, name: &str, text: &str) -> Result<PathBuf, Failure> {
    let shim = world.root.join("shim");
    fs::create_dir_all(&shim)?;
    fs::write(shim.join(name), text)?;
    fs::set_permissions(shim.join(name), fs::Permissions::from_mode(0o755))?;
    Ok(shim)
}

/// Asks for `key` in `temp` while the system refuses the first `refuse_out` moves into the builds
/// and the first `refuse_in` moves into `target`, and the runner dies at pause `die_at` (0: never).
fn swap(
    world: &World,
    key: &str,
    temp: Option<&str>,
    (refuse_out, refuse_in, die_at): (u32, u32, u32),
) -> Result<Trial, Failure> {
    stand_in(world, "sleep", COUNTING_SLEEP)?;
    let shim = stand_in(world, "mv", PICKY_MV)?;
    let moves = world.root.join("moves");
    let pauses = world.root.join("pauses");
    fs::write(&moves, "")?;
    fs::write(&pauses, "")?;
    let (moves_text, pauses_text) = (moves.display().to_string(), pauses.display().to_string());
    let (out_text, in_text, die_text) = (
        refuse_out.to_string(),
        refuse_in.to_string(),
        die_at.to_string(),
    );
    let mut env = vec![
        ("KEY", key),
        ("MOVES", moves_text.as_str()),
        ("PAUSES", pauses_text.as_str()),
        ("REFUSE_OUT", out_text.as_str()),
        ("REFUSE_IN", in_text.as_str()),
        ("DIE_AT_PAUSE", die_text.as_str()),
    ];
    if let Some(dir) = temp {
        env.push(("RUNNER_TEMP", dir));
    }
    let body = step_body(&action("use-build")?, "Put the build in place")?;
    let ran = world.run(&body, &env, Some(&shim))?;
    let moved = fs::read_to_string(&moves)?;
    let waited = fs::read_to_string(&pauses)?;
    Ok(Trial {
        ran,
        out: moved.lines().filter(|way| *way == "out").count(),
        into: moved.lines().filter(|way| *way == "in").count(),
        pauses: waited
            .lines()
            .map(|line| line.trim().parse::<u64>())
            .collect::<Result<_, _>>()?,
    })
}

/// Own in `target` when `with_own`, and the builds `names` apart; the model of that, and each build
/// as laid.
fn lay_world(
    world: &World,
    names: &[&str],
    with_own: bool,
    rng: &mut Rng,
) -> Result<(Model, BTreeMap<String, Tree>), Failure> {
    let mut laid = BTreeMap::new();
    if with_own {
        lay_build(&world.target(), "own", rng)?;
        laid.insert("own".to_owned(), snapshot(&world.target())?);
    }
    for name in names {
        lay_build(&world.builds().join(name), name, rng)?;
        laid.insert((*name).to_owned(), snapshot(&world.builds().join(name))?);
    }
    let apart = names.iter().map(|name| String::from(*name)).collect();
    let holder = with_own.then(|| "own".to_owned());
    Ok((Model::new(holder, apart), laid))
}

/// How many whole builds the world holds, wherever they are: one marker each.
fn builds_anywhere(world: &World) -> Result<usize, Failure> {
    Ok(whole(world)?
        .into_keys()
        .filter(|path| path.rsplit('/').next() == Some("built-by"))
        .count())
}

/// The job's cleanup, with nothing refusing: every build is whole, and `target` holds the job's own.
fn cleanup_ends_whole(
    world: &World,
    model: &mut Model,
    laid: &BTreeMap<String, Tree>,
    when: &str,
) -> Result<(), Failure> {
    let cleanup = world.use_build("own", None)?;
    if !cleanup.ok {
        return refuse(format!("{when}: the cleanup failed: {}", cleanup.out));
    }
    model.swap_in("own");
    verify(world, model, when)?;
    let lost = drifted(world, model, laid);
    let own_expected = model.own.is_some();
    if !lost.is_empty() || (own_expected && held(world) != "own") {
        return refuse(format!(
            "{when}: after the cleanup target holds {:?}, {lost:?}",
            held(world)
        ));
    }
    Ok(())
}

/// Story: a swap on a quiet disk, the everyday one. It must cost no pause at all, so a job that
/// never meets Windows pays nothing for the wait, whether `target` holds a build or is not there.
#[test]
fn a_swap_nothing_holds_waits_for_nothing() -> TestResult {
    for with_own in [true, false] {
        let world = World::new("held-quiet")?;
        let (mut model, laid) = lay_world(&world, &["a"], with_own, &mut Rng::new(SEED))?;
        let trial = swap(&world, "a", None, (0, 0, 0))?;
        assert!(trial.ran.ok, "a quiet swap failed: {}", trial.ran.out);
        assert!(
            trial.pauses.is_empty(),
            "a quiet swap waited {:?} (target held a build: {with_own})",
            trial.pauses
        );
        assert_eq!(
            (trial.out, trial.into),
            (usize::from(with_own), 1),
            "one move of each folder, no more (target held a build: {with_own})"
        );
        assert!(
            trial.ran.out.contains("target holds a"),
            "{}",
            trial.ran.out
        );
        model.swap_in("a");
        verify(&world, &model, "the quiet swap")?;
        assert_eq!(drifted(&world, &model, &laid), Vec::<String>::new());
        world.finish()?;
    }
    Ok(())
}

/// Story: the folder going out is held a while, and then the folder coming in is held a while
/// too, each less than the whole wait the job allows. A budget shared between the two would give
/// up on the second; each folder is tried again on its own clock.
#[test]
fn each_folder_waits_on_its_own_clock() -> TestResult {
    let world = World::new("held-twice")?;
    let (mut model, laid) = lay_world(&world, &["a"], true, &mut Rng::new(SEED))?;
    let trial = swap(&world, "a", None, (3, 3, 0))?;
    assert!(trial.ran.ok, "a swap held twice gave up: {}", trial.ran.out);
    assert_eq!(
        (trial.out, trial.into),
        (4, 4),
        "three refusals then a move, twice"
    );
    assert_eq!(
        trial.pauses.len(),
        6,
        "a pause after each refusal: {:?}",
        trial.pauses
    );
    assert!(
        trial.pauses.iter().all(|seconds| *seconds > 0),
        "{:?}",
        trial.pauses
    );
    model.swap_in("a");
    verify(&world, &model, "the swap held twice")?;
    assert_eq!(drifted(&world, &model, &laid), Vec::<String>::new());
    world.finish()
}

/// Story: a folder that is never let go, going out and then coming in. The step fails in bounded
/// time with the system's own words and not a word of success; no build is lost or nested at that
/// moment; when the move out never came nothing at all changed; and the cleanup, once the system
/// relents, puts the job's own build back and leaves `a` free to be asked for again.
#[test]
fn a_folder_never_let_go_either_way_fails_with_its_reason_and_loses_no_build() -> TestResult {
    let mut wrong: Vec<String> = Vec::new();
    for (case, refusals) in [("out", (1000, 0, 0)), ("in", (0, 1000, 0))] {
        let world = World::new("held-never")?;
        let (mut model, laid) = lay_world(&world, &["a", "b"], true, &mut Rng::new(SEED))?;
        let before = without_note(&world)?;
        let trial = swap(&world, "a", None, refusals)?;
        let tries = if case == "out" { trial.out } else { trial.into };
        let waited: u64 = trial.pauses.iter().sum();
        if trial.ran.ok {
            wrong.push(format!("{case}: a swap that could not move ended well"));
        }
        if !trial.ran.out.contains("Permission denied") || trial.ran.out.contains("target holds") {
            wrong.push(format!("{case}: the step said: {:?}", trial.ran.out));
        }
        if !(2..=10).contains(&tries) || trial.pauses.len() + 1 != tries {
            wrong.push(format!(
                "{case}: {tries} tries with pauses {:?}",
                trial.pauses
            ));
        }
        if waited == 0 || waited > 60 {
            wrong.push(format!("{case}: the job waited {waited} s"));
        }
        if builds_anywhere(&world)? != 3 {
            wrong.push(format!("{case}: a build was lost or nested"));
        }
        if case == "out" && without_note(&world)? != before {
            wrong.push("out: a swap that moved nothing changed the world".to_owned());
        }
        if case == "in" && (world.target().exists() || !world.builds().join("own").exists()) {
            wrong.push("in: own is not apart where the cleanup can find it".to_owned());
        }
        cleanup_ends_whole(&world, &mut model, &laid, case)?;
        let again = world.use_build("a", None)?;
        model.swap_in("a");
        if !again.ok || held(&world) != "a" {
            wrong.push(format!("{case}: asking for a again: {}", again.out));
        }
        verify(&world, &model, "a asked for again")?;
        world.finish()?;
    }
    assert!(
        wrong.is_empty(),
        "a folder never let go:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// Story: the runner's temp folder has a space, a glob, a quote and a bracket in its name (a user
/// called `Some User`), the folder going out is held twice, and the one coming in once. The words
/// the retry passes to `mv` stay whole.
#[test]
fn a_temp_folder_with_spaces_and_globs_is_waited_on_whole() -> TestResult {
    let world = World::new("held-spaces")?;
    let temp = world.root.join("Some User's temp *[x]");
    let mut rng = Rng::new(SEED);
    lay_build(&world.target(), "own", &mut rng)?;
    lay_build(&temp.join("lgwks-builds/a"), "a", &mut rng)?;
    let temp_text = temp.display().to_string();
    let trial = swap(&world, "a", Some(temp_text.as_str()), (2, 1, 0))?;
    assert!(trial.ran.ok, "{}", trial.ran.out);
    assert_eq!((trial.out, trial.into, trial.pauses.len()), (3, 2, 3));
    let own = fs::read_to_string(temp.join("lgwks-builds/own/built-by"))?;
    let now = fs::read_to_string(world.target().join("built-by"))?;
    assert_eq!((own.as_str(), now.as_str()), ("own", "a"));
    assert!(!temp.join("lgwks-builds/a").exists(), "a is still apart");
    world.finish()
}

/// One draw of the family: a history of swaps, a swap with drawn refusals and a runner that may be
/// lost in a drawn pause, then the cleanup.
fn held_sweep(rng: &mut Rng, trace: &mut Trace) -> Result<(), Failure> {
    let world = World::new("held-sweep")?;
    let count = usize::try_from(rng.between(1, 3))?;
    let names = ["a", "b", "c"]
        .get(..count)
        .ok_or("a draw of more builds than there are names")?;
    let (mut model, laid) = lay_world(&world, names, true, rng)?;
    let mut keys: Vec<&str> = names.to_vec();
    keys.push("own");
    for _ in 0..rng.between(0, 3) {
        let key = *rng.pick_named("history", &keys)?;
        world.use_build(key, None)?;
        model.swap_in(key);
        trace.record(key);
    }
    let aim = *rng.pick_named("aims", &keys)?;
    let refusals = (rng.between(0, 8), rng.between(0, 8));
    let die_at = if rng.coin() { rng.between(1, 5) } else { 0 };
    let expected = builds_anywhere(&world)?;
    let before = without_note(&world)?;
    let trial = swap(&world, aim, None, (refusals.0, refusals.1, die_at))?;
    let waited: u64 = trial.pauses.iter().sum();
    trace.record(&format!(
        "{aim}:{refusals:?}:{die_at}:{}:{}:{}",
        trial.ran.ok, trial.out, trial.into
    ));
    let why = format!("asking for {aim} with refusals {refusals:?}, lost at pause {die_at}");
    if refusals.0 <= 2 && refusals.1 <= 2 && die_at == 0 && !trial.ran.ok {
        return refuse(format!(
            "{why}: a hold of two tries was not waited out: {}",
            trial.ran.out
        ));
    }
    if trial.out > 10 || trial.into > 10 || waited > 60 {
        return refuse(format!(
            "{why}: unbounded: {} out, {} in, {waited} s",
            trial.out, trial.into
        ));
    }
    if !trial.ran.ok && die_at == 0 && !trial.ran.out.contains("Permission denied") {
        return refuse(format!(
            "{why}: it refused for another reason: {}",
            trial.ran.out
        ));
    }
    if builds_anywhere(&world)? != expected {
        return refuse(format!("{why}: a build was lost or nested"));
    }
    if !trial.ran.ok && die_at == 0 && trial.into == 0 && without_note(&world)? != before {
        return refuse(format!(
            "{why}: a swap that moved nothing changed the world"
        ));
    }
    if trial.ran.ok {
        model.swap_in(aim);
        verify(&world, &model, &why)?;
    }
    cleanup_ends_whole(&world, &mut model, &laid, &why)?;
    world.finish()
}

/// Story: a hosted runner is cancelled, or its VM dies, in the middle of the wait: some folders were
/// refused, some are already moved, and the job's own build may be in `target` or apart. Whatever
/// the draw, no build is lost, a short hold is survived, the wait is bounded, and the cleanup that
/// follows puts the job's own back.
#[test]
fn sim_a_runner_lost_in_the_wait_loses_no_build() -> TestResult {
    replay_sweep("held sweep", SEEDS, held_sweep)
}
