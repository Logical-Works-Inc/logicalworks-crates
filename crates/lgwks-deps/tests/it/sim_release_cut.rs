//! The release cut, driven whole.
//!
//! The break-fix judge counted the `context7.json` tags and the `lgwks new` pins
//! rewritten 7 to 11 times in 14 days (2026-12-10): every cut was typed by hand
//! through nine kinds of site. `release-pins` cuts them from one command, and
//! this file holds the cut to a reference model: after a plan, every site pins
//! each member at its manifest, only version bytes moved, and a second run of the
//! plan moves nothing. The sites are the committed tree's, held in memory; the
//! saboteurs are a seeded plan (random members, major, minor or patch), a
//! fat-fingered plan, a hostile label, a write torn midway and a file past its
//! bound. Same seed, same trace.
//!
//! Source: the cuts of 2026-12-08 to 2026-12-15, `5c8d22b5`, `56184a6f`,
//! `dc4d5157`, each a hand edit of the same tag and pin lines.

use std::collections::BTreeSet;
use std::error::Error;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use lgwks_deps::release_pins::{
    CutError, Kind, Release, Site, cut, drift, files_under, members_of, pins, read_tree, spelled,
    write_tree,
};

use super::sim_release_pins::committed;
use crate::lock_fixture::Scratch;
use crate::replay::replayed;
use crate::seed::{Rng, Trace};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// How many seeded plans each run judges; each cuts the whole tree in memory.
const SEEDS: u64 = 128;

/// How a seeded plan raises a version.
#[derive(Clone, Copy)]
enum Step {
    Major,
    Minor,
    Patch,
}

/// The three numbers of `version`, refused when it holds another count.
fn parts(version: &str) -> Result<[u64; 3], Box<dyn Error>> {
    let numbers = version
        .split('.')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()?;
    let three = <[u64; 3]>::try_from(numbers)
        .map_err(|numbers| format!("{version} holds {} numbers, not 3", numbers.len()))?;
    Ok(three)
}

/// `version` raised by `step`, the lower parts reset.
fn raised(version: &str, step: Step) -> Result<String, Box<dyn Error>> {
    let [major, minor, patch] = parts(version)?;
    Ok(match step {
        Step::Major => format!("{}.0.0", major.saturating_add(1)),
        Step::Minor => format!("{major}.{}.0", minor.saturating_add(1)),
        Step::Patch => format!("{major}.{minor}.{}", patch.saturating_add(1)),
    })
}

/// One member raised by a drawn step.
fn drawn_bump(member: &Release, rng: &mut Rng) -> Result<Release, Box<dyn Error>> {
    let step = match rng.below(3) {
        0 => Step::Major,
        1 => Step::Minor,
        _ => Step::Patch,
    };
    Ok((member.0.clone(), raised(&member.1, step)?))
}

/// A random non-empty subset of the members, each raised by a drawn step.
fn seeded_plan(members: &[Release], rng: &mut Rng) -> Result<Vec<Release>, Box<dyn Error>> {
    let mut plan = Vec::new();
    for member in members {
        if rng.below(3) == 0 {
            plan.push(drawn_bump(member, rng)?);
        }
    }
    if plan.is_empty() {
        let width = u32::try_from(members.len())?;
        let pick = members
            .get(usize::try_from(rng.below(width))?)
            .ok_or("a draw past the members")?;
        plan.push(drawn_bump(pick, rng)?);
    }
    Ok(plan)
}

/// The manifest version of `name`.
fn version_of<'a>(members: &'a [Release], name: &str) -> Result<&'a str, Box<dyn Error>> {
    members
        .iter()
        .find(|member| member.0 == name)
        .map(|member| member.1.as_str())
        .ok_or_else(|| format!("{name} is no member").into())
}

/// The members once `plan` is cut.
fn moved(members: &[Release], plan: &[Release]) -> Vec<Release> {
    members
        .iter()
        .map(|member| match plan.iter().find(|step| step.0 == member.0) {
            Some(step) => step.clone(),
            None => member.clone(),
        })
        .collect()
}

