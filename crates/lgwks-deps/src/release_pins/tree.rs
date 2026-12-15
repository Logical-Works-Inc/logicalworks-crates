//! The tree on disk: the sites a release pins, read whole under bounds and
//! written back only where they changed.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use super::{CutError, Kind, MAX_MEMBERS, Site, io_at, refuse};

/// The most bytes read from one site.
const MAX_FILE_BYTES: u64 = 8_388_608;

/// The most locks a tree holds.
const MAX_LOCKS: usize = 256;

/// The most directory entries one walk visits.
const MAX_ENTRIES: usize = 200_000;

/// How far below the root a lock is looked for.
const LOCK_DEPTH: usize = 6;

/// Directories a walk never enters, besides a dot-directory (`.git`, `.claude`)
/// and a checkout of its own: build output and other people's code.
const NOT_WALKED: [&str; 3] = ["target", "vendor", "node_modules"];

/// The sites a tree names itself, relative to its root.
const NAMED: [(&str, Kind); 4] = [
    ("Cargo.toml", Kind::Workspace),
    ("README.md", Kind::Readme),
    ("context7.json", Kind::Context7),
    ("crates/lgwks-deps/src/bin/lgwks/new.rs", Kind::Scaffold),
];

/// Every file named by `keep` under `dir`, at most `depth` levels down, sorted,
/// never entering a build or vendor directory, a dot-directory or a directory
/// below `dir` that holds a `.git` entry.
///
/// ```
/// use lgwks_deps::release_pins::files_under;
/// let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
/// let found = files_under(&here.join("src"), 0, |name| name == "lib.rs", 1_000)?;
/// assert_eq!(found.len(), 1);
/// # Ok::<(), lgwks_deps::release_pins::CutError>(())
/// ```
///
/// # Errors
///
/// [`CutError::Io`] for a directory that cannot be read and
/// [`CutError::TooMany`] when the walk visits more than `limit` entries.
pub fn files_under(
    dir: &Path,
    depth: usize,
    keep: fn(&str) -> bool,
    limit: usize,
) -> Result<Vec<PathBuf>, CutError> {
    let mut found = Vec::new();
    let mut visited = 0_usize;
    walk(dir, depth, keep, limit, &mut visited, &mut found)?;
    found.sort();
    Ok(found)
}

/// One level of [`files_under`]; `visited` counts every entry of the whole walk.
fn walk(
    dir: &Path,
    depth: usize,
    keep: fn(&str) -> bool,
    limit: usize,
    visited: &mut usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), CutError> {
    for entry in fs::read_dir(dir).map_err(io_at(dir))? {
        let entry = entry.map_err(io_at(dir))?;
        *visited = visited.saturating_add(1);
        if *visited > limit {
            return refuse(
                CutError::TooMany {
                    what: "directory entries",
                    limit,
                },
                "walk",
            );
        }
        let path = entry.path();
        let name = entry.file_name();
        if entry.file_type().map_err(io_at(&path))?.is_dir() {
            let walked = name
                .to_str()
                .is_some_and(|text| !text.starts_with('.') && !NOT_WALKED.contains(&text));
            if walked && depth > 0 && !holds_git(&path)? {
                walk(&path, depth.saturating_sub(1), keep, limit, visited, out)?;
            }
        } else if name.to_str().is_some_and(keep) {
            out.push(path);
        }
    }
    Ok(())
}

/// Whether `dir` is a checkout of its own: it holds a `.git` entry, file or
/// directory, as a worktree or a clone does.
fn holds_git(dir: &Path) -> Result<bool, CutError> {
    let git = dir.join(".git");
    match fs::symlink_metadata(&git) {
        Ok(_) => Ok(true),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(cause) => Err(io_at(&git)(cause)),
    }
}

/// The path `label` names under `root`, refused when it is not a plain relative
/// path.
fn target(root: &Path, label: &str) -> Result<PathBuf, CutError> {
    let mut path = root.to_path_buf();
    for part in label.split('/') {
        let mut components = Path::new(part).components();
        let plain = matches!(components.next(), Some(Component::Normal(_)))
            && components.next().is_none()
            && !part.contains(['\\', ':']);
        if !plain {
            return refuse(
                CutError::Outside {
                    label: label.to_owned(),
                },
                "target",
            );
        }
        path.push(part);
    }
    Ok(path)
}

