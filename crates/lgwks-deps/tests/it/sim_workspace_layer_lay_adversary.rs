//! The workspace layer's lay step (ADR 0128) against trees, clocks and caches the author did not
//! draw.
//!
//! Source: `hosted-rust`'s step runs in every pull request's job, over a checkout it did not write
//! and a layer another runner made. Promises proved, each through the step's own text under bash:
//! it dates a source it has proof for and no other file, never leaves a changed source looking
//! older than a unit laid beside it, and never fails the job on a layer it cannot read. The
//! oracle is each story's own times and file set.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::ws_layer_world::{
    CHECKOUT, Ran, Y2001, action, fixture, git, make_layer, mtime, run, set_time, stamp_checkout,
    walk,
};

/// The lay step, in the hosted-rust action.
const LAY: &str = "Lay main's workspace crates over the dependency build";

/// The first unit of a layer, for the tests that hold one.
const UNIT: &str = "debug/deps/libalpha_core-00112233aabbccdd.rlib";

/// The length of the unit the cut-layer story truncates.
const BIG: usize = 262_144;

/// Where the cut layer ends: inside that unit.
const HALF: usize = 131_072;

/// The two members' sources of the fixture.
const LIB: &str = "ws/alpha_core/src/lib.rs";

/// The binary's source.
const MAIN: &str = "ws/beta-tool/src/main.rs";

/// Both.
const SOURCES: [&str; 2] = [LIB, MAIN];

/// Runs the lay step over the workspace `ws` with `layer` restored under the key `matched`.
fn lay(scratch: &Path, layer: &Path, matched: &str, save: &str) -> Result<Ran, Failure> {
    let env = [
        ("WORKSPACE", "ws".to_owned()),
        ("LAYER", layer.display().to_string()),
        ("MATCHED", matched.to_owned()),
        ("SAVE", save.to_owned()),
        ("KEY", "v0-ws-k-2".to_owned()),
    ];
    run(
        scratch,
        &step_body(&action("hosted-rust")?, LAY)?,
        &env,
        &[],
    )
}

/// The path of `rel` in the checkout.
fn at(scratch: &Path, rel: &str) -> PathBuf {
    scratch.join("checkout").join(rel)
}

#[test]
fn a_tracked_symlink_never_dates_the_file_it_points_at() -> Result<(), Failure> {
    // `alias.rs` is a link to `real.rs`; a pull request edits real.rs and leaves the link alone.
    // The link's blob is its text, equal to main's, so the lay "proves" it unchanged and touches
    // it, and touch follows the link: the edited file is dated 2000 and cargo calls its unit
    // fresh, so the pull request tests main's code. A second link names a file outside the
    // checkout, whose time must not move at all.
    let scratch = fixture("symlink", "ws", |checkout, scratch| {
        let src = checkout.join("ws/alpha_core/src");
        fs::write(src.join("real.rs"), "pub fn a() {}\n")?;
        symlink("real.rs", src.join("alias.rs"))?;
        fs::create_dir_all(scratch.join("outside"))?;
        fs::write(scratch.join("outside/o.rs"), "// outside the checkout\n")?;
        symlink("../../../../outside/o.rs", src.join("out.rs"))?;
        Ok(())
    })?;
    let layer = make_layer(&scratch, &[(UNIT, vec![1, 2, 3], CHECKOUT)], true)?;
    fs::write(
        at(&scratch, "ws/alpha_core/src/real.rs"),
        "pub fn a() { /* edited */ }\n",
    )?;
    git(&scratch, &["add", "-u"])?;
    stamp_checkout(&scratch, &[LIB, MAIN, "ws/alpha_core/src/real.rs"])?;
    let outside = scratch.join("outside/o.rs");
    let outside_time = CHECKOUT.saturating_add(100);
    set_time(&outside, outside_time)?;
    let ran = lay(&scratch, &layer, "v0-ws-k-1", "false")?;
    let edited = mtime(&at(&scratch, "ws/alpha_core/src/real.rs"))?;
    let kept = mtime(&at(&scratch, LIB))?;
    let far = mtime(&outside)?;
    let links = (
        fs::read_link(at(&scratch, "ws/alpha_core/src/alias.rs"))?,
        fs::read_link(at(&scratch, "ws/alpha_core/src/out.rs"))?,
    );
    fs::remove_dir_all(&scratch)?;
    if !ran.success {
        return refuse(format!(
            "the lay failed on a tree with links: {:?}",
            ran.stdout
        ));
    }
    if edited < Y2001 {
        return refuse("the edited real.rs was dated 2000 through the link that names it");
    }
    if far != outside_time {
        return refuse(format!(
            "a file outside the checkout was touched: now {far}"
        ));
    }
    if kept >= Y2001 {
        return refuse("an unchanged source kept the checkout's time: the lay did nothing");
    }
    if links
        != (
            PathBuf::from("real.rs"),
            PathBuf::from("../../../../outside/o.rs"),
        )
    {
        return refuse(format!("a link was rewritten: {links:?}"));
    }
    Ok(())
}