/// What the model says the reader names once the manifests move and no site
/// does: every site that spells an old pin of a moved member. A manifest is
/// found through its own identity, since two crates may share a version.
fn named_by_old_pins(
    sites: &[Site],
    members: &[Release],
    plan: &[Release],
) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let mut expected = BTreeSet::new();
    for site in sites {
        for step in plan {
            let (name, to) = (&step.0, &step.1);
            let from = version_of(members, name)?;
            let held = if site.kind() == Kind::Manifest {
                pins(site, members).iter().any(|pin| pin.0 == *name)
            } else {
                match spelled(site.kind(), name, from) {
                    Some(old) => site.text().contains(&old),
                    None => false,
                }
            };
            if held {
                expected.insert(format!(
                    "{}: {name} {from}, the manifest is {to}",
                    site.label()
                ));
            }
        }
    }
    Ok(expected)
}

/// One seed: the plan is cut, and the cut is judged against the model.
fn one(sites: &[Site], members: &[Release], seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let plan = seeded_plan(members, &mut rng)?;
    let after_members = moved(members, &plan);
    // Before the cut, with the manifests moved: every pinned site is named.
    let before = drift(sites, &after_members);
    assert_eq!(
        before,
        named_by_old_pins(sites, members, &plan)?,
        "seed {seed}: the reader names every site that pins a moved member"
    );
    let after = cut(sites, &plan)?;
    assert_eq!(
        drift(&after, &after_members),
        BTreeSet::new(),
        "seed {seed}: no drift after the cut"
    );
    assert_eq!(
        members_of(&after)?,
        after_members,
        "seed {seed}: the manifests moved"
    );
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for step in &plan {
        trace.record(&format!("{} {}", step.0, step.1));
    }
    for problem in &before {
        trace.record(problem);
    }
    for (old, new) in sites.iter().zip(&after) {
        let touched = pins(old, members)
            .iter()
            .filter(|pin| plan.iter().any(|step| step.0 == pin.0))
            .count();
        let (was, now) = (old.text(), new.text());
        assert_eq!(was.lines().count(), now.lines().count(), "{}", old.label());
        let changed = was
            .lines()
            .zip(now.lines())
            .filter(|pair| pair.0 != pair.1)
            .count();
        assert_eq!(
            changed,
            touched,
            "seed {seed}: {} moves only pins",
            old.label()
        );
        if touched == 0 {
            assert_eq!(was, now, "seed {seed}: {} is untouched", old.label());
        } else {
            trace.record(old.label());
        }
    }
    // A second run of the same plan moves nothing.
    let again = cut(&after, &plan)?;
    for (first, second) in after.iter().zip(&again) {
        assert_eq!(
            first.text(),
            second.text(),
            "seed {seed}: {}",
            first.label()
        );
    }
    Ok(trace.hash())
}

/// Every seed judged, and each `replayed` seed again, to the same trace.
pub(crate) fn replays(judge: impl Fn(u64) -> Result<u64, Box<dyn Error>>) -> TestResult {
    for seed in 0..SEEDS {
        let held = judge(seed)?;
        if replayed(seed) {
            assert_eq!(held, judge(seed)?, "seed {seed} replays to the same trace");
        }
    }
    Ok(())
}

/// The committed tree agrees with its manifests (a drifted `context7.json` tag
/// or `lgwks new` pin fails here), and every seeded plan of random members and
/// steps moves every pin in one step, nothing else, and replays to one trace.
#[test]
fn sim_release_cut_moves_every_pin_in_one_step() -> TestResult {
    let (sites, members) = committed()?;
    assert_eq!(
        drift(&sites, &members),
        BTreeSet::new(),
        "every committed pin is its manifest's"
    );
    replays(|seed| one(&sites, &members, seed))
}

