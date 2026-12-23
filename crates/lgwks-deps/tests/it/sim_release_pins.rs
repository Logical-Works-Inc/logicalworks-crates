//! Seeded drift against every place a release pins a crate's version.
//!
//! A cut moves one version through many sites: the member manifest, the
//! workspace dependency row, the README table, the `context7.json` tag, the two
//! pins `lgwks new` scaffolds and every lock that pins a member by path. The
//! break-fix judge counted the scaffold pin and the tag rewritten four times in
//! 14 days (2026-12-10), each cut typed by hand. The reference model is the
//! member manifests: every site names each member at its manifest version. The
//! saboteur drifts seeded pins in the sites' own text; the reader must name
//! exactly the drifted sites and nothing else, and the same seed replays to the
//! same trace. The reader is `lgwks_deps::release_pins`, the one the
//! `release-pins` writer cuts with (`sim_release_cut`).
//!
//! Source: the release of 2026-11-13 (#953), whose bench and fixture locks were
//! moved by hand, and the 2026-11-21 index that still tagged `lgwks_runtime-v8.4.0`
//! while the manifest carried 9.0.0.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

use lgwks_deps::release_pins::{Kind, Release, Site, drift, members_of, pins, read_tree, spelled};

use crate::replay::replayed;
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// How many drifted trees each run judges; each is text in memory, no disk.
const SEEDS: u64 = 1_024;

/// The committed sites and the member manifests.
pub(super) fn committed() -> Result<(Vec<Site>, Vec<Release>), Box<dyn Error>> {
    let sites = read_tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let members = members_of(&sites)?;
    Ok((sites, members))
}

/// One seed's drifted sites and the problems the model expects of them.
fn mutate(
    sites: &[Site],
    members: &[Release],
    rng: &mut Rng,
) -> Result<(Vec<Site>, BTreeSet<String>), Box<dyn Error>> {
    let mut drifted = sites.to_vec();
    let mut expected = BTreeSet::new();
    let mut touched = BTreeSet::new();
    let count = u32::try_from(drifted.len())?;
    for round in 0..rng.between(1, 3) {
        let pick = usize::try_from(rng.below(count))?;
        let site = drifted.get_mut(pick).ok_or("a draw past the sites")?;
        let held = pins(site, members);
        let width = u32::try_from(held.len())?;
        let Some((name, version)) = held.get(usize::try_from(rng.below(width))?).cloned() else {
            continue;
        };
        let Some(manifest) = members
            .iter()
            .find(|member| member.0 == name)
            .map(|member| &member.1)
        else {
            continue;
        };
        if !touched.insert((pick, name.clone())) {
            continue;
        }
        let moved = format!("{version}-drift{round}");
        let from =
            spelled(site.kind(), &name, &version).ok_or("a read pin the site cannot spell")?;
        let to = spelled(site.kind(), &name, &moved).ok_or("a read pin the site cannot spell")?;
        assert!(
            site.text().contains(&from),
            "{}: the pin of {name} is not spelled {from:?}",
            site.label()
        );
        *site = site.with_text(site.text().replacen(&from, &to, 1));
        expected.insert(format!(
            "{}: {name} {moved}, the manifest is {manifest}",
            site.label()
        ));
    }
    Ok((drifted, expected))
}

/// One seed judged against the model; its trace is the problems it named.
fn one(sites: &[Site], members: &[Release], seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let (drifted, expected) = mutate(sites, members, &mut rng)?;
    let found = drift(&drifted, members);
    assert_eq!(found, expected, "seed {seed}: the reader against the model");
    Ok(trace_of(seed, &found))
}

/// A seed's trace: the seed and the problems the reader named.
fn trace_of(seed: u64, found: &BTreeSet<String>) -> u64 {
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for problem in found {
        trace.record(problem);
    }
    trace.hash()
}