#[test]
fn a_runner_clock_behind_the_layer_still_rebuilds_the_source_a_pull_request_changed()
-> Result<(), Failure> {
    // The layer's units were written two hours "after" this checkout (two hosts' clocks
    // disagree, or main's job ended after this one checked out). Cargo calls a unit fresh when
    // its source is not newer than it: the edited source must come out no older than any unit
    // laid beside it, and the unchanged one no newer than any.
    let scratch = fixture("skew", "ws", |_, _| Ok(()))?;
    let later = CHECKOUT.saturating_add(7200);
    let layer = make_layer(
        &scratch,
        &[
            (UNIT, vec![7; 64], later),
            (
                "debug/deps/beta_tool-8899aabbccddeeff.d",
                vec![8; 64],
                later,
            ),
        ],
        true,
    )?;
    fs::write(at(&scratch, MAIN), "fn main() { /* edited */ }\n")?;
    git(&scratch, &["add", "-u"])?;
    stamp_checkout(&scratch, &SOURCES)?;
    let ran = lay(&scratch, &layer, "v0-ws-k-1", "false")?;
    let target = at(&scratch, "ws/target");
    let units = [
        mtime(&target.join(UNIT))?,
        mtime(&target.join("debug/deps/beta_tool-8899aabbccddeeff.d"))?,
    ];
    let edited = mtime(&at(&scratch, MAIN))?;
    let kept = mtime(&at(&scratch, LIB))?;
    fs::remove_dir_all(&scratch)?;
    if !ran.success {
        return refuse(format!("the lay failed: {:?}", ran.stdout));
    }
    if units.iter().any(|unit| edited < *unit) {
        return refuse(format!(
            "the edited source ({edited}) is older than a unit {units:?}: cargo calls it fresh"
        ));
    }
    if units.iter().any(|unit| kept > *unit) {
        return refuse(format!(
            "the unchanged source ({kept}) is newer than a unit {units:?}: it rebuilds"
        ));
    }
    Ok(())
}

#[test]
fn a_layer_cut_short_is_ignored_and_never_half_laid() -> Result<(), Failure> {
    // The cache hands back a tar that ends in the middle of its first file (a killed save, a full
    // disk on the runner). The layer is an optimisation: the job must go on cold, with no
    // half-written unit in `target` for cargo to read as built, and a main run must still save.
    let scratch = fixture("cut", "ws", |_, _| Ok(()))?;
    let layer = make_layer(&scratch, &[(UNIT, vec![9; BIG], CHECKOUT)], true)?;
    let whole = fs::read(&layer)?;
    fs::write(
        &layer,
        whole.get(..HALF).ok_or("the fixture layer is too short")?,
    )?;
    stamp_checkout(&scratch, &SOURCES)?;
    let ran = lay(&scratch, &layer, "v0-ws-k-1", "true")?;
    let target = at(&scratch, "ws/target");
    let held = if target.exists() {
        walk(&target)?
    } else {
        BTreeSet::new()
    };
    let mut broken = Vec::new();
    for rel in held.iter().filter(|rel| rel.ends_with(".rlib")) {
        if fs::metadata(target.join(rel))?.len() != u64::try_from(BIG)? {
            broken.push(rel.clone());
        }
    }
    fs::remove_dir_all(&scratch)?;
    if !ran.success {
        return refuse(format!("a cut layer failed the job: {:?}", ran.stdout));
    }
    if !broken.is_empty() {
        return refuse(format!("a half-written unit stayed in target: {broken:?}"));
    }
    if !ran.exported.contains("LGWKS_WS_KEY=v0-ws-k-2\n") {
        return refuse("a main run that lost its layer no longer saves one");
    }
    Ok(())
}