/// Version texts a fat finger types: none is plain `MAJOR.MINOR.PATCH`.
const BAD_VERSIONS: [&str; 13] = [
    "",
    "1",
    "1.2",
    "1.2.3.4",
    "01.2.3",
    "1.02.3",
    "1.2.x",
    "+1.2.3",
    "1.2.3-rc.1",
    "v1.2.3",
    "99999999999999999999.0.0",
    " 1.2.3",
    "1.2.3\n",
];

/// Names a fat finger types: none is a member.
const BAD_NAMES: [&str; 5] = ["lgwks_kernel", "tokio", "", "lgwks_std ", "LGWKS_STD"];

/// A version below `version`, or `None` for `0.0.0`.
fn lowered(version: &str) -> Result<Option<String>, Box<dyn Error>> {
    let [major, minor, patch] = parts(version)?;
    Ok(if patch > 0 {
        Some(format!("{major}.{minor}.{}", patch.saturating_sub(1)))
    } else if minor > 0 {
        Some(format!("{major}.{}.9", minor.saturating_sub(1)))
    } else if major > 0 {
        Some(format!("{}.9.9", major.saturating_sub(1)))
    } else {
        None
    })
}

/// One seed of fat-fingered plan: the exact refusal, and the same trace on replay.
fn one_bad_plan(sites: &[Site], members: &[Release], seed: u64) -> Result<u64, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let width = u32::try_from(members.len())?;
    let member = members
        .get(usize::try_from(rng.below(width))?)
        .ok_or("a draw past the members")?;
    let pick = |pool: &[&str], rng: &mut Rng| -> Result<String, Box<dyn Error>> {
        let at = usize::try_from(rng.below(u32::try_from(pool.len())?))?;
        Ok((*pool.get(at).ok_or("a draw past the pool")?).to_owned())
    };
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    match rng.below(4) {
        0 => {
            let name = pick(&BAD_NAMES, &mut rng)?;
            let refused = cut(sites, &[(name.clone(), "99.0.0".to_owned())]);
            assert!(
                matches!(refused, Err(CutError::NotMember { ref package }) if *package == name),
                "seed {seed}: {name:?} is no member: {refused:?}"
            );
        }
        1 => {
            let step = drawn_bump(member, &mut rng)?;
            let refused = cut(sites, &[step.clone(), step]);
            assert!(
                matches!(refused, Err(CutError::Twice { ref package }) if *package == member.0),
                "seed {seed}: {} is named twice: {refused:?}",
                member.0
            );
        }
        2 => {
            let text = pick(&BAD_VERSIONS, &mut rng)?;
            let refused = cut(sites, &[(member.0.clone(), text.clone())]);
            assert!(
                matches!(refused, Err(CutError::BadVersion { text: ref held }) if *held == text),
                "seed {seed}: {text:?} is no version: {refused:?}"
            );
        }
        _ => {
            let Some(below) = lowered(&member.1)? else {
                return Ok(trace.hash());
            };
            let refused = cut(sites, &[(member.0.clone(), below.clone())]);
            assert!(
                matches!(
                    refused,
                    Err(CutError::Downgrade { ref package, ref from, ref to })
                        if *package == member.0 && *from == member.1 && *to == below
                ),
                "seed {seed}: {below} is lower than {}: {refused:?}",
                member.1
            );
        }
    }
    trace.record(&member.0);
    Ok(trace.hash())
}

/// A plan the tree cannot take is refused before a byte moves, by the variant
/// that names why: a name that is no member, a package twice, a version that is
/// not three plain numbers (a sign, a leading zero, a pre-release, a `u64`
/// overflow) and a version below the manifest's.
#[test]
fn sim_release_cut_refuses_every_seeded_bad_plan() -> TestResult {
    let (sites, members) = committed()?;
    replays(|seed| one_bad_plan(&sites, &members, seed))
}

