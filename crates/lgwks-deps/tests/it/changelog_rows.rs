//! Holds `CHANGELOG.md` to the manifests (`docs/releasing.md` §3).
//!
//! A release commit moves the versions, and its changelog row is typed by hand
//! beside them. The README table has had a test since the 2026-11-08 audit; the
//! changelog had none, so a cut that forgot its row, or named a version the
//! manifest does not carry, still passed the suite (release of 2026-11-13).
//! The governance ledger's newest part is named the same way, in two indexes.

use std::error::Error;
use std::fs;

use lgwks_deps::release_pins::{context7_tags, files_under, path_pins};

use super::agent_start_page::{CRATES, identity, page};

/// The most directory entries a file walk over this repository may visit.
const WALK_LIMIT: usize = 200_000;

type TestResult = Result<(), Box<dyn Error>>;

/// A crate name and the version a row or a manifest gives it.
type Release = (String, String);

/// One release row of `CHANGELOG.md`.
pub(crate) struct Row {
    /// The crates the row names, each with its version.
    pub(crate) released: Vec<Release>,
    /// The row's notes page, as written.
    link: Option<String>,
}

/// One release row, such as
/// `- lgwks_std 4.1.2 / lgwks_deps 7.1.0 - 2026-11-13: [notes](docs/changelog/x.md)`.
pub(crate) fn release_row(row: &str) -> Option<Row> {
    let body = row.strip_prefix("- ")?;
    let (released, rest) = body.split_once(" - ")?;
    let released = released
        .split(" / ")
        .filter_map(|pair| pair.split_once(' '))
        .map(|(name, version)| (name.to_owned(), version.to_owned()))
        .collect();
    let link = rest
        .split_once("](")
        .and_then(|(_, target)| target.split_once(')'))
        .map(|(target, _)| target.to_owned());
    Some(Row { released, link })
}

/// The rows under `## Releases, newest first`, newest first.
pub(crate) fn release_rows(changelog: &str) -> Vec<&str> {
    changelog
        .lines()
        .skip_while(|line| *line != "## Releases, newest first")
        .skip(1)
        .filter(|line| line.starts_with("- "))
        .collect()
}

/// Every version a manifest carries was released under a changelog row.
#[test]
fn every_manifest_version_has_a_changelog_row() -> TestResult {
    let changelog = page("CHANGELOG.md")?;
    let released: Vec<Release> = release_rows(&changelog)
        .into_iter()
        .filter_map(release_row)
        .flat_map(|row| row.released)
        .collect();
    for directory in CRATES {
        let manifest = identity(directory)?;
        assert!(
            released.contains(&manifest),
            "CHANGELOG.md has no release row naming {} {}",
            manifest.0,
            manifest.1
        );
    }
    Ok(())
}

/// The newest row names only manifest versions and links a page that exists,
/// and `lgwks new` pins the versions the manifests carry: no test read its
/// two pins, so a cut that missed them scaffolded the last release.
#[test]
fn the_newest_changelog_row_is_the_manifests() -> TestResult {
    let changelog = page("CHANGELOG.md")?;
    let newest = release_rows(&changelog)
        .first()
        .copied()
        .ok_or("CHANGELOG.md has no release row")?;
    let row = release_row(newest).ok_or("the newest row is not a release row")?;
    assert!(
        !row.released.is_empty(),
        "the newest row names no crate: {newest}"
    );
    let manifests = CRATES
        .iter()
        .map(|directory| identity(directory))
        .collect::<Result<Vec<Release>, _>>()?;
    for release in &row.released {
        assert!(
            manifests.contains(release),
            "the newest row names {} {}, which no manifest carries",
            release.0,
            release.1
        );
    }
    let link = row.link.ok_or("the newest row links no notes page")?;
    let notes = page(&link)
        .map_err(|cause| format!("the newest row links {link}, which is unreadable: {cause}"))?;
    // A notes page copied from the last cut and left untitled read as this
    // release's notes: its title, or one heading (a governance ledger entry,
    // since notes pages left docs/changelog on 2026-12-14), names each crate
    // and version the row does.
    let headings: Vec<&str> = notes
        .lines()
        .filter(|line| line.starts_with("# ") || line.starts_with("## "))
        .collect();
    if headings.is_empty() {
        return Err(format!("{link} has no heading").into());
    }
    for release in &row.released {
        let named = format!("{} {}", release.0, release.1);
        assert!(
            headings.iter().any(|heading| heading.contains(&named)),
            "no heading of {link} names {named}: {headings:?}"
        );
    }
    let scaffold = page("crates/lgwks-deps/src/bin/lgwks/new.rs")?;
    for (constant, package) in [
        ("BOT_VERSION", "lgwks_runtime"),
        ("STD_VERSION", "lgwks_std"),
    ] {
        let prefix = format!("const {constant}: &str = \"");
        let pinned = scaffold
            .lines()
            .find_map(|line| line.strip_prefix(prefix.as_str()))
            .and_then(|rest| rest.strip_suffix("\";"))
            .ok_or_else(|| format!("lgwks new has no {constant}"))?;
        assert!(
            manifests.contains(&(package.to_owned(), pinned.to_owned())),
            "lgwks new pins {package} {pinned}, which no manifest carries"
        );
    }
    Ok(())
}