#[test]
fn a_layer_with_no_record_lays_its_files_and_dates_no_source() -> Result<(), Failure> {
    // A layer from before the record existed, or one whose record was cut: its units are laid and
    // every source keeps the checkout's time, so everything rebuilds; the job still passes.
    let scratch = fixture("norecord", "ws", |_, _| Ok(()))?;
    let layer = make_layer(&scratch, &[(UNIT, vec![5; 16], CHECKOUT)], false)?;
    stamp_checkout(&scratch, &SOURCES)?;
    let ran = lay(&scratch, &layer, "v0-ws-k-1", "false")?;
    let laid = at(&scratch, "ws/target").join(UNIT).is_file();
    let times = [mtime(&at(&scratch, LIB))?, mtime(&at(&scratch, MAIN))?];
    fs::remove_dir_all(&scratch)?;
    if !ran.success || !laid || times.iter().any(|time| *time != CHECKOUT) {
        return refuse(format!("ok {}, laid {laid}, times {times:?}", ran.success));
    }
    Ok(())
}

/// Names a tracked source may carry that a shell or `touch` could mistake for something else.
const SOURCE_NAMES: [&str; 11] = [
    "sp ace.rs",
    "q'uote.rs",
    "st*r.rs",
    "br[a]ce.rs",
    "#hash.rs",
    "~tilde.rs",
    "$dollar.rs",
    "semi;colon.rs",
    "cafe\u{301}.rs",
    "a`b.rs",
    "-lead.rs",
];

#[test]
fn every_unchanged_source_is_dated_and_every_changed_one_is_not_whatever_its_name_is()
-> Result<(), Failure> {
    // A seed picks which of the oddly named sources the pull request edits; the lay must date
    // the others to 2000 and leave the edited ones at the checkout's time, and never fail.
    let scratch = fixture("names", "ws", |checkout, _| {
        for name in SOURCE_NAMES {
            fs::write(
                checkout.join("ws/alpha_core/src").join(name),
                format!("// {name}\n"),
            )?;
        }
        Ok(())
    })?;
    let layer = make_layer(&scratch, &[(UNIT, vec![1], CHECKOUT)], true)?;
    replay_sweep("odd source names", 8, |rng, trace| {
        git(&scratch, &["reset", "-q", "--hard"])?;
        let mut changed = BTreeSet::new();
        for name in SOURCE_NAMES {
            if rng.coin() {
                let path = at(&scratch, "ws/alpha_core/src").join(name);
                fs::write(path, format!("// {name}, edited\n"))?;
                changed.insert(name);
            }
        }
        git(&scratch, &["add", "-u"])?;
        for name in SOURCE_NAMES {
            set_time(&at(&scratch, "ws/alpha_core/src").join(name), CHECKOUT)?;
        }
        let ran = lay(&scratch, &layer, "v0-ws-k-1", "false")?;
        if !ran.success {
            return refuse(format!("the lay failed: {:?}", ran.stdout));
        }
        for name in SOURCE_NAMES {
            let old = mtime(&at(&scratch, "ws/alpha_core/src").join(name))? < Y2001;
            if old == changed.contains(name) {
                return refuse(format!(
                    "{name:?}: dated {old}, edited {}",
                    changed.contains(name)
                ));
            }
        }
        trace.record(&format!("{changed:?}"));
        Ok(())
    })?;
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn a_tracked_file_named_like_a_touch_option_does_not_fail_the_lay() -> Result<(), Failure> {
    // main tracks a file at the repository root named `-r` (an agent obeyed a name it was handed,
    // or a fixture was committed). Every path goes to touch after its options, so `-r` becomes
    // the option "use that file's time", touch refuses to mix it with `-t`, and every pull
    // request's lay fails for as long as the file lives.
    let scratch = fixture("dashname", "ws", |checkout, _| {
        fs::write(checkout.join("-r"), "x\n")?;
        Ok(())
    })?;
    let layer = make_layer(&scratch, &[(UNIT, vec![1], CHECKOUT)], true)?;
    stamp_checkout(&scratch, &SOURCES)?;
    let ran = lay(&scratch, &layer, "v0-ws-k-1", "false")?;
    let old = mtime(&at(&scratch, LIB))? < Y2001;
    fs::remove_dir_all(&scratch)?;
    if !ran.success || !old {
        return refuse(format!(
            "a file named -r: ok {}, dated {old}, said {:?}",
            ran.success, ran.stdout
        ));
    }
    Ok(())
}