/// Two members and the sites that pin them, as a tiny tree on disk: decoys that
/// carry a moved version and must not move (a registry package of the same name,
/// a dependency table of another crate, a name that only begins like a member, a
/// `target/` lock).
fn mini_files() -> Vec<(&'static str, String)> {
    let manifest = |name: &str, version: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\n\n[dependencies]\n\
             decoy = {{ version = \"{version}\" }}\n\n[dependencies.other]\nversion = \"{version}\"\n"
        )
    };
    let lock = "version = 4\n\n[[package]]\nname = \"lgwks_runtime\"\nversion = \"13.0.1\"\n\
        dependencies = [\n \"lgwks_std 8.0.1\",\n \"other\",\n]\n\n\
        [[package]]\nname = \"lgwks_std\"\nversion = \"8.0.1\"\n\n\
        [[package]]\nname = \"lgwks_std\"\nversion = \"7.0.0\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"00\"\n\n\
        [[package]]\nname = \"other\"\nversion = \"1.0.0\"\ndependencies = [\n \"lgwks_std 7.0.0\",\n]\n";
    vec![
        ("crates/lgwks-std/Cargo.toml", manifest("lgwks_std", "8.0.1")),
        ("crates/lgwks-runtime/Cargo.toml", manifest("lgwks_runtime", "13.0.1")),
        (
            "crates/lgwks-deps/src/bin/lgwks/new.rs",
            "const BOT_VERSION: &str = \"13.0.1\";\n\nconst STD_VERSION: &str = \"8.0.1\";\n"
                .to_owned(),
        ),
        (
            "Cargo.toml",
            "[workspace.dependencies]\nlgwks_std = { version = \"8.0.1\", path = \"crates/lgwks-std\" }\n\
             lgwks_runtime = { version = \"13.0.1\", path = \"crates/lgwks-runtime\" }\n\
             lgwks_std_extra = { version = \"8.0.1\" }\n"
                .to_owned(),
        ),
        (
            "README.md",
            "| Crate | Version |\n|---|---|\n| `lgwks_std` | 8.0.1 | [docs.rs](x) |\n\
             | `lgwks_runtime` | 13.0.1 | [docs.rs](x) |\n"
                .to_owned(),
        ),
        (
            "context7.json",
            "{\n  \"previousVersions\": [\n    {\n      \"tag\": \"lgwks_std-v8.0.1\"\n    },\n    {\n      \"tag\": \"lgwks_runtime-v13.0.1\"\n    }\n  ]\n}\n"
                .to_owned(),
        ),
        ("Cargo.lock", lock.to_owned()),
        ("bench/Cargo.lock", lock.to_owned()),
        ("target/Cargo.lock", lock.to_owned()),
    ]
}

/// Writes `text` at `relative` under `root`, making the directories above it.
pub(crate) fn put(root: &Path, relative: &str, text: &str) -> TestResult {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(path, text)?)
}

/// Writes the mini tree under `root`.
pub(crate) fn lay_down(root: &Path) -> TestResult {
    for (relative, text) in mini_files() {
        put(root, relative, &text)?;
    }
    Ok(())
}

/// Every file of the mini tree as it is on disk now.
pub(crate) fn on_disk(root: &Path) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let mut held = Vec::new();
    for (relative, _) in mini_files() {
        held.push((
            relative.to_owned(),
            fs::read_to_string(root.join(relative))?,
        ));
    }
    Ok(held)
}

/// One seed of a write torn midway: a seeded half of the changed files reach the
/// disk, the process dies, and the same plan run again finishes the cut to the
/// tree a clean run writes.
fn one_torn_write(seed: u64) -> Result<u64, Box<dyn Error>> {
    let scratch = Scratch::new("release-cut-torn")?;
    let root = scratch.path().join("repo");
    lay_down(&root)?;
    let before = read_tree(&root)?;
    let mut rng = Rng::new(seed);
    let plan = seeded_plan(&members_of(&before)?, &mut rng)?;
    let clean = cut(&before, &plan)?;
    let mut torn = Vec::new();
    for (old, new) in before.iter().zip(&clean) {
        let reaches = rng.below(2) == 0;
        torn.push(if reaches { new.clone() } else { old.clone() });
    }
    write_tree(&root, &before, &torn)?;
    let reread = read_tree(&root)?;
    let finished = cut(&reread, &plan)?;
    let written = write_tree(&root, &reread, &finished)?;
    let settled = read_tree(&root)?;
    for (want, got) in clean.iter().zip(&settled) {
        assert_eq!(want.text(), got.text(), "seed {seed}: {}", want.label());
    }
    assert!(
        write_tree(&root, &settled, &cut(&settled, &plan)?)?.is_empty(),
        "seed {seed}: a finished cut writes nothing"
    );
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    for label in &written {
        trace.record(label);
    }
    Ok(trace.hash())
}