/// The newest release row's crates are the tags `context7.json` lists: the
/// release skill moves them by hand, and no test read them, so a cut that
/// forgot them left the docs index on the previous release.
#[test]
fn context7_tags_the_newest_release() -> TestResult {
    let changelog = page("CHANGELOG.md")?;
    let newest = release_rows(&changelog)
        .first()
        .copied()
        .ok_or("CHANGELOG.md has no release row")?;
    let row = release_row(newest).ok_or("the newest row is not a release row")?;
    let context7 = page("context7.json")?;
    let tags = context7_tags(&context7);
    for release in &row.released {
        let tag = format!("{}-v{}", release.0, release.1);
        assert!(
            tags.contains(&tag.as_str()),
            "context7.json lists no tag {tag}"
        );
    }
    // Every manifest version is tagged too, one tag per crate. The newest row
    // alone let a crate that did not move in that cut keep an older tag: on
    // 2026-11-21 the index named `lgwks_runtime-v8.4.0` and `drishti-v0.1.5` while
    // the manifests carried 9.0.0 and 0.2.0.
    for directory in CRATES {
        let (name, version) = identity(directory)?;
        let tag = format!("{name}-v{version}");
        assert!(
            tags.contains(&tag.as_str()),
            "context7.json lists no tag {tag}, the manifest version"
        );
        let prefix = format!("{name}-v");
        let of_crate = tags.iter().filter(|held| held.starts_with(&prefix)).count();
        assert_eq!(
            of_crate, 1,
            "context7.json lists {of_crate} tags for {name}, not one"
        );
    }
    Ok(())
}

/// The tag reader keeps the `tag` lines and skips every other line.
#[test]
fn a_context7_tag_is_read_and_other_lines_are_not() {
    let json = "{\n  \"previousVersions\": [\n    {\n      \"tag\": \"lgwks_std-v4.2.1\"\n    }\n  ],\n  \"projectTitle\": \"x\"\n}\n";
    assert_eq!(context7_tags(json), ["lgwks_std-v4.2.1"]);
}

/// The row reader takes a row apart as a reader does, and refuses prose.
#[test]
fn a_release_row_reads_as_its_pairs_and_its_link() -> TestResult {
    let line = "- lgwks_std 4.1.2 / lgwks_deps 7.1.0 - 2026-11-13: [notes](docs/changelog/19.md)";
    let row = release_row(line).ok_or("a release row was not read")?;
    assert_eq!(
        row.released,
        [
            ("lgwks_std".to_owned(), "4.1.2".to_owned()),
            ("lgwks_deps".to_owned(), "7.1.0".to_owned())
        ]
    );
    assert_eq!(row.link.as_deref(), Some("docs/changelog/19.md"));
    assert!(release_row("All notable changes are recorded here.").is_none());
    let rows =
        release_rows("# Changelog\n\n- not a release\n## Releases, newest first\n\n- a 1 - d\n");
    assert_eq!(rows, ["- a 1 - d"]);
    Ok(())
}

/// The newest `docs/governance/ledger-<date>.md` part, by its dated name.
fn newest_ledger_part() -> Result<String, Box<dyn Error>> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/governance");
    let mut newest: Option<String> = None;
    for entry in fs::read_dir(directory)? {
        let raw = entry?.file_name();
        let name = raw
            .to_str()
            .ok_or_else(|| format!("ledger name {raw:?} is not UTF-8"))?
            .to_owned();
        let is_part = name.starts_with("ledger-") && name.ends_with(".md");
        if is_part && newest.as_ref().is_none_or(|held| name > *held) {
            newest = Some(name);
        }
    }
    newest.ok_or_else(|| "docs/governance holds no ledger part".into())
}

