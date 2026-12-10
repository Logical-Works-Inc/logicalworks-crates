//! Seeded drift against every place a release pins a crate's version.
//!
//! A cut moves one version through many hand-edited sites: the workspace
//! dependency row, the README table, the `context7.json` tag, the two pins
//! `lgwks new` scaffolds and every lock that pins a member by path. The
//! break-fix judge counted the scaffold pin and the tag rewritten four times in
//! 14 days (2026-12-10), each cut typed by hand. The reference model is the
//! member manifests: every site names each member at its manifest version. The
//! saboteur drifts seeded pins in the sites' own text; the reader must name
//! exactly the drifted sites and nothing else, and the same seed replays to the
//! same trace.
//!
//! Source: the release of 2026-11-13 (#953), whose bench and fixture locks were
//! moved by hand, and the 2026-11-21 index that still tagged `lgwks_bot-v8.4.0`
//! while the manifest carried 9.0.0.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::Path;

use super::agent_start_page::{CRATES, identity, page};
use super::changelog_rows::{context7_tags, locks_under, path_pins};
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// A member and its manifest version, or a site's pin of one.
type Release = (String, String);

/// How many drifted trees each run judges; each is text in memory, no disk.
const SEEDS: u64 = 1_024;

/// The scaffold's pins, by constant and the member each one names.
const SCAFFOLD_PINS: [(&str, &str); 2] =
    [("BOT_VERSION", "lgwks_bot"), ("STD_VERSION", "lgwks_std")];

/// How a site writes its pins.
#[derive(Clone, Copy)]
enum Kind {
    /// `name = { version = "v", path = ... }` rows of the root manifest.
    Workspace,
    /// `` | `name` | v | `` rows of the README table.
    Readme,
    /// `"tag": "name-vV"` entries of `context7.json`.
    Context7,
    /// `const NAME: &str = "v";` lines of the `lgwks new` scaffold.
    Scaffold,
    /// `[[package]]` blocks of a lock with no `source`.
    Lock,
}

/// One pin site: where it is, how it writes a pin, and its text.
#[derive(Clone)]
struct Site {
    label: String,
    kind: Kind,
    text: String,
}

/// The value between `prefix` and `suffix` on `line`, when both match.
fn between<'a>(line: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    line.strip_prefix(prefix)?
        .split_once(suffix)
        .map(|(value, _)| value)
}

/// Every (member, version) pin `site` writes, read as a release reads it.
fn pins(site: &Site, members: &[Release]) -> Vec<Release> {
    let mut found = Vec::new();
    match site.kind {
        Kind::Lock => found = path_pins(&site.text),
        Kind::Context7 => {
            for tag in context7_tags(&site.text) {
                for member in members {
                    let name = &member.0;
                    if let Some(version) = tag.strip_prefix(&format!("{name}-v")) {
                        found.push((name.clone(), version.to_owned()));
                    }
                }
            }
        }
        Kind::Workspace | Kind::Readme => {
            for line in site.text.lines() {
                for member in members {
                    let name = &member.0;
                    let held = match site.kind {
                        Kind::Workspace => {
                            between(line, &format!("{name} = {{ version = \""), "\"")
                        }
                        _ => between(line, &format!("| `{name}` | "), " |"),
                    };
                    if let Some(version) = held {
                        found.push((name.clone(), version.to_owned()));
                    }
                }
            }
        }
        Kind::Scaffold => {
            for (constant, name) in SCAFFOLD_PINS {
                let held = site
                    .text
                    .lines()
                    .find_map(|line| between(line, &format!("const {constant}: &str = \""), "\";"));
                if let Some(version) = held {
                    found.push((name.to_owned(), version.to_owned()));
                }
            }
        }
    }
    found
}