/// The cut dies after a seeded half of its writes (the plug is pulled), and
/// running the same plan again lands every file where a clean cut puts it.
#[test]
fn sim_release_cut_converges_after_a_torn_write() -> TestResult {
    for seed in 0..32 {
        assert_eq!(
            one_torn_write(seed)?,
            one_torn_write(seed)?,
            "seed {seed} replays to the same trace"
        );
    }
    Ok(())
}

/// Labels a hostile site list carries: none is a plain relative path.
const HOSTILE: [&str; 10] = [
    "../escape.txt",
    "a/../../escape.txt",
    "/escape.txt",
    "a//b",
    "a\\b",
    "c:x",
    "",
    ".",
    "./a",
    "a/",
];

/// One seed of hostile label: refused as `Outside`, and nothing is written.
fn one_hostile_label(seed: u64) -> Result<u64, Box<dyn Error>> {
    let scratch = Scratch::new("release-cut-label")?;
    let root = scratch.path().join("repo");
    fs::create_dir_all(&root)?;
    let mut rng = Rng::new(seed);
    let at = usize::try_from(rng.below(u32::try_from(HOSTILE.len())?))?;
    let tail = HOSTILE.get(at).ok_or("a draw past the labels")?;
    let label = if rng.below(2) == 0 {
        (*tail).to_owned()
    } else {
        format!("crates/{tail}")
    };
    let before = [Site::new(label.clone(), Kind::Readme, "old")];
    let after = [Site::new(label.clone(), Kind::Readme, "new")];
    let refused = write_tree(&root, &before, &after);
    assert!(
        matches!(refused, Err(CutError::Outside { .. })),
        "seed {seed}: {label:?} leaves the tree: {refused:?}"
    );
    let strays = files_under(scratch.path(), 4, |_| true, 1_000)?;
    assert!(strays.is_empty(), "seed {seed}: {label:?} wrote {strays:?}");
    let mut trace = Trace::new();
    trace.record_number("seed", seed);
    trace.record(&label);
    Ok(trace.hash())
}

/// A site list that names a path outside the tree writes nothing, whatever the
/// spelling: parent steps, an absolute path, an empty part, a backslash, a drive.
#[test]
fn sim_release_cut_write_tree_refuses_every_hostile_label() -> TestResult {
    for seed in 0..64 {
        assert_eq!(
            one_hostile_label(seed)?,
            one_hostile_label(seed)?,
            "seed {seed} replays to the same trace"
        );
    }
    Ok(())
}

/// The mini tree's sites, with each file read through the shipped reader.
fn mini_sites() -> Vec<Site> {
    let site = |label: &str, kind, text: &str| Site::new(label, kind, text);
    vec![
        site(
            "crates/a/Cargo.toml",
            Kind::Manifest,
            "[package]\nname = \"a\"\nversion = \"1.2.3\"\n",
        ),
        site(
            "crates/b/Cargo.toml",
            Kind::Manifest,
            "[package]\nname = \"b\"\nversion = \"4.5.6\"\n",
        ),
        site(
            "README.md",
            Kind::Readme,
            "| `a` | 1.2.3 |\n| `b` | 4.5.6 |\n",
        ),
    ]
}