/// A ledger entry goes at the top of the newest part, so both indexes must name
/// it first: `GOVERNANCE.md` §5 and the one "newest part" row of `docs/README.md`.
#[test]
fn both_indexes_name_the_newest_ledger_part_first() -> TestResult {
    let newest = newest_ledger_part()?;
    let link = format!("](docs/governance/{newest})");
    let governance = page("GOVERNANCE.md")?;
    let section = governance
        .lines()
        .find(|line| line.starts_with("| 5 |"))
        .ok_or("GOVERNANCE.md has no §5 row")?;
    let first = section
        .find("](docs/governance/ledger-")
        .ok_or("the §5 row links no ledger part")?;
    assert_eq!(
        section.get(first..first + link.len()),
        Some(link.as_str()),
        "GOVERNANCE.md §5 does not list {newest} first"
    );
    let readme = page("docs/README.md")?;
    let marked: Vec<&str> = readme
        .lines()
        .filter(|line| line.contains("the newest part"))
        .collect();
    assert_eq!(
        marked.len(),
        1,
        "docs/README.md marks {} newest parts",
        marked.len()
    );
    assert!(
        marked
            .iter()
            .all(|line| line.contains(&format!("(governance/{newest})"))),
        "docs/README.md marks another part than {newest} as the newest"
    );
    Ok(())
}

/// A release is recorded: the notes page the newest changelog row links names
/// every crate and version of the row, and its newest entry lists receipts. A
/// cut with no notes still passed the suite (Director 2026-11-14: "DOCS,
/// GOVERNANCE AND RELEASE ISNT UPDATED"). The page is a ledger part or a
/// section of `CHANGELOG.md`, since a new ledger part is a doc the estate does
/// not keep (Director 2026-12-14). In `CHANGELOG.md` the notes are the section
/// whose heading names every pair of the row, so an older release's section
/// and its receipts never stand in for the newest.
#[test]
fn the_newest_release_notes_name_the_release_and_its_receipts() -> TestResult {
    let changelog = page("CHANGELOG.md")?;
    let newest = release_rows(&changelog)
        .first()
        .copied()
        .ok_or("CHANGELOG.md has no release row")?;
    let row = release_row(newest).ok_or("the newest row is not a release row")?;
    let part = row.link.ok_or("the newest row links no notes page")?;
    let ledger = page(&part)?;
    let in_changelog = links_the_changelog(&part);
    let entry = if in_changelog {
        release_section(&ledger, &row.released).ok_or_else(|| {
            format!("CHANGELOG.md has no `## ` heading naming every pair of {newest}")
        })?
    } else {
        ledger.as_str()
    };
    for release in &row.released {
        let named = format!("{} {}", release.0, release.1);
        assert!(entry.contains(&named), "{part} has no entry naming {named}");
    }
    // A receipt names a test that exists: the 2026-12-10 entry listed tests by
    // hand, and nothing held a renamed or never-written one to the tree.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sources = files_under(
        &root.join("crates"),
        8,
        |name| name.ends_with(".rs"),
        WALK_LIMIT,
    )?;
    let texts = sources
        .iter()
        .map(fs::read_to_string)
        .collect::<Result<Vec<_>, _>>()?;
    let receipts = if in_changelog {
        receipts_in(entry)
    } else {
        newest_receipts(entry)
    }
    .ok_or_else(|| format!("{part}: the newest entry has no Receipts block"))?;
    assert!(
        !receipts.is_empty(),
        "{part}: the newest entry names no receipt"
    );
    for receipt in receipts {
        let defined = format!("fn {receipt}(");
        assert!(
            texts.iter().any(|text| text.contains(&defined)),
            "{part} cites {receipt}, which no crate defines"
        );
    }
    Ok(())
}

/// Whether a row's notes link names the root `CHANGELOG.md`, however the path
/// is spelled: `./CHANGELOG.md` reads the same page, so it must be held the same way.
fn links_the_changelog(link: &str) -> bool {
    let mut parts = Vec::new();
    for component in std::path::Path::new(link).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            std::path::Component::Normal(name) => parts.push(name),
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return false,
        }
    }
    parts == [std::ffi::OsStr::new("CHANGELOG.md")]
}