/// `path` as a label: its parts below `root`, joined with `/`.
fn label_of(root: &Path, path: &Path) -> Result<String, CutError> {
    let outside = || CutError::Outside {
        label: path.display().to_string(),
    };
    let relative = match path.strip_prefix(root) {
        Ok(relative) => relative,
        Err(cause) => {
            lgwks_std::trace::debug!(error = %cause, path = ?path, "a site is not below the root");
            return refuse(outside(), "label_of");
        }
    };
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => match part.to_str() {
                Some(text) => parts.push(text),
                None => return refuse(outside(), "label_of"),
            },
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => return refuse(outside(), "label_of"),
        }
    }
    Ok(parts.join("/"))
}

/// `path` read whole, refused past the read bound.
fn read_text(path: &Path) -> Result<String, CutError> {
    let file = fs::File::open(path).map_err(io_at(path))?;
    let mut text = String::new();
    file.take(MAX_FILE_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(io_at(path))?;
    let too_large = || CutError::TooLarge {
        path: path.to_path_buf(),
        limit: MAX_FILE_BYTES,
    };
    let held = match u64::try_from(text.len()) {
        Ok(held) => held,
        Err(cause) => {
            lgwks_std::trace::debug!(error = %cause, path = ?path, "a length does not fit u64");
            return refuse(too_large(), "read_text");
        }
    };
    if held > MAX_FILE_BYTES {
        return refuse(too_large(), "read_text");
    }
    Ok(text)
}

/// The site `label` of `kind` under `root`.
fn site_at(root: &Path, label: String, kind: Kind) -> Result<Site, CutError> {
    let text = read_text(&target(root, &label)?)?;
    Ok(Site::new(label, kind, text))
}

/// Whether `name` is a manifest.
fn is_manifest(name: &str) -> bool {
    name == "Cargo.toml"
}

/// Whether `name` is a lock.
fn is_lock(name: &str) -> bool {
    name == "Cargo.lock"
}

/// Every site of the tree at `root`: each member's manifest, the four named
/// sites and every lock, sorted so one tree reads one way.
///
/// ```no_run
/// use lgwks_deps::release_pins::{drift, members_of, read_tree};
/// let sites = read_tree(std::path::Path::new("."))?;
/// assert!(drift(&sites, &members_of(&sites)?).is_empty());
/// # Ok::<(), lgwks_deps::release_pins::CutError>(())
/// ```
///
/// # Errors
///
/// [`CutError::Io`], [`CutError::TooLarge`] and [`CutError::TooMany`] when a
/// site cannot be read or a bound is passed.
pub fn read_tree(root: &Path) -> Result<Vec<Site>, CutError> {
    let manifests = files_under(&root.join("crates"), 1, is_manifest, MAX_ENTRIES)?;
    if manifests.len() > MAX_MEMBERS {
        return refuse(
            CutError::TooMany {
                what: "member manifests",
                limit: MAX_MEMBERS,
            },
            "read_tree",
        );
    }
    let locks = files_under(root, LOCK_DEPTH, is_lock, MAX_ENTRIES)?;
    if locks.len() > MAX_LOCKS {
        return refuse(
            CutError::TooMany {
                what: "locks",
                limit: MAX_LOCKS,
            },
            "read_tree",
        );
    }
    let mut sites = Vec::new();
    for path in &manifests {
        sites.push(site_at(root, label_of(root, path)?, Kind::Manifest)?);
    }
    for (label, kind) in NAMED {
        sites.push(site_at(root, label.to_owned(), kind)?);
    }
    for path in &locks {
        sites.push(site_at(root, label_of(root, path)?, Kind::Lock)?);
    }
    Ok(sites)
}

/// Writes each site of `after` whose text differs from the same site of
/// `before` under `root`, whole and durably, and returns their labels. A plan
/// already cut writes nothing.
///
/// # Errors
///
/// [`CutError::Outside`] for trees that do not line up or a label that leaves
/// `root`, found before the first write, [`CutError::Locked`] when another
/// writer holds the tree's lock file (`.release-pins.lock`, taken for the writes
/// only), [`CutError::Changed`] when a file no longer holds the text it was read
/// with (every file is checked once the lock is held, so nothing at all is
/// written), and [`CutError::Io`] for a write that fails; files written before
/// it stay written, and the same plan run again finishes the rest. `cargo run
/// --locked` refuses a half-cut tree, so run the built
/// `target/debug/release-pins` again.
///
/// # Examples
///
/// ```
/// use lgwks_deps::release_pins::{write_tree, CutError, Kind, Site};
/// use std::path::Path;
/// let same = Site::new("README.md", Kind::Readme, "| `a` | 1.0.0 |\n");
/// let written = write_tree(Path::new("."), &[same.clone()], &[same])?;
/// assert!(written.is_empty());
/// let away = Site::new("../README.md", Kind::Readme, "");
/// let refused = write_tree(Path::new("."), &[away.clone()], &[away]);
/// assert!(matches!(refused, Err(CutError::Outside { .. })));
/// # Ok::<(), CutError>(())
/// ```
pub fn write_tree(root: &Path, before: &[Site], after: &[Site]) -> Result<Vec<String>, CutError> {
    if before.len() != after.len() {
        return refuse(
            CutError::Outside {
                label: "the trees differ in length".to_owned(),
            },
            "write_tree",
        );
    }
    let mut changed = Vec::new();
    for (old, new) in before.iter().zip(after) {
        if old.label != new.label {
            return refuse(
                CutError::Outside {
                    label: new.label.clone(),
                },
                "write_tree",
            );
        }
        let path = target(root, &new.label)?;
        if old.text != new.text {
            changed.push((path, old, new));
        }
    }
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let _held = lock_tree(root)?;
    for &(ref path, old, new) in &changed {
        if read_text(path)? != old.text {
            return refuse(
                CutError::Changed {
                    label: new.label.clone(),
                },
                "write_tree",
            );
        }
    }
    let mut written = Vec::with_capacity(changed.len());
    for (path, _, new) in changed {
        lgwks_std::fs::replace(&path, new.text.as_bytes())
            .map_err(|cause| io_at(&path)(io::Error::from(cause)))?;
        written.push(new.label.clone());
    }
    Ok(written)
}

/// The lock file of a tree, beside its manifests; it stays after a run, ignored by git.
const LOCK_NAME: &str = ".release-pins.lock";

/// The exclusive lock on the tree at `root`, held until the file drops, so two
/// writers never replace one path at once (`lgwks_std::fs::replace` takes one
/// writer per path).
fn lock_tree(root: &Path) -> Result<fs::File, CutError> {
    let path = root.join(LOCK_NAME);
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(io_at(&path))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => refuse(CutError::Locked { path }, "lock_tree"),
        Err(fs::TryLockError::Error(cause)) => Err(io_at(&path)(cause)),
    }
}