/// Every seed judged, and each `replayed` seed again, to the same trace.
fn replays(judge: impl Fn(u64) -> Result<u64, Box<dyn Error>>) -> TestResult {
    for seed in 0..SEEDS {
        let held = judge(seed)?;
        if replayed(seed) {
            assert_eq!(held, judge(seed)?, "seed {seed} replays to the same trace");
        }
    }
    Ok(())
}

/// Every committed site pins each member at its manifest version, and every
/// seeded drift of a manifest, workspace row, README row, tag, scaffold pin or
/// lock pin is named by the reader, alone, with the same seed replaying to the
/// same trace.
#[test]
fn sim_release_pins_every_site_moves_with_its_manifest() -> TestResult {
    let (sites, members) = committed()?;
    assert!(sites.len() > 6, "the sites are read: {}", sites.len());
    assert_eq!(
        drift(&sites, &members),
        BTreeSet::new(),
        "every committed pin is its manifest's"
    );
    replays(|seed| one(&sites, &members, seed))
}

/// Crate names a saboteur tags in the index; none is a member, and the first is
/// the crate absorbed into `lgwks_runtime` (kernel#850).
const FOREIGN: [&str; 3] = ["lgwks_kernel", "lgwks_std_extra", "tokio"];

/// The `previousVersions` opening a saboteur writes new entries after.
const INDEX_OPEN: &str = "\"previousVersions\": [";

/// One seed's index with foreign and doubled tags added, and the problems the
/// model expects of it.
fn sabotage_index(
    index: &Site,
    members: &[Release],
    rng: &mut Rng,
) -> Result<(Site, BTreeSet<String>), Box<dyn Error>> {
    let mut drifted = index.clone();
    let mut expected = BTreeSet::new();
    assert!(
        drifted.text().contains(INDEX_OPEN),
        "{}: no {INDEX_OPEN}",
        drifted.label()
    );
    for round in 0..rng.between(1, 3) {
        let tag = if rng.below(2) == 0 {
            let width = u32::try_from(FOREIGN.len())?;
            let name = FOREIGN
                .get(usize::try_from(rng.below(width))?)
                .ok_or("a draw past the foreign names")?;
            let tag = format!("{name}-v1.{round}.0");
            expected.insert(format!("{}: tag {tag} names no member", drifted.label()));
            tag
        } else {
            let width = u32::try_from(members.len())?;
            let member = members
                .get(usize::try_from(rng.below(width))?)
                .ok_or("a draw past the members")?;
            expected.insert(format!("{}: {} tagged twice", drifted.label(), member.0));
            format!("{}-v{}", member.0, member.1)
        };
        let entry = format!("{INDEX_OPEN}\n    {{\n      \"tag\": \"{tag}\"\n    }},");
        drifted = drifted.with_text(drifted.text().replacen(INDEX_OPEN, &entry, 1));
    }
    Ok((drifted, expected))
}

/// One seed of index sabotage judged against the model.
fn one_index(index: &Site, members: &[Release], seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let (drifted, expected) = sabotage_index(index, members, &mut rng)?;
    let found = drift(&[drifted], members);
    assert_eq!(
        found, expected,
        "seed {seed}: the index reader against the model"
    );
    Ok(trace_of(seed, &found))
}

/// Every cut rewrites the `context7.json` tags by hand, and the pin sim read
/// only the tags that name a member: a tag left for a crate that is gone, or a
/// second tag beside the moved one, kept the docs index on a release the
/// registry no longer serves. Each seeded foreign or doubled tag is named, alone.
#[test]
fn sim_context7_index_names_every_foreign_or_doubled_tag() -> TestResult {
    let (sites, members) = committed()?;
    let index = sites
        .iter()
        .find(|site| site.kind() == Kind::Context7)
        .ok_or("no context7.json site")?;
    assert_eq!(
        drift(std::slice::from_ref(index), &members),
        BTreeSet::new(),
        "the committed index tags each member once, at its manifest"
    );
    replays(|seed| one_index(index, &members, seed))
}