/// Every spelling of a link to the root changelog is the changelog, and a page
/// elsewhere or above the root is not.
#[test]
fn a_changelog_link_is_read_however_it_is_spelled() {
    for link in [
        "CHANGELOG.md",
        "./CHANGELOG.md",
        "././CHANGELOG.md",
        "docs/../CHANGELOG.md",
    ] {
        assert!(links_the_changelog(link), "{link} names the root changelog");
    }
    for link in [
        "docs/CHANGELOG.md",
        "../CHANGELOG.md",
        "/CHANGELOG.md",
        "CHANGELOG.md.bak",
    ] {
        assert!(!links_the_changelog(link), "{link} is another page");
    }
}

/// The `## ` section of `page` whose heading names every pair of `released`,
/// as `name version` between ` / `, from its heading line on; `None` with no such
/// section.
fn release_section<'page>(page: &'page str, released: &[Release]) -> Option<&'page str> {
    page.split("\n## ").skip(1).find(|section| {
        section.lines().next().is_some_and(|heading| {
            released.iter().all(|pair| {
                let named = format!("{} {}", pair.0, pair.1);
                heading.split(" / ").any(|pair| pair == named)
            })
        })
    })
}

/// The test names the newest entry of a ledger part lists under `Receipts`.
fn newest_receipts(ledger: &str) -> Option<Vec<&str>> {
    receipts_in(ledger.split("\n## ").nth(1)?)
}

/// The test names one entry lists under `Receipts`: each backticked snake-case
/// name in that block; `None` with no such block.
fn receipts_in(entry: &str) -> Option<Vec<&str>> {
    let (_, rest) = entry.split_once("\n- Receipts")?;
    let block = rest.split("\n- ").next()?;
    let names = block
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|name| {
            name.contains('_')
                && name.chars().all(|scalar| {
                    scalar.is_ascii_lowercase() || scalar.is_ascii_digit() || scalar == '_'
                })
        })
        .collect();
    Some(names)
}

/// The receipt reader takes the newest entry's receipts and nothing else.
#[test]
fn a_receipt_is_read_from_the_newest_entry_alone() {
    let ledger = "# L\n\n## new\n\n- `V7Generator` ships.\n- Receipts:\n  - `sim_a_b`, which `holds`;\n  - `the_c`.\n- **Not claimed**: `not_this`.\n\n## old\n\n- Receipts: `old_one`.\n";
    assert_eq!(newest_receipts(ledger), Some(vec!["sim_a_b", "the_c"]));
    assert_eq!(newest_receipts("# L\n\n## new\n\n- no receipts\n"), None);
}

/// A changelog row is held to the section its heading names: an older release's
/// section, with receipts of its own, does not stand in for a newer row, and a
/// heading that names only some of the row's pairs is not its section.
#[test]
fn a_release_section_is_the_one_whose_heading_names_every_pair() {
    let page = "# Changelog\n\n## a 0.2.0 / b 1.0.0\n\n- Receipts: `new_one`.\n\n## a 0.1.0\n\n- Receipts: `old_one`.\n";
    let pair = |name: &str, version: &str| (name.to_owned(), version.to_owned());
    let newest = release_section(page, &[pair("a", "0.2.0"), pair("b", "1.0.0")]);
    assert_eq!(newest.and_then(receipts_in), Some(vec!["new_one"]));
    let older = release_section(page, &[pair("a", "0.1.0")]);
    assert_eq!(older.and_then(receipts_in), Some(vec!["old_one"]));
    assert_eq!(release_section(page, &[pair("a", "0.3.0")]), None);
    assert_eq!(
        release_section(page, &[pair("a", "0.2.0"), pair("c", "1.0.0")]),
        None
    );
    assert_eq!(release_section(page, &[pair("a", "0.2")]), None);
}

/// A release moves every lock that pins a member by path: the bench and
/// fixture locks are resolved alone, so a cut that missed one still built the
/// workspace and published, and the stale lock surfaced later (#953 moved nine
/// by hand, 2026-11-13).
#[test]
fn every_lock_pins_each_member_at_its_manifest_version() -> TestResult {
    let manifests = CRATES
        .iter()
        .map(|directory| identity(directory))
        .collect::<Result<Vec<Release>, _>>()?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let locks = files_under(&root, 6, |name| name == "Cargo.lock", WALK_LIMIT)?;
    assert!(
        locks.len() > 1,
        "found {} locks under the repository",
        locks.len()
    );
    for lock in &locks {
        for (name, version) in path_pins(&fs::read_to_string(lock)?) {
            let Some(manifest) = manifests.iter().find(|release| release.0 == name) else {
                continue;
            };
            assert_eq!(
                version,
                manifest.1,
                "{} pins {name} {version}, the manifest is {}",
                lock.display(),
                manifest.1
            );
        }
    }
    Ok(())
}

