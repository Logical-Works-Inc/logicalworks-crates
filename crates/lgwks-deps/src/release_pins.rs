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
//! tree: read, [`cut`] in memory (checked, never lower, every site agreeing with
//! the manifests afterwards), then [`write_tree`] writes only the files that
//! changed, so a second run of the same plan writes nothing.
//!
//! Bounds, each refused with a typed [`CutError`] and never truncated: 8 MiB a
//! file, 64 members, 256 locks and 200,000 directory entries a walk.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

mod tree;

pub use tree::{files_under, read_tree, write_tree};

/// A crate name and a version: a member and its manifest version, or a pin of one.
pub type Release = (String, String);

/// The most member manifests a tree holds.
const MAX_MEMBERS: usize = 64;

/// The scaffold's pins, by constant and the member each one names.
const SCAFFOLD_PINS: [(&str, &str); 2] =
    [("BOT_VERSION", "lgwks_bot"), ("STD_VERSION", "lgwks_std")];

/// The `[[package]]` heading of a lock.
const LOCK_BLOCK: &str = "[[package]]";

/// How a site writes its pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// A member's own `Cargo.toml`: the `version` of its `[package]` table.
    Manifest,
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
///
/// ```
/// use lgwks_deps::release_pins::{Kind, Site};
/// let site = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
/// assert_eq!(site.kind(), Kind::Readme);
/// assert_eq!(site.with_text(String::new()).text(), "");
/// ```
#[derive(Clone, Debug)]
pub struct Site {
    /// The path from the tree's root, spelled with `/`.
    label: String,
    /// How the text writes a pin.
    kind: Kind,
    /// The whole text.
    text: String,
}

impl Site {
    /// A site at `label` of `kind` holding `text`; a label that leaves the
    /// tree's root is refused when the site is written.
    #[must_use]
    pub fn new(label: impl Into<String>, kind: Kind, text: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            kind,
            text: text.into(),
        }
    }

    /// The path from the tree's root, spelled with `/`.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// How the text writes a pin.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Every byte of the site's file, pins included, as a write would store it.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// This site with `text` in place of its own.
    #[must_use]
    pub fn with_text(&self, text: String) -> Self {
        Self {
            label: self.label.clone(),
            kind: self.kind,
            text,
        }
    }
}

/// Why a read, a plan or a write was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum CutError {
    /// A file or directory could not be read, or a file written.
    Io {
        /// What was being accessed.
        path: PathBuf,
        /// What the operating system said.
        cause: io::Error,
    },
    /// A site is bigger than the read bound.
    TooLarge {
        /// The site.
        path: PathBuf,
        /// The bound, in bytes.
        limit: u64,
    },
    /// A tree holds more than a bound allows.
    TooMany {
        /// What was counted.
        what: &'static str,
        /// The bound.
        limit: usize,
    },
    /// A manifest has no `[package]` name and version of its own.
    NoPackage {
        /// The manifest.
        label: String,
    },
    /// The plan names a package that no manifest of the tree carries.
    NotMember {
        /// The package.
        package: String,
    },
    /// A package is named twice, in the plan or by two manifests.
    Twice {
        /// The package.
        package: String,
    },
    /// A version is not `MAJOR.MINOR.PATCH` in plain digits.
    BadVersion {
        /// The text as given.
        text: String,
    },
    /// The plan moves a package below its manifest version.
    Downgrade {
        /// The package.
        package: String,
        /// Its manifest version.
        from: String,
        /// The version asked for.
        to: String,
    },
    /// A site would still disagree with the manifests after the cut: a pin the
    /// tool cannot write, or a tag it cannot remove.
    Drift {
        /// Each disagreement, as [`drift`] words it.
        problems: Vec<String>,
    },
    /// A label leaves the tree's root, or two trees do not line up.
    Outside {
        /// The label.
        label: String,
    },
}

impl fmt::Display for CutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Io {
                ref path,
                ref cause,
            } => {
                write!(formatter, "cannot access {}: {cause}", path.display())
            }
            Self::TooLarge { ref path, limit } => {
                write!(formatter, "{} is over {limit} bytes", path.display())
            }
            Self::TooMany { what, limit } => write!(formatter, "more than {limit} {what}"),
            Self::NoPackage { ref label } => {
                write!(formatter, "{label} has no [package] name and version")
            }
            Self::NotMember { ref package } => write!(formatter, "{package} is not a member"),
            Self::Twice { ref package } => write!(formatter, "{package} is named twice"),
            Self::BadVersion { ref text } => {
                write!(
                    formatter,
                    "{text:?} is not MAJOR.MINOR.PATCH in plain digits"
                )
            }
            Self::Downgrade {
                ref package,
                ref from,
                ref to,
            } => write!(formatter, "{package} is {from}, and {to} is lower"),
            Self::Drift { ref problems } => {
                write!(
                    formatter,
                    "the cut would leave drift:\n{}",
                    problems.join("\n")
                )
            }
            Self::Outside { ref label } => {
                write!(formatter, "{label} is not a path inside the tree")
            }
        }
    }
}

impl std::error::Error for CutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match *self {
            Self::Io { ref cause, .. } => Some(cause),
            Self::TooLarge { .. }
            | Self::TooMany { .. }
            | Self::NoPackage { .. }
            | Self::NotMember { .. }
            | Self::Twice { .. }
            | Self::BadVersion { .. }
            | Self::Downgrade { .. }
            | Self::Drift { .. }
            | Self::Outside { .. } => None,
        }
    }
}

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

/// The members after `plan`: each package named once, a member, at a plain
/// version no lower than its own.
fn bump(members: &[Release], plan: &[Release]) -> Result<Vec<Release>, CutError> {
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
        if triple(to)? < triple(&member.1)? {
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
    let outside = || CutError::Outside {
        label: site.label.clone(),
    };
    let mut text = String::with_capacity(site.text.len());
    let mut cursor = 0_usize;
    for pin in locate(site.kind, &site.text, members) {
        let Some(member) = members.iter().find(|member| member.0 == pin.name) else {
            continue;
        };
        if pin.value == member.1 {
            continue;
        }
        let Some(kept) = site.text.get(cursor..pin.at) else {
            return refuse(outside(), "rewrite");
        };
        text.push_str(kept);
        text.push_str(&member.1);
        cursor = pin.at.saturating_add(pin.value.len());
    }
    let Some(rest) = site.text.get(cursor..) else {
        return refuse(outside(), "rewrite");
    };
    text.push_str(rest);
    Ok(text)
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
    let members = bump(&members_of(sites)?, plan)?;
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