#[cfg(test)]
mod tests {
    use super::{CutError, Path, label_of};

    /// Whether `label` is the refusal of `path`.
    fn refused(label: &Result<String, CutError>) -> bool {
        matches!(label, Err(CutError::Outside { .. }))
    }

    #[test]
    fn label_of_joins_the_parts_below_the_root() {
        let label = label_of(Path::new("/root"), Path::new("/root/crates/a/Cargo.toml"));
        assert!(
            matches!(&label, Ok(text) if text == "crates/a/Cargo.toml"),
            "{label:?}"
        );
    }

    #[test]
    fn label_of_refuses_a_path_that_is_not_below_the_root() {
        let label = label_of(Path::new("/root"), Path::new("/elsewhere/Cargo.toml"));
        assert!(refused(&label), "{label:?}");
    }

    #[test]
    fn label_of_refuses_a_parent_step_below_the_root() {
        let label = label_of(Path::new("/root"), Path::new("/root/../Cargo.toml"));
        assert!(refused(&label), "{label:?}");
    }

    #[cfg(unix)]
    #[test]
    fn label_of_refuses_a_part_that_is_not_utf8() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        let bytes = OsString::from_vec(vec![b'a', 0xff]);
        let label = label_of(Path::new("/root"), &Path::new("/root").join(bytes));
        assert!(refused(&label), "{label:?}");
    }
}
