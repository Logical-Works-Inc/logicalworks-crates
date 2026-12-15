//! Seeded drift between the docs index and what docs.rs documents.
//!
//! `context7.json` tags every member at its manifest version, and the docs.rs
//! lane documents a member only when its manifest declares
//! `[package.metadata.docs.rs]`. `lgwks_search` 0.1.0 was indexed and uploaded
//! without that table, so no lane rendered its docs before the upload and
//! docs.rs failed on five links a file split had moved (2026-12-15). The
//! reference model is the member manifests: each member is tagged at its
//! manifest version and declares the table. The saboteur drops seeded tables
//! and drifts seeded tags in the sites' own text; the reader must name exactly
//! those members and nothing else, and the same seed replays to the same trace.

use std::collections::BTreeSet;
use std::error::Error;

use super::agent_start_page::{CRATES, identity, page};
use super::changelog_rows::context7_tags;
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// How many drifted trees each run judges; each is text in memory, no disk.
const SEEDS: u64 = 1_024;

/// One seed's drifted members, drifted index and the problems the model expects.
type Drift = (Vec<Member>, String, BTreeSet<String>);

/// Members the docs.rs lane cannot document yet, each with its issue: every
/// example block of lgwks_auth holds only a comment, which rustdoc refuses (#1292).
const PENDING: [&str; 1] = ["lgwks_auth"];

/// The table a manifest declares for docs.rs and the docs.rs lane.
const DOCS_TABLE: &str = "[package.metadata.docs.rs]";

/// One member: its name, its manifest version and its manifest text.
#[derive(Clone)]
struct Member {
    name: String,
    version: String,
    manifest: String,
}

/// The committed members and the committed docs index.
fn committed() -> Result<(Vec<Member>, String), Box<dyn Error>> {
    let mut members = Vec::new();
    for directory in CRATES {
        let (name, version) = identity(directory)?;
        let manifest = page(&format!("crates/{directory}/Cargo.toml"))?;
        members.push(Member {
            name,
            version,
            manifest,
        });
    }
    Ok((members, page("context7.json")?))
}

/// Every member the index and the manifests leave undocumented, with the reason.
fn undocumented(members: &[Member], index: &str) -> BTreeSet<String> {
    let tags = context7_tags(index);
    let mut found = BTreeSet::new();
    for member in members {
        let tag = format!("{}-v{}", member.name, member.version);
        if !tags.contains(&tag.as_str()) {
            found.insert(format!("{}: no tag {tag}", member.name));
        }
        let declared = member
            .manifest
            .lines()
            .any(|line| line.trim() == DOCS_TABLE);
        if !declared && !PENDING.contains(&member.name.as_str()) {
            found.insert(format!("{}: no {DOCS_TABLE}", member.name));
        }
    }
    found
}

/// One seed's drifted members and index, and the problems the model expects.
fn mutate(members: &[Member], index: &str, rng: &mut Rng) -> Result<Drift, Box<dyn Error>> {
    let mut drifted = members.to_vec();
    let mut text = index.to_owned();
    let mut expected = BTreeSet::new();
    let count = u32::try_from(drifted.len())?;
    for round in 0..rng.between(1, 3) {
        let member = drifted
            .get_mut(usize::try_from(rng.below(count))?)
            .ok_or("a draw past the members")?;
        if rng.below(2) == 0 {
            let tag = format!("\"tag\": \"{}-v{}\"", member.name, member.version);
            if !text.contains(&tag) {
                continue;
            }
            text = text.replacen(
                &tag,
                &format!(
                    "\"tag\": \"{}-v{}-drift{round}\"",
                    member.name, member.version
                ),
                1,
            );
            expected.insert(format!(
                "{}: no tag {}-v{}",
                member.name, member.name, member.version
            ));
        } else if !PENDING.contains(&member.name.as_str()) {
            let kept: Vec<&str> = member
                .manifest
                .lines()
                .filter(|line| line.trim() != DOCS_TABLE)
                .collect();
            member.manifest = kept.join("\n");
            expected.insert(format!("{}: no {DOCS_TABLE}", member.name));
        }
    }
    Ok((drifted, text, expected))
}

/// One seed judged against the model; its trace is the problems it named.
fn one(members: &[Member], index: &str, seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let (drifted, text, expected) = mutate(members, index, &mut rng)?;
    let found = undocumented(&drifted, &text);
    assert_eq!(found, expected, "seed {seed}: the reader against the model");
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for problem in &found {
        trace.record(problem);
    }
    Ok(trace.hash())
}

/// Every committed member is tagged at its manifest version and declares the
/// docs.rs table, and every seeded dropped table or drifted tag is named by the
/// reader, alone, with the same seed replaying to the same trace.
#[test]
fn sim_every_indexed_member_is_documented_by_the_docs_rs_lane() -> TestResult {
    let (members, index) = committed()?;
    let held = undocumented(&members, &index);
    assert!(held.is_empty(), "the committed tree: {held:?}");
    for seed in 0..SEEDS {
        assert_eq!(
            one(&members, &index, seed)?,
            one(&members, &index, seed)?,
            "seed {seed} replays to the same trace"
        );
    }
    Ok(())
}
