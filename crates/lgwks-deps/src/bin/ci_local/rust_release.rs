//! `ci-local --bump-rust <version> <digest>`: names one stable Rust everywhere the
//! tree names its release (ADR 0125). `.github/workflows/rust-release.yml` runs it
//! when a stable is out, and the gate then judges the result as any change.

use std::path::{Path, PathBuf};

use super::toolchain_latest::{is_below, parts, release_of};
use super::{GateError, fail, listing, read};

/// The files that name the release and are not found by walking a directory. A bump
/// reads the old release from the lane table, so it writes that one last: a bump cut
/// short is finished by running it again.
const NAMED: [&str; 4] = [
    "docs/candidate-architecture.md",
    "docs/workflow/ci-layout.md",
    ".github/ci-image/Dockerfile",
    "scripts/gate-lanes.toml",
];

/// Every way the tree writes the release, with `{}` where the version stands. A
/// dependency at the same version matches none of them.
const SPELLINGS: [&str; 7] = [
    "rust-version = \"{}\"",
    "release = \"{}\"",
    "toolchain: \"{}\"",
    "default: {}\n",
    "default: {}\r\n",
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

/// `text` with `digest` after each name of the image `tag` that pins one.
fn pinned_to(text: &str, tag: &str, digest: &str) -> String {
    let mut parts = text.split(tag);
    let mut out = parts.next().into_iter().collect::<String>();
    for after in parts {
        out.push_str(tag);
        match after.split_at_checked(digest.len()) {
            Some((held, rest)) if is_digest(held) => {
                out.push_str(digest);
                out.push_str(rest);
            }
            Some(_) | None => out.push_str(after),
        }
    }
    out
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
    let tag = format!("rust:{version}-trixie@");
    let mut changed = Vec::new();
    for path in holders(root)? {
        let before = read(&path)?;
        let mut after = before.clone();
        for spelling in SPELLINGS {
            after = after.replace(
                &spelling.replace("{}", &old),
                &spelling.replace("{}", version),
            );
        }
        after = pinned_to(&after, &tag, digest);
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