/// The pin reader keeps path pins and skips registry ones.
#[test]
fn a_path_pin_is_read_and_a_registry_pin_is_not() {
    let lock = "version = 4\n\n[[package]]\nname = \"lgwks_deps\"\nversion = \"7.2.0\"\n\n[[package]]\nname = \"lgwks_std\"\nversion = \"4.1.2\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    assert_eq!(
        path_pins(lock),
        [("lgwks_deps".to_owned(), "7.2.0".to_owned())]
    );
}

/// A consumer pin a living page prints, `name = "req"` or
/// `name = { version = "req", .. }`, accepts that member's manifest version
/// under cargo's caret rule. release-pins moves no page, and the 0.2.0 cut left
/// the getting-started guide at `lgwks_runtime = "0.1"`, which resolves to the
/// old line. History pages (the changelog, ledgers, ADRs) keep old pins.
#[test]
fn every_living_page_pin_accepts_the_manifest_version() -> TestResult {
    let manifests = CRATES
        .iter()
        .map(|directory| identity(directory))
        .collect::<Result<Vec<Release>, _>>()?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pages = files_under(&root, 6, |name| name.ends_with(".md"), WALK_LIMIT)?;
    let history = [
        "CHANGELOG.md",
        "/docs/changelog/",
        "/docs/governance/",
        "/docs/adr/",
    ];
    let mut read = 0_usize;
    for path in &pages {
        let shown = path.to_string_lossy();
        if history.iter().any(|part| shown.contains(part)) || shown.contains("/fixtures/") {
            continue;
        }
        for line in fs::read_to_string(path)?.lines() {
            for release in &manifests {
                let (name, version) = (&release.0, &release.1);
                let Some(rest) = line.trim_start().strip_prefix(&format!("{name} = ")) else {
                    continue;
                };
                let rest = rest.trim_start_matches("{ version = ");
                let Some(req) = rest
                    .strip_prefix('"')
                    .and_then(|tail| tail.split('"').next())
                else {
                    continue;
                };
                read += 1;
                assert!(
                    caret_accepts(req, version),
                    "{shown} pins {name} \"{req}\", which rejects the manifest's {version}"
                );
            }
        }
    }
    assert!(
        read > 3,
        "read {read} page pins; the walk found none to hold"
    );
    Ok(())
}

/// Whether cargo's caret requirement `req` (`8`, `0.2`, `^7.1.3`) accepts the
/// full `version`: the parts up to the leftmost nonzero one are fixed, and the
/// version is at least the requirement padded with zeros.
fn caret_accepts(req: &str, version: &str) -> bool {
    let parse = |text: &str| -> Option<Vec<u64>> {
        text.split('.').map(|part| part.parse().ok()).collect()
    };
    let (Some(want), Some(have)) = (parse(req.trim_start_matches('^')), parse(version)) else {
        return false;
    };
    if want.is_empty() || want.len() > 3 || have.len() != 3 {
        return false;
    }
    let mut floor = want.clone();
    floor.resize(3, 0);
    let fixed = match want.iter().position(|part| *part != 0) {
        Some(index) => index,
        None => want.len().saturating_sub(1),
    };
    have.get(..=fixed) == floor.get(..=fixed) && have >= floor
}

/// The caret reader agrees with cargo on each shape the pages print.
#[test]
fn a_caret_requirement_reads_as_cargo_reads_it() {
    for (req, version, accepted) in [
        ("8", "8.2.0", true),
        ("8", "9.0.0", false),
        ("0.2", "0.2.0", true),
        ("0.1", "0.2.0", false),
        ("^7.1.3", "7.1.2", false),
        ("^7.1.3", "7.4.0", true),
        ("0.0.3", "0.0.4", false),
        ("x", "1.0.0", false),
    ] {
        assert_eq!(
            caret_accepts(req, version),
            accepted,
            "{req} against {version}"
        );
    }
}
