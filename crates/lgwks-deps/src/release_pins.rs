//! The one reader and the one writer of every place a release pins a version.
//!
//! A cut moves a crate's version through many sites: its own manifest, the
//! root workspace row, the README table, the `context7.json` tag, the two pins
//! `lgwks new` scaffolds and every lock that pins a member by path. They were
//! typed by hand, and the break-fix judge counted the tag and the scaffold pins
//! rewritten 7 to 11 times in 14 days (2026-12-10). Every site is read by one
//! function, `locate`: each pin is a package, its text and the byte at which
//! that text starts. The writer splices new versions into exactly those bytes,
//! so what it writes is what the reader reads back and no other byte moves.
//!
//! The state is a plan of `(package, version)` pairs over the sites read from a
//! tree: read, [`cut`](crate::release_pins::cut) in memory (checked, never
//! lower, every site agreeing with the manifests afterwards), then
//! [`write_tree`](crate::release_pins::write_tree) writes only the files that
//! changed, so a second run of the same plan writes nothing.
//!
//! Bounds, each refused with a typed [`CutError`](crate::release_pins::CutError)
//! and never truncated: 8 MiB a file, 64 members, 256 locks and 200,000
//! directory entries a walk.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

mod site;
mod tree;

pub use site::{CutError, Kind, Release, Site};
pub use tree::{files_under, read_tree, write_tree};

/// The most member manifests a tree holds.
const MAX_MEMBERS: usize = 64;

/// The scaffold's pins, by constant and the member each one names.
const SCAFFOLD_PINS: [(&str, &str); 2] = [
    ("BOT_VERSION", "lgwks_runtime"),
    ("STD_VERSION", "lgwks_std"),
];

/// The `[[package]]` heading of a lock.
const LOCK_BLOCK: &str = "[[package]]";

/// Logs `error` where it arose, then hands it back as the `Err`.
fn refuse<T>(error: CutError, site: &'static str) -> Result<T, CutError> {
    lgwks_std::trace::debug!(error = ?error, site, "release-pins refuses");
    Err(error)
}

/// An `io::Error` at `path`, as a [`CutError`].
fn io_at(path: &Path) -> impl Fn(io::Error) -> CutError + '_ {
    move |cause| {
        lgwks_std::trace::debug!(error = %cause, path = ?path, "release-pins cannot access a path");
        CutError::Io {
            path: path.to_path_buf(),
            cause,
        }
    }
}

/// One pin found in a site: its package, its text and where the text starts.
struct Found {
    /// The package pinned.
    name: String,
    /// The version as written.
    value: String,
    /// The byte of the site's text at which `value` starts.
    at: usize,
}

/// Each line of `text` with the byte it starts at, its line ending removed.
fn lines_at(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0_usize;
    text.split_inclusive('\n').map(move |raw| {
        let start = at;
        at = at.saturating_add(raw.len());
        (start, raw.trim_end_matches(['\n', '\r']))
    })
}

/// The text between `prefix` and the next `close` on `line`, after any
/// indentation, with the byte at which it starts.
fn value_in<'a>(line: &'a str, prefix: &str, close: &str) -> Option<(usize, &'a str)> {
    let lead = line.len().saturating_sub(line.trim_start().len());
    let rest = line.get(lead..)?.strip_prefix(prefix)?;
    let (value, _) = rest.split_once(close)?;
    Some((lead.saturating_add(prefix.len()), value))
}

/// What a line of a line-kind site holds before and after a version.
fn frame(kind: Kind, name: &str) -> Option<(String, &'static str)> {
    match kind {
        Kind::Workspace => Some((format!("{name} = {{ version = \""), "\"")),
        Kind::Readme => Some((format!("| `{name}` | "), " |")),
        Kind::Context7 => Some((format!("\"tag\": \"{name}-v"), "\"")),
        Kind::Scaffold => {
            let pin = SCAFFOLD_PINS.iter().find(|pin| pin.1 == name)?;
            Some((format!("const {}: &str = \"", pin.0), "\";"))
        }
        Kind::Manifest | Kind::Lock => None,
    }
}

/// The pins of the line-kind site `text`, one per line, of the `members` it names.
fn locate_lines(kind: Kind, text: &str, members: &[Release]) -> Vec<Found> {
    let frames: Vec<(&str, String, &str)> = members
        .iter()
        .filter_map(|member| {
            let (prefix, close) = frame(kind, &member.0)?;
            Some((member.0.as_str(), prefix, close))
        })
        .collect();
    let mut found = Vec::new();
    for (at, line) in lines_at(text) {
        for held in &frames {
            if let Some((offset, value)) = value_in(line, &held.1, held.2) {
                found.push(Found {
                    name: held.0.to_owned(),
                    value: value.to_owned(),
                    at: at.saturating_add(offset),
                });
                break;
            }
        }
    }
    found
}

