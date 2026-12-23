//! Seeded restarts of a renamed package against every place a release pins it.
//!
//! ADR 0052 renamed the runtime to `lgwks_runtime` and began it again at 0.1.0.
//! `cut` refuses a lower version, so the rename's scaffold pin, README row and
//! `context7.json` tag were typed by hand: the eighth change to those lines in
//! 14 days (break-fix judge, 2026-12-16), and CI went red on the scaffold pin.
//! `restart` is the writer for that case. The model: after a restart of one
//! seeded member to a seeded version, every pin of that member reads the new
//! version, every other pin keeps its bytes, the tree has no drift, a second
//! restart writes nothing, `cut` still refuses the same plan when it lowers, and
//! a restart of one member still refuses a second member that goes lower.

use std::collections::BTreeSet;
use std::error::Error;

use lgwks_deps::release_pins::{
    CutError, Release, Site, cut, drift, members_of, pins, read_tree, restart,
};

use crate::lock_fixture::Scratch;
use crate::replay::replayed;
use crate::seed::{Rng, Trace};
use crate::sim_release_cut::{lay_down, on_disk, run_binary};
use crate::sim_release_pins::committed;

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// How many restarts each run judges; each is text in memory, no disk.
const SEEDS: u64 = 256;

/// `version` as numbers, so a seed knows whether its plan lowers the member.
fn numbers(version: &str) -> Result<Vec<u64>, Box<dyn Error>> {
    Ok(version
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()?)
}

/// One seed's restart judged against the model; its trace is each moved pin.
fn one(sites: &[Site], members: &[Release], seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let width = u32::try_from(members.len())?;
    let at = usize::try_from(rng.below(width))?;
    let (name, from) = members.get(at).cloned().ok_or("a draw past the members")?;
    let to = format!("0.{}.{}", rng.below(4), rng.below(10));
    let plan = [(name.clone(), to.clone())];
    let after = restart(sites, &plan, &name)?;
    let moved: Vec<Release> = members
        .iter()
        .map(|member| {
            if member.0 == name {
                (name.clone(), to.clone())
            } else {
                member.clone()
            }
        })
        .collect();
    assert_eq!(
        drift(&after, &moved),
        BTreeSet::new(),
        "seed {seed}: {name} {to} leaves no site behind"
    );
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for (before, now) in sites.iter().zip(&after) {
        let (was, is) = (pins(before, members), pins(now, &moved));
        assert_eq!(
            was.len(),
            is.len(),
            "seed {seed}: {} keeps its pins",
            now.label()
        );
        for (old, new) in was.iter().zip(&is) {
            let want = if old.0 == name { &to } else { &old.1 };
            assert_eq!(
                (&new.0, &new.1),
                (&old.0, want),
                "seed {seed}: {}",
                now.label()
            );
            if old.0 == name {
                trace.record(&format!("{}: {} {}", now.label(), new.0, new.1));
            }
        }
    }
    let again = restart(&after, &plan, &name)?;
    assert!(
        again
            .iter()
            .map(Site::text)
            .eq(after.iter().map(Site::text)),
        "seed {seed}: a second restart writes nothing"
    );
    let cutting = cut(sites, &plan);
    if numbers(&to)? < numbers(&from)? {
        assert!(
            matches!(&cutting, Err(CutError::Downgrade { package, .. }) if *package == name),
            "seed {seed}: cut refuses {name} {from} -> {to}: {cutting:?}"
        );
    } else {
        let same = cutting?;
        assert!(
            same.iter().map(Site::text).eq(after.iter().map(Site::text)),
            "seed {seed}: a restart that does not lower is the cut"
        );
    }
    let step = usize::try_from(rng.below(width.saturating_sub(1)))?.saturating_add(1);
    let (other, kept) = at
        .saturating_add(step)
        .checked_rem(members.len())
        .and_then(|index| members.get(index))
        .cloned()
        .ok_or("a draw past the members")?;
    if numbers(&kept)? > numbers("0.0.0")? {
        let lowered = (other.clone(), "0.0.0".to_owned());
        let restarted = (name.clone(), to);
        let both = if rng.below(2) == 0 {
            [restarted, lowered]
        } else {
            [lowered, restarted]
        };
        let refused = restart(sites, &both, &name);
        assert!(
            matches!(&refused, Err(CutError::Downgrade { package, .. }) if *package == other),
            "seed {seed}: restarting {name} still refuses {other} {kept} -> 0.0.0: {refused:?}"
        );
        trace.record(&format!("held: {other} {kept}"));
    }
    Ok(trace.hash())
}

/// The committed tree agrees with its manifests, the renamed `lgwks_runtime` on
/// the 0.x line it restarted at included, and every seeded restart moves exactly the restarted
/// member's pins, with the same seed replaying to the same trace.
#[test]
fn sim_release_restart_moves_every_pin_of_a_renamed_package() -> TestResult {
    let (sites, members) = committed()?;
    assert_eq!(
        drift(&sites, &members),
        BTreeSet::new(),
        "every committed pin is its manifest's"
    );
    assert!(
        members
            .iter()
            .any(|member| member.0 == "lgwks_runtime" && member.1.starts_with("0.")),
        "the rename restarted lgwks_runtime on the 0.x line: {members:?}"
    );
    for seed in 0..SEEDS {
        let held = one(&sites, &members, seed)?;
        if replayed(seed) {
            assert_eq!(
                held,
                one(&sites, &members, seed)?,
                "seed {seed} replays to the same trace"
            );
        }
    }
    Ok(())
}

/// `--restart` names the one package a rename began again (ADR 0052). Alone, or
/// naming a package the plan does not move, it is a usage error; a second package
/// going lower beside it is refused; none of those moves a byte. Then it lowers
/// the named package and keeps every other one.
#[test]
fn release_pins_binary_restarts_only_the_named_package() -> TestResult {
    let scratch = Scratch::new("release-restart-binary")?;
    let root = scratch.path().join("repo");
    lay_down(&root)?;
    let untouched = on_disk(&root)?;
    for (arguments, code) in [
        (&["--restart"][..], 2),
        (&["--restart", "nope", "lgwks_runtime", "0.1.0"][..], 2),
        (
            &[
                "--restart",
                "lgwks_runtime",
                "lgwks_runtime",
                "0.1.0",
                "lgwks_std",
                "0.1.0",
            ][..],
            1,
        ),
        (&["lgwks_runtime", "0.1.0"][..], 1),
    ] {
        let refused = run_binary(&root, arguments)?;
        assert_eq!(refused.status.code(), Some(code), "{arguments:?}");
    }
    assert_eq!(
        on_disk(&root)?,
        untouched,
        "a refused restart moves nothing"
    );
    let restarted = run_binary(
        &root,
        &["--restart", "lgwks_runtime", "lgwks_runtime", "0.1.0"],
    )?;
    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8(restarted.stderr)?
    );
    let members = members_of(&read_tree(&root)?)?;
    assert!(
        members.contains(&("lgwks_runtime".to_owned(), "0.1.0".to_owned())),
        "the restarted package is not at 0.1.0: {members:?}"
    );
    assert!(
        members.contains(&("lgwks_std".to_owned(), "8.0.1".to_owned())),
        "a package the restart did not name moved: {members:?}"
    );
    Ok(())
}
