//! `ci-local --bump-rust <version> <digest>`: names one stable Rust everywhere the
//! tree names its release (ADR 0125). `.github/workflows/rust-release.yml` runs it
//! when a stable is out, and the gate then judges the result as any change.

use std::path::{Path, PathBuf};

use super::toolchain_latest::{is_below, parts, release_of};
use super::{GateError, fail, listing, read};

/// The CI image's file, which holds the release's image digest.
const IMAGE: &str = ".github/ci-image/Dockerfile";

/// The files that name the release and are not found by walking a directory. A bump
/// reads the old digest from the image and the old release from the lane table, so
/// it writes those two last: one cut short is finished by running it again.
const NAMED: [&str; 4] = [
    "docs/candidate-architecture.md",
    "docs/workflow/ci-layout.md",
    IMAGE,
    "scripts/gate-lanes.toml",
];

/// Every way the tree writes the release, with `{}` where the version stands. A
/// dependency at the same version matches none of them.
const SPELLINGS: [&str; 6] = [
    "rust-version = \"{}\"",
    "release = \"{}\"",
    "toolchain: \"{}\"",
    "default: {}\n",
    "rust:{}-trixie",
    "[rust-version {}]",
];

/// Whether `text` is `sha256:` and 64 lower-case hex digits.
fn is_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The digest the CI image is built from.
fn image_digest(root: &Path) -> Result<String, GateError> {
    let image = read(&root.join(IMAGE))?;
    let named = image
        .lines()
        .find_map(|line| line.strip_prefix("FROM rust:")?.split_once('@'))
        .map(|(_, digest)| digest.trim());
    match named {
        Some(digest) if is_digest(digest) => Ok(digest.to_owned()),
        Some(_) | None => refused(format!("{IMAGE} names no single rust image digest")),
    }
}

/// Logs a refusal, then returns it.
fn refused<T>(why: String) -> Result<T, GateError> {
    fail(GateError::Manifest(why), "bump_rust")
}

/// The files that may name the release, in the order a bump writes them.
fn holders(root: &Path) -> Result<Vec<PathBuf>, GateError> {
    let mut found = Vec::new();
    for member in listing::required(&root.join("crates"))? {
        found.push(member.join("Cargo.toml"));
    }
    for action in listing::required(&root.join(".github/actions"))? {
        found.push(action.join("action.yml"));
    }
    found.extend(listing::required(&root.join(".github/workflows"))?);
    found.extend(NAMED.iter().map(|rel| root.join(rel)));
    found.retain(|path| path.is_file());
    Ok(found)
}

/// Moves the tree at `root` to Rust `version`, whose `trixie` image has `digest`, and
/// returns the files it wrote. Nothing is written when the version is lower or
/// either argument is malformed; a tree already there is left as it is.
pub(super) fn bump(root: &Path, version: &str, digest: &str) -> Result<Vec<PathBuf>, GateError> {
    let Some(old) = release_of(root)? else {
        return refused("the lane table names no [toolchain] release".to_owned());
    };
    let (Some(new), Some(held)) = (parts(version), parts(&old)) else {
        return refused(format!("{version:?} is not a version above {old:?}"));
    };
    // `+1.102.0` and `01.102.0` read as numbers, and Cargo refuses both.
    let plain: Vec<String> = new.iter().map(u64::to_string).collect();
    if new.len() != 3 || plain.join(".") != version || !is_digest(digest) {
        return refused(format!(
            "{version:?} {digest:?}: wanted <major.minor.patch> sha256:<64 hex digits>"
        ));
    }
    if is_below(&new, &held) {
        return refused(format!("the tree names Rust {old}, newer than {version}"));
    }
    if new == held {
        return Ok(Vec::new());
    }
    let image = image_digest(root)?;
    let mut changed = Vec::new();
    for path in holders(root)? {
        let before = read(&path)?;
        let mut after = before.replace(&image, digest);
        for spelling in SPELLINGS {
            after = after.replace(
                &spelling.replace("{}", &old),
                &spelling.replace("{}", version),
            );
        }
        if after != before {
            changed.push((path, after));
        }
    }
    let mut written = Vec::new();
    for (path, text) in changed {
        if let Err(cause) = lgwks_std::fs::replace(&path, text.as_bytes()) {
            return refused(format!("{}: {cause}", path.display()));
        }
        written.push(path);
    }
    Ok(written)
}