/// A tree the cut cannot make agree with its manifests is refused whole, naming
/// each site: a member with no README row, a doubled and a foreign docs-index
/// tag, and manifests that name no package or one package twice.
#[test]
fn release_cut_refuses_a_tree_it_cannot_make_agree() -> TestResult {
    let step = [("a".to_owned(), "1.3.0".to_owned())];
    let mut sites = mini_sites();
    sites.pop();
    sites.push(Site::new("README.md", Kind::Readme, "| `a` | 1.2.3 |\n"));
    sites.push(Site::new(
        "context7.json",
        Kind::Context7,
        "\"tag\": \"a-v1.2.3\"\n\"tag\": \"a-v1.2.3\"\n\"tag\": \"b-v4.5.6\"\n\"tag\": \"gone-v1.0.0\"\n",
    ));
    let Err(CutError::Drift { problems }) = cut(&sites, &step) else {
        return Err("a tree that cannot agree was cut".into());
    };
    assert_eq!(
        problems,
        [
            "README.md: no pin of b",
            "context7.json: a tagged twice",
            "context7.json: tag gone-v1.0.0 names no member",
        ]
    );
    let bare = [Site::new(
        "crates/a/Cargo.toml",
        Kind::Manifest,
        "[lib]\nname = \"a\"\n",
    )];
    assert!(matches!(
        members_of(&bare),
        Err(CutError::NoPackage { ref label }) if label == "crates/a/Cargo.toml"
    ));
    let first = mini_sites()
        .into_iter()
        .next()
        .ok_or("the mini tree has no site")?;
    let twice = [first.clone(), first];
    assert!(matches!(
        members_of(&twice),
        Err(CutError::Twice { ref package }) if package == "a"
    ));
    Ok(())
}

/// A file past the read bound is refused and read again once it shrinks; a walk
/// past its entry bound is refused and finishes under a larger one, never
/// entering `target/`.
#[test]
fn release_cut_bounds_refuse_and_recover() -> TestResult {
    let scratch = Scratch::new("release-cut-bounds")?;
    let root = scratch.path().join("repo");
    lay_down(&root)?;
    let big = root.join("bench/Cargo.lock");
    let small = fs::read_to_string(&big)?;
    fs::write(&big, "#".repeat(8_388_609))?;
    assert!(matches!(
        read_tree(&root),
        Err(CutError::TooLarge {
            limit: 8_388_608,
            ..
        })
    ));
    fs::write(&big, small)?;
    assert_eq!(read_tree(&root)?.len(), 8);
    let refused = files_under(&root, 6, |name| name == "Cargo.lock", 3);
    assert!(
        matches!(refused, Err(CutError::TooMany { limit: 3, .. })),
        "{refused:?}"
    );
    let found = files_under(&root, 6, |name| name == "Cargo.lock", 1_000)?;
    let names: Vec<_> = found
        .iter()
        .filter_map(|path| path.strip_prefix(&root).ok())
        .map(|path| path.display().to_string())
        .collect();
    assert_eq!(names, ["Cargo.lock", "bench/Cargo.lock"]);
    Ok(())
}

/// Runs the shipped binary at `root` with `arguments`, from `root` itself, so a
/// run that lost its `--root` could reach nothing of the repository.
pub(crate) fn run_binary<S: AsRef<OsStr>>(
    root: &Path,
    arguments: &[S],
) -> Result<std::process::Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_release-pins"))
        .current_dir(root)
        .arg("--root")
        .arg(root)
        .args(arguments)
        .output()?)
}