/// The first `name` and `version` of `body` as a pin; `base` is the byte at
/// which `body` starts in its site, and `package_only` limits the read to the
/// `[package]` table of a manifest.
fn identity_in(body: &str, base: usize, package_only: bool) -> Option<Found> {
    let (mut name, mut version) = (None, None);
    let mut inside = !package_only;
    for (at, line) in lines_at(body) {
        if package_only && line.trim().starts_with('[') {
            inside = line.trim() == "[package]";
            continue;
        }
        if !inside {
            continue;
        }
        if name.is_none()
            && let Some((_, value)) = value_in(line, "name = \"", "\"")
        {
            name = Some(value);
        }
        if version.is_none()
            && let Some((offset, value)) = value_in(line, "version = \"", "\"")
        {
            version = Some((base.saturating_add(at).saturating_add(offset), value));
        }
    }
    let (at, value) = version?;
    Some(Found {
        name: name?.to_owned(),
        value: value.to_owned(),
        at,
    })
}

/// The pins of a lock: each `[[package]]` with no `source`, and each
/// `"name version"` dependency entry that names one of them. Cargo spells an
/// entry that way when two versions of a name coexist in the lock.
fn locate_lock(text: &str) -> Vec<Found> {
    let mut found = locate_packages(text);
    let known: BTreeSet<(&str, &str)> = found
        .iter()
        .map(|pin| (pin.name.as_str(), pin.value.as_str()))
        .collect();
    let mut entries = Vec::new();
    for (at, line) in lines_at(text) {
        let Some((offset, entry)) = value_in(line, "\"", "\"") else {
            continue;
        };
        let Some((name, version)) = entry.split_once(' ') else {
            continue;
        };
        if known.contains(&(name, version)) {
            entries.push(Found {
                name: name.to_owned(),
                value: version.to_owned(),
                at: at
                    .saturating_add(offset)
                    .saturating_add(name.len())
                    .saturating_add(1),
            });
        }
    }
    found.extend(entries);
    found.sort_by_key(|pin| pin.at);
    found
}

/// The path packages of a lock: each `[[package]]` with no `source`.
fn locate_packages(text: &str) -> Vec<Found> {
    let starts: Vec<usize> = text.match_indices(LOCK_BLOCK).map(|held| held.0).collect();
    let mut found = Vec::new();
    for (index, start) in starts.iter().enumerate() {
        let body_at = start.saturating_add(LOCK_BLOCK.len());
        let end = match starts.get(index.saturating_add(1)) {
            Some(next) => *next,
            None => text.len(),
        };
        let Some(body) = text.get(body_at..end) else {
            continue;
        };
        if body.contains("\nsource = ") {
            continue;
        }
        if let Some(pin) = identity_in(body, body_at, false) {
            found.push(pin);
        }
    }
    found
}

/// Every pin `text` writes, read as a release reads it.
fn locate(kind: Kind, text: &str, members: &[Release]) -> Vec<Found> {
    match kind {
        Kind::Manifest => identity_in(text, 0, true).into_iter().collect(),
        Kind::Lock => locate_lock(text),
        Kind::Workspace | Kind::Readme | Kind::Context7 | Kind::Scaffold => {
            locate_lines(kind, text, members)
        }
    }
}

/// Every (member, version) pin `site` writes, read as a release reads it.
///
/// ```
/// use lgwks_deps::release_pins::{pins, Kind, Site};
/// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
/// let members = [("a".to_owned(), "1.0.0".to_owned())];
/// assert_eq!(pins(&site, &members), [("a".to_owned(), "1.0.0".to_owned())]);
/// ```
#[must_use]
pub fn pins(site: &Site, members: &[Release]) -> Vec<Release> {
    locate(site.kind, &site.text, members)
        .into_iter()
        .map(|pin| (pin.name, pin.value))
        .collect()
}