/// A pin as its site's text spells it, for the saboteur to drift; `None` for a
/// member the scaffold does not pin.
fn spelled(kind: Kind, name: &str, version: &str) -> Option<String> {
    Some(match kind {
        Kind::Workspace => format!("{name} = {{ version = \"{version}\""),
        Kind::Readme => format!("| `{name}` | {version} |"),
        Kind::Context7 => format!("\"tag\": \"{name}-v{version}\""),
        Kind::Lock => format!("name = \"{name}\"\nversion = \"{version}\""),
        Kind::Scaffold => {
            let pin = SCAFFOLD_PINS.iter().find(|pin| pin.1 == name)?;
            format!("const {}: &str = \"{version}\";", pin.0)
        }
    })
}

/// Every pin of every site that names a member at another version than its
/// manifest, and every member a site must pin and does not.
fn drift(sites: &[Site], members: &[Release]) -> BTreeSet<String> {
    let mut problems = BTreeSet::new();
    for site in sites {
        let held = pins(site, members);
        for pin in &held {
            let (name, version) = (&pin.0, &pin.1);
            if let Some(member) = members.iter().find(|member| member.0 == *name)
                && *version != member.1
            {
                problems.insert(format!(
                    "{}: {name} {version}, the manifest is {}",
                    site.label, member.1
                ));
            }
        }
        // The README table and the docs index list every member; the root
        // manifest and the locks pin only the members they use.
        let required: Vec<&str> = match site.kind {
            Kind::Readme | Kind::Context7 => {
                members.iter().map(|member| member.0.as_str()).collect()
            }
            Kind::Scaffold => SCAFFOLD_PINS.iter().map(|pin| pin.1).collect(),
            Kind::Workspace | Kind::Lock => Vec::new(),
        };
        for name in required {
            if !held.iter().any(|pin| pin.0 == name) {
                problems.insert(format!("{}: no pin of {name}", site.label));
            }
        }
    }
    problems
}

/// The committed sites and the member manifests.
fn committed() -> Result<(Vec<Site>, Vec<Release>), Box<dyn Error>> {
    let members = CRATES
        .iter()
        .map(|directory| identity(directory))
        .collect::<Result<Vec<_>, _>>()?;
    let mut sites = Vec::new();
    let named = [
        ("Cargo.toml", Kind::Workspace),
        ("README.md", Kind::Readme),
        ("context7.json", Kind::Context7),
        ("crates/lgwks-deps/src/bin/lgwks/new.rs", Kind::Scaffold),
    ];
    for site in named {
        sites.push(Site {
            label: site.0.to_owned(),
            kind: site.1,
            text: page(site.0)?,
        });
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut locks = Vec::new();
    locks_under(&root, 6, &mut locks)?;
    locks.sort();
    for lock in locks {
        let label = lock.strip_prefix(&root)?.display().to_string();
        sites.push(Site {
            label,
            kind: Kind::Lock,
            text: fs::read_to_string(&lock)?,
        });
    }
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
        let from = spelled(site.kind, &name, &version).ok_or("a read pin the site cannot spell")?;
        let to = spelled(site.kind, &name, &moved).ok_or("a read pin the site cannot spell")?;
        assert!(
            site.text.contains(&from),
            "{}: the pin of {name} is not spelled {from:?}",
            site.label
        );
        site.text = site.text.replacen(&from, &to, 1);
        expected.insert(format!(
            "{}: {name} {moved}, the manifest is {manifest}",
            site.label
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
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for problem in &found {
        trace.record(problem);
    }
    Ok(trace.hash())
}

/// Every committed site pins each member at its manifest version, and every
/// seeded drift of a workspace row, README row, tag, scaffold pin or lock pin is
/// named by the reader, alone, with the same seed replaying to the same trace.
#[test]
fn sim_release_pins_every_site_moves_with_its_manifest() -> TestResult {
    let (sites, members) = committed()?;
    assert!(sites.len() > 6, "the sites are read: {}", sites.len());
    assert_eq!(
        drift(&sites, &members),
        BTreeSet::new(),
        "every committed pin is its manifest's"
    );
    for seed in 0..SEEDS {
        let first = one(&sites, &members, seed)?;
        let again = one(&sites, &members, seed)?;
        assert_eq!(first, again, "seed {seed} replays to the same trace");
    }
    Ok(())
}