/// The shipped `release-pins` binary cuts a tree from one command and a second
/// run writes nothing; decoys that share a moved version stay; a lower version,
/// a package with no version and no arguments are refused and move nothing.
#[test]
fn release_pins_binary_cuts_a_tree_in_one_command() -> TestResult {
    let scratch = Scratch::new("release-cut-binary")?;
    let root = scratch.path().join("repo");
    lay_down(&root)?;
    let untouched = on_disk(&root)?;
    let cut_run = run_binary(&root, &["lgwks_std", "8.1.0", "lgwks_runtime", "13.1.0"])?;
    let stdout = String::from_utf8(cut_run.stdout)?;
    assert!(cut_run.status.success(), "{stdout}");
    assert!(
        stdout.ends_with("release-pins: 8 file(s) written\n"),
        "{stdout}"
    );
    let cut_tree = on_disk(&root)?;
    for (was, now) in untouched.iter().zip(&cut_tree) {
        let moves = !was.0.starts_with("target/");
        assert_eq!(was.1 != now.1, moves, "{}", was.0);
    }
    let lock = fs::read_to_string(root.join("Cargo.lock"))?;
    assert!(lock.contains("name = \"lgwks_std\"\nversion = \"8.1.0\"\n\n"));
    assert!(lock.contains("\"lgwks_std 8.1.0\""));
    assert!(lock.contains("version = \"7.0.0\"\nsource"));
    assert!(lock.contains("\"lgwks_std 7.0.0\""));
    let manifest = fs::read_to_string(root.join("crates/lgwks-std/Cargo.toml"))?;
    assert!(manifest.contains("version = \"8.1.0\"\n\n[dependencies]"));
    assert!(manifest.contains("decoy = { version = \"8.0.1\" }"));
    assert!(manifest.ends_with("[dependencies.other]\nversion = \"8.0.1\"\n"));
    let workspace = fs::read_to_string(root.join("Cargo.toml"))?;
    assert!(workspace.contains("lgwks_std_extra = { version = \"8.0.1\" }"));
    let sites = read_tree(&root)?;
    assert_eq!(drift(&sites, &members_of(&sites)?), BTreeSet::new());
    let again = run_binary(&root, &["lgwks_std", "8.1.0", "lgwks_runtime", "13.1.0"])?;
    assert!(again.status.success());
    assert_eq!(
        String::from_utf8(again.stdout)?,
        "release-pins: 0 file(s) written\n"
    );
    for arguments in [
        &["lgwks_std", "8.0.9"][..],
        &["lgwks_std", "8.2.0", "nope", "1.0.0"][..],
        &["lgwks_std", "8.2"][..],
    ] {
        let refused = run_binary(&root, arguments)?;
        assert_eq!(refused.status.code(), Some(1), "{arguments:?}");
    }
    for arguments in [&[][..], &["lgwks_std"][..]] {
        let refused = run_binary(&root, arguments)?;
        assert_eq!(refused.status.code(), Some(2), "{arguments:?}");
        assert!(String::from_utf8(refused.stderr)?.contains("usage: release-pins"));
    }
    assert_eq!(on_disk(&root)?, cut_tree, "a refused plan moves nothing");
    Ok(())
}

/// How many path packages the large lock holds, each naming the moved member.
const LARGE_LOCK: usize = 20_000;

/// A lock of twenty thousand path packages is read, cut and read back in one
/// linear pass each: every package names the moved member by `"name version"`,
/// as a lock that holds two versions of it does, so a scan of the packages per
/// entry would take 4 x 10^8 comparisons.
#[test]
fn release_cut_a_lock_of_twenty_thousand_packages_is_cut_linearly() -> TestResult {
    let mut lock =
        String::from("version = 4\n\n[[package]]\nname = \"core\"\nversion = \"1.0.0\"\n");
    for index in 0..LARGE_LOCK {
        write!(
            lock,
            "\n[[package]]\nname = \"leaf{index}\"\nversion = \"0.1.0\"\ndependencies = [\n \"core 1.0.0\",\n]\n"
        )?;
    }
    let manifest = "[package]\nname = \"core\"\nversion = \"1.0.0\"\n";
    let before = [
        Site::new("crates/core/Cargo.toml", Kind::Manifest, manifest),
        Site::new("Cargo.lock", Kind::Lock, lock),
    ];
    let after = cut(&before, &[("core".to_owned(), "1.0.1".to_owned())])?;
    let lock = after.last().ok_or("the lock was dropped")?.text();
    assert_eq!(lock.matches("\"core 1.0.1\"").count(), LARGE_LOCK);
    assert!(!lock.contains("1.0.0"));
    Ok(())
}