/// A pin as its site's text spells it, for a saboteur to drift; `None` for a
/// member the scaffold does not pin.
///
/// ```
/// use lgwks_deps::release_pins::{spelled, Kind};
/// assert_eq!(
///     spelled(Kind::Context7, "a", "1.0.0").as_deref(),
///     Some("\"tag\": \"a-v1.0.0\"")
/// );
/// assert_eq!(spelled(Kind::Scaffold, "a", "1.0.0"), None);
/// ```
#[must_use]
pub fn spelled(kind: Kind, name: &str, version: &str) -> Option<String> {
    match kind {
        Kind::Manifest => Some(format!("\nversion = \"{version}\"\n")),
        Kind::Lock => Some(format!("name = \"{name}\"\nversion = \"{version}\"")),
        Kind::Workspace | Kind::Readme | Kind::Context7 | Kind::Scaffold => {
            let (prefix, close) = frame(kind, name)?;
            Some(format!("{prefix}{version}{close}"))
        }
    }
}

/// Every `previousVersions` tag of `context7.json`, as written.
///
/// ```
/// use lgwks_deps::release_pins::context7_tags;
/// let json = "{\n  \"previousVersions\": [\n    {\n      \"tag\": \"a-v1.0.0\"\n    }\n  ]\n}\n";
/// assert_eq!(context7_tags(json), ["a-v1.0.0"]);
/// ```
#[must_use]
pub fn context7_tags(json: &str) -> Vec<&str> {
    json.lines()
        .filter_map(|line| value_in(line, "\"tag\": \"", "\""))
        .map(|tag| tag.1)
        .collect()
}

/// The path pins of a lock: each `[[package]]` with no `source`, by name and
/// version.
///
/// ```
/// use lgwks_deps::release_pins::path_pins;
/// let lock = "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n";
/// assert_eq!(path_pins(lock), [("a".to_owned(), "1.0.0".to_owned())]);
/// ```
#[must_use]
pub fn path_pins(lock: &str) -> Vec<Release> {
    locate_packages(lock)
        .into_iter()
        .map(|pin| (pin.name, pin.value))
        .collect()
}

/// Tags the docs index holds past one per member: a tag that names no member,
/// as a crate absorbed into another would leave, and a second tag of a member.
fn surplus(site: &Site, members: &[Release]) -> BTreeSet<String> {
    let prefixes: Vec<(String, &str)> = members
        .iter()
        .map(|member| (format!("{}-v", member.0), member.0.as_str()))
        .collect();
    let mut problems = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for tag in context7_tags(&site.text) {
        match prefixes.iter().find(|owner| tag.starts_with(&owner.0)) {
            None => {
                problems.insert(format!("{}: tag {tag} names no member", site.label));
            }
            Some(owner) => {
                if !seen.insert(owner.1) {
                    problems.insert(format!("{}: {} tagged twice", site.label, owner.1));
                }
            }
        }
    }
    problems
}

