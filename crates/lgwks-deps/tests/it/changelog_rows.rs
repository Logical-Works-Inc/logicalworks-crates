//! Holds `CHANGELOG.md` to the manifests (`docs/releasing.md` §3).
//!
//! A release commit moves the versions, and its changelog row is typed by hand
//! beside them. The README table has had a test since the 2026-11-08 audit; the
//! changelog had none, so a cut that forgot its row, or named a version the
//! manifest does not carry, still passed the suite (release of 2026-11-13).
//! The governance ledger's newest part is named the same way, in two indexes.

use std::error::Error;
use std::fs;

use super::agent_start_page::{CRATES, identity, page};

type TestResult = Result<(), Box<dyn Error>>;

/// A crate name and the version a row or a manifest gives it.
type Release = (String, String);

/// One release row of `CHANGELOG.md`.
struct Row {
    /// The crates the row names, each with its version.
    released: Vec<Release>,
    /// The row's notes page, as written.
    link: Option<String>,
}

/// One release row, such as
/// `- lgwks_std 4.1.2 / lgwks_deps 7.1.0 - 2026-11-13: [notes](docs/changelog/x.md)`.
fn release_row(row: &str) -> Option<Row> {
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
fn release_rows(changelog: &str) -> Vec<&str> {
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
    for (constant, package) in [("BOT_VERSION", "lgwks_bot"), ("STD_VERSION", "lgwks_std")] {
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

/// Every `previousVersions` tag of `context7.json`, as written.
pub(super) fn context7_tags(json: &str) -> Vec<&str> {
    json.lines()
        .filter_map(|line| line.trim().strip_prefix("\"tag\": \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .collect()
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
    // 2026-11-21 the index named `lgwks_bot-v8.4.0` and `drishti-v0.1.5` while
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

/// A release is recorded in governance: the newest ledger part names every
/// crate and version of the newest changelog row. A cut with no ledger entry
/// still passed the suite (Director 2026-11-14: "DOCS, GOVERNANCE AND RELEASE
/// ISNT UPDATED").
#[test]
fn the_newest_ledger_part_names_the_newest_release() -> TestResult {
    let changelog = page("CHANGELOG.md")?;
    let newest = release_rows(&changelog)
        .first()
        .copied()
        .ok_or("CHANGELOG.md has no release row")?;
    let row = release_row(newest).ok_or("the newest row is not a release row")?;
    let part = newest_ledger_part()?;
    let ledger = page(&format!("docs/governance/{part}"))?;
    for release in &row.released {
        let named = format!("{} {}", release.0, release.1);
        assert!(
            ledger.contains(&named),
            "docs/governance/{part} has no entry naming {named}"
        );
    }
    // A receipt names a test that exists: the 2026-12-10 entry listed tests by
    // hand, and nothing held a renamed or never-written one to the tree.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut sources = Vec::new();
    files_under(
        &root.join("crates"),
        8,
        |name| name.ends_with(".rs"),
        &mut sources,
    )?;
    let texts = sources
        .iter()
        .map(fs::read_to_string)
        .collect::<Result<Vec<_>, _>>()?;
    let receipts = newest_receipts(&ledger)
        .ok_or_else(|| format!("docs/governance/{part}: the newest entry has no Receipts block"))?;
    assert!(
        !receipts.is_empty(),
        "docs/governance/{part}: the newest entry names no receipt"
    );
    for receipt in receipts {
        let defined = format!("fn {receipt}(");
        assert!(
            texts.iter().any(|text| text.contains(&defined)),
            "docs/governance/{part} cites {receipt}, which no crate defines"
        );
    }
    Ok(())
}

/// The test names the newest entry of a ledger part lists under `Receipts`:
/// each backticked snake-case name in that block; `None` with no such block.
fn newest_receipts(ledger: &str) -> Option<Vec<&str>> {
    let entry = ledger.split("\n## ").nth(1)?;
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

/// Directories a file walk never enters: build output and other people's code.
const NOT_WALKED: [&str; 4] = ["target", ".git", "vendor", "node_modules"];

/// Every committed `Cargo.lock` under `dir`, at most `depth` levels down.
pub(super) fn locks_under(
    dir: &std::path::Path,
    depth: usize,
    out: &mut Vec<std::path::PathBuf>,
) -> TestResult {
    files_under(dir, depth, |name| name == "Cargo.lock", out)
}

/// Every file under `dir` whose name `keep` accepts, at most `depth` levels down.
fn files_under(
    dir: &std::path::Path,
    depth: usize,
    keep: fn(&str) -> bool,
    out: &mut Vec<std::path::PathBuf>,
) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            let walked = name
                .to_str()
                .is_some_and(|text| !NOT_WALKED.contains(&text));
            if walked && depth > 0 {
                files_under(&path, depth.saturating_sub(1), keep, out)?;
            }
        } else if name.to_str().is_some_and(keep) {
            out.push(path);
        }
    }
    Ok(())
}

/// The path pins of a lock: each `[[package]]` with no `source`, by name and
/// version.
pub(super) fn path_pins(lock: &str) -> Vec<Release> {
    lock.split("[[package]]")
        .skip(1)
        .filter(|block| !block.contains("\nsource = "))
        .filter_map(|block| {
            let field = |key: &str| {
                block.lines().find_map(|line| {
                    line.strip_prefix(key)
                        .and_then(|rest| rest.strip_prefix(" = \""))
                        .and_then(|rest| rest.strip_suffix('"'))
                })
            };
            Some((field("name")?.to_owned(), field("version")?.to_owned()))
        })
        .collect()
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
    let mut locks = Vec::new();
    locks_under(&root, 6, &mut locks)?;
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