/// Every pin of every site that names a member at another version than its
/// manifest, every member a site must pin and does not, and every tag the docs
/// index holds past one per member.
///
/// ```
/// use lgwks_deps::release_pins::{drift, Kind, Site};
/// let site = Site::new("README.md", Kind::Readme, "| `a` | 0.9.0 |\n");
/// let members = [("a".to_owned(), "1.0.0".to_owned())];
/// let found: Vec<String> = drift(&[site], &members).into_iter().collect();
/// assert_eq!(found, ["README.md: a 0.9.0, the manifest is 1.0.0"]);
/// ```
#[must_use]
pub fn drift(sites: &[Site], members: &[Release]) -> BTreeSet<String> {
    let mut problems = BTreeSet::new();
    for site in sites {
        if site.kind == Kind::Context7 {
            problems.extend(surplus(site, members));
        }
        let held = pins(site, members);
        for pin in &held {
            if let Some(member) = members.iter().find(|member| member.0 == pin.0)
                && pin.1 != member.1
            {
                problems.insert(format!(
                    "{}: {} {}, the manifest is {}",
                    site.label, pin.0, pin.1, member.1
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
            Kind::Manifest | Kind::Workspace | Kind::Lock => Vec::new(),
        };
        for name in required {
            if !held.iter().any(|pin| pin.0 == name) {
                problems.insert(format!("{}: no pin of {name}", site.label));
            }
        }
    }
    problems
}

/// One part of a version: plain digits, no leading zero, within a `u64`.
fn plain_number(part: &str) -> Option<u64> {
    let plain = !part.is_empty()
        && part.bytes().all(|byte| byte.is_ascii_digit())
        && (part == "0" || !part.starts_with('0'));
    if !plain {
        return None;
    }
    match part.parse::<u64>() {
        Ok(number) => Some(number),
        Err(cause) => {
            lgwks_std::trace::debug!(error = %cause, part, "a version part overflows");
            None
        }
    }
}

/// A version as three numbers, refusing anything but `MAJOR.MINOR.PATCH`.
fn triple(text: &str) -> Result<[u64; 3], CutError> {
    let parts: Vec<Option<u64>> = text.split('.').take(4).map(plain_number).collect();
    match parts.as_slice() {
        &[Some(major), Some(minor), Some(patch)] => Ok([major, minor, patch]),
        _ => refuse(
            CutError::BadVersion {
                text: text.to_owned(),
            },
            "triple",
        ),
    }
}

/// The members a tree's manifests name, in the order of their sites.
///
/// ```
/// use lgwks_deps::release_pins::{members_of, Kind, Site};
/// let manifest = "[package]\nname = \"a\"\nversion = \"1.0.0\"\n";
/// let site = Site::new("crates/a/Cargo.toml", Kind::Manifest, manifest);
/// assert_eq!(members_of(&[site])?, [("a".to_owned(), "1.0.0".to_owned())]);
/// # Ok::<(), lgwks_deps::release_pins::CutError>(())
/// ```
///
/// # Errors
///
/// [`CutError::NoPackage`] for a manifest with no `[package]` identity,
/// [`CutError::Twice`] for two manifests of one package and
/// [`CutError::TooMany`] past 64 members.
pub fn members_of(sites: &[Site]) -> Result<Vec<Release>, CutError> {
    let mut members: Vec<Release> = Vec::new();
    for site in sites.iter().filter(|site| site.kind == Kind::Manifest) {
        let Some(pin) = identity_in(&site.text, 0, true) else {
            return refuse(
                CutError::NoPackage {
                    label: site.label.clone(),
                },
                "members_of",
            );
        };
        if members.iter().any(|member| member.0 == pin.name) {
            return refuse(CutError::Twice { package: pin.name }, "members_of");
        }
        if members.len() >= MAX_MEMBERS {
            return refuse(
                CutError::TooMany {
                    what: "member manifests",
                    limit: MAX_MEMBERS,
                },
                "members_of",
            );
        }
        members.push((pin.name, pin.value));
    }
    Ok(members)
}

/// Whether a plan may move a package below its manifest's version.
#[derive(Clone, Copy)]
enum Floor<'name> {
    /// A cut: no package goes lower.
    Kept,
    /// A restart: the named package, which a rename began again, may go lower;
    /// every other package in the plan may not (ADR 0052).
    Restarted(&'name str),
}

/// The members after `plan`: each package named once, a member, at a plain
/// version no lower than its own unless `floor` restarts that package.
fn bump(members: &[Release], plan: &[Release], floor: Floor<'_>) -> Result<Vec<Release>, CutError> {
    let mut moved = members.to_vec();
    let mut seen = BTreeSet::new();
    for step in plan {
        let (name, to) = (&step.0, &step.1);
        if !seen.insert(name.as_str()) {
            return refuse(
                CutError::Twice {
                    package: name.clone(),
                },
                "bump",
            );
        }
        let Some(member) = moved.iter_mut().find(|member| member.0 == *name) else {
            return refuse(
                CutError::NotMember {
                    package: name.clone(),
                },
                "bump",
            );
        };
        let lower = triple(to)? < triple(&member.1)?;
        let restarted = matches!(floor, Floor::Restarted(package) if package == name.as_str());
        if lower && !restarted {
            return refuse(
                CutError::Downgrade {
                    package: name.clone(),
                    from: member.1.clone(),
                    to: to.clone(),
                },
                "bump",
            );
        }
        member.1.clone_from(to);
    }
    Ok(moved)
}

/// `site`'s text with every pin of a member written at that member's version.
fn rewrite(site: &Site, members: &[Release]) -> Result<String, CutError> {
    let mut edits = Vec::new();
    for pin in locate(site.kind, &site.text, members) {
        let Some(member) = members.iter().find(|member| member.0 == pin.name) else {
            continue;
        };
        if pin.value != member.1 {
            edits.push((
                pin.at,
                pin.at.saturating_add(pin.value.len()),
                member.1.as_str(),
            ));
        }
    }
    splice(&site.label, &site.text, &edits)
}

/// `text` with each `(start, end, new)` edit put in place of `start..end`; the
/// edits must lie in order, apart and inside `text`, or the site `label` is refused.
fn splice(label: &str, text: &str, edits: &[(usize, usize, &str)]) -> Result<String, CutError> {
    let outside = || CutError::Outside {
        label: label.to_owned(),
    };
    let mut spliced = String::with_capacity(text.len());
    let mut cursor = 0_usize;
    for &(start, end, new) in edits {
        let Some(kept) = text.get(cursor..start) else {
            return refuse(outside(), "splice");
        };
        spliced.push_str(kept);
        spliced.push_str(new);
        cursor = end;
    }
    let Some(rest) = text.get(cursor..) else {
        return refuse(outside(), "splice");
    };
    spliced.push_str(rest);
    Ok(spliced)
}

/// Every site of `sites` with the versions `plan` asks for written at each of
/// its pins, in the order given.
///
/// The plan is checked before a byte moves, and the result is checked after:
/// it must agree with the manifests it now carries.
///
/// ```
/// use lgwks_deps::release_pins::{cut, Kind, Site};
/// let manifest = "[package]\nname = \"a\"\nversion = \"1.0.0\"\n";
/// let before = [
///     Site::new("crates/a/Cargo.toml", Kind::Manifest, manifest),
///     Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n"),
/// ];
/// let after = cut(&before, &[("a".to_owned(), "1.1.0".to_owned())])?;
/// assert_eq!(after.last().map(|site| site.text()), Some("| `a` | 1.1.0 |\n"));
/// # Ok::<(), lgwks_deps::release_pins::CutError>(())
/// ```
///
/// # Errors
///
/// [`CutError::NotMember`], [`CutError::Twice`], [`CutError::BadVersion`] and
/// [`CutError::Downgrade`] for a plan the tree refuses, and
/// [`CutError::Drift`] when a site would still disagree with the manifests.
pub fn cut(sites: &[Site], plan: &[Release]) -> Result<Vec<Site>, CutError> {
    apply(sites, plan, Floor::Kept)
}

/// [`cut`], with `package` restarted by a rename: its version may go lower, as
/// `lgwks_runtime` began again at 0.1.0 (ADR 0052). Every other package in the
/// plan keeps the cut's floor, and every other check holds.
///
/// ```
/// use lgwks_deps::release_pins::{restart, Kind, Site};
/// let manifest = "[package]\nname = \"a\"\nversion = \"13.1.0\"\n";
/// let before = [
///     Site::new("crates/a/Cargo.toml", Kind::Manifest, manifest),
///     Site::new("README.md", Kind::Readme, "| `a` | 13.1.0 |\n"),
/// ];
/// let after = restart(&before, &[("a".to_owned(), "0.1.0".to_owned())], "a")?;
/// assert_eq!(after.last().map(|site| site.text()), Some("| `a` | 0.1.0 |\n"));
/// # Ok::<(), lgwks_deps::release_pins::CutError>(())
/// ```
///
/// # Errors
///
/// What [`cut`] refuses, with [`CutError::Downgrade`] only for a package other
/// than `package`.
pub fn restart(sites: &[Site], plan: &[Release], package: &str) -> Result<Vec<Site>, CutError> {
    apply(sites, plan, Floor::Restarted(package))
}

/// `sites` with `plan` written at every pin, checked before and after.
fn apply(sites: &[Site], plan: &[Release], floor: Floor<'_>) -> Result<Vec<Site>, CutError> {
    let members = bump(&members_of(sites)?, plan, floor)?;
    let mut after = Vec::with_capacity(sites.len());
    for site in sites {
        after.push(site.with_text(rewrite(site, &members)?));
    }
    let left = drift(&after, &members);
    if !left.is_empty() {
        return refuse(
            CutError::Drift {
                problems: left.into_iter().collect(),
            },
            "cut",
        );
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::{CutError, splice};

    /// Whether `spliced` is the refusal of the site `label`.
    fn refuses(spliced: &Result<String, CutError>, label: &str) -> bool {
        matches!(spliced, Err(CutError::Outside { label: held }) if held == label)
    }

    #[test]
    fn splice_puts_each_edit_in_place_and_keeps_every_other_byte() {
        let spliced = splice("a", "one two three", &[(0, 3, "1"), (8, 13, "3")]);
        assert!(
            matches!(&spliced, Ok(text) if text == "1 two 3"),
            "two edits: {spliced:?}"
        );
    }

    #[test]
    fn splice_refuses_edits_that_overlap() {
        let spliced = splice("site", "abcdef", &[(0, 3, "x"), (1, 2, "y")]);
        assert!(refuses(&spliced, "site"), "{spliced:?}");
    }

    #[test]
    fn splice_refuses_an_edit_past_the_end_of_the_text() {
        let spliced = splice("site", "abc", &[(0, 99, "x")]);
        assert!(refuses(&spliced, "site"), "{spliced:?}");
    }
}
