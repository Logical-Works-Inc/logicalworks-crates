//! Which files of a crate only a test build compiles, read from the `mod`
//! declarations that load them (#946, ADR 0135).
//!
//! A file does not say whether it is test code: the declarations that load it
//! do. The paths are rustc's (Reference, "Modules"). A plain `mod b;` loads
//! `b.rs` or `b/mod.rs` in the directory its file owns: its own directory for a
//! crate root, a `mod.rs` and a file `#[path]` or `include!` named, and `a/` for
//! a plain `a.rs`. `#[path]` starts from the file's own directory, and an inline
//! module adds its name, or its own `#[path]`, to both. So one file is read two
//! ways, and a [`Module`] is a file with the way it was loaded.
//!
//! A file is test code when some test-only declaration reaches it and no shipped
//! one does. Whatever the source leaves open counts as shipped:
//!
//! - a crate root, by the name cargo finds it under or by its manifest's path;
//! - a file nothing in the set loads, and files that only load each other;
//! - a file shipped code includes, or a macro names, judged by its file name;
//! - what a test-only declaration may load, when its own file could be read
//!   either way because the file that loads it is not in the set;
//! - every file, when shipped code loads one nobody read ([`may_hold_code`],
//!   [`Tree::strays`]), a manifest's crate root is no `.rs` file, a path only a
//!   macro knows, or the paths asked for are past [`MAX_LOADED_BYTES`]: what is
//!   not read may load any other.
//!
//! Files are held by absolute path, so the directory a scan runs in changes no
//! answer. Links are not followed: a `..` after one is read as text.

mod macro_text;
mod reading;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

use reading::Reading;
use tree_sitter::Node;

/// The most bytes of paths the declarations of one scan may ask for, counted
/// for every way each file may be loaded. About 180,000 declarations fit at
/// ordinary lengths. A file that asks for more is read as unread.
const MAX_LOADED_BYTES: usize = 64 * 1024 * 1024;

/// A file, and whether it owns its own directory (`true`) or the one named
/// after it, when it is loaded.
type Module<'t> = (&'t Path, bool);

/// A set of modules.
type Modules<'t> = BTreeSet<Module<'t>>;

/// Whether a path the set does not hold may still hold Rust: it is on the disk,
/// behind a link or outside the scan; it is no `.rs` file, which no scan reads;
/// or it is spelled for another system, where `\\` parts it. Otherwise no build
/// has the file, as in a template or for the plain name beside a path for each
/// system.
fn may_hold_code(path: &Path) -> bool {
    let foreign = std::path::MAIN_SEPARATOR == '/' && path.to_string_lossy().contains('\\');
    foreign || is_there(path) || !is_rust(path)
}

/// Whether a path is on the disk, or cannot be shown not to be.
fn is_there(path: &Path) -> bool {
    !std::fs::symlink_metadata(path).is_err_and(|cause| is_absent(&cause))
}

/// Whether an error says that there is nothing at a path.
fn is_absent(cause: &io::Error) -> bool {
    matches!(
        cause.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether a path is one a scan reads as Rust.
fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
}

/// Whether a path is a package manifest's.
pub(super) fn is_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "Cargo.toml")
}

/// The directory a file is in.
fn parent(file: &Path) -> PathBuf {
    match file.parent() {
        Some(parent) => parent.to_path_buf(),
        None => PathBuf::new(),
    }
}

/// The last component of a path as text.
fn base_name(path: impl AsRef<Path>) -> Option<String> {
    let name = path.as_ref().file_name()?;
    Some(name.to_string_lossy().into_owned())
}

/// A path with `.` dropped and each `..` taking back the part before it, so two
/// spellings of one file compare equal.
fn normal(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                parts.pop();
            }
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir
            | Component::Normal(_) => parts.push(part),
        }
    }
    parts.iter().collect()
}

/// A manifest's text with each escape that names a character by its number read.
/// No other escape stands for a character of a usual path.
fn unescaped(text: &str) -> String {
    let mut parts = text.split('\\');
    let mut read = String::from(parts.next().unwrap_or_default());
    for part in parts {
        let digits = match part.chars().next() {
            Some('x') => 2,
            Some('u') => 4,
            Some('U') => 8,
            _ => 0_usize,
        };
        let named = part
            .get(1..digits.saturating_add(1))
            .filter(|_| digits > 0)
            .and_then(|code| {
                code.chars().try_fold(0_u32, |value, digit| {
                    value.checked_mul(16)?.checked_add(digit.to_digit(16)?)
                })
            })
            .and_then(char::from_u32);
        let rest = match named {
            Some(character) => {
                read.push(character);
                part.get(digits.saturating_add(1)..)
            }
            None => {
                read.push('\\');
                Some(part)
            }
        };
        read.push_str(rest.unwrap_or_default());
    }
    read
}

/// A string of a manifest without the line break its first line may be, which TOML
/// drops after `"""`, or after a backslash with the blanks that follow.
fn on_one_line(part: &str) -> &str {
    let text = part.strip_prefix('\\').unwrap_or(part);
    let breaks = text.trim_start_matches([' ', '\t', '\r']).starts_with('\n');
    if breaks { text.trim_start() } else { part }
}

/// Whether the text before a string of a manifest makes it the value of a `path`
/// or a `build`, whichever table that is in. A quoted key is the string before
/// that. A longer key that ends in one of the two (`config-path`) is another.
fn is_target(earlier: &str, before: &str) -> bool {
    let Some(key) = before.trim_end().strip_suffix('=').map(str::trim_end) else {
        return false;
    };
    let key = if key.is_empty() { earlier } else { key };
    let bare = |letter: char| letter.is_alphanumeric() || matches!(letter, '-' | '_');
    let name = key.rsplit(|letter| !bare(letter)).next();
    matches!(name, Some("path" | "build"))
}

/// The files of one scan and what each loads, by [`Tree::key`].
pub(super) struct Tree {
    /// The working directory, which relative paths start from, or `None` when
    /// the system does not name it: then nothing is test code.
    cwd: Option<PathBuf>,
    /// Every Rust file.
    files: BTreeMap<PathBuf, Reading>,
    /// Every directory with a manifest.
    packages: BTreeSet<PathBuf>,
    /// Every `.rs` file a manifest names.
    named_roots: BTreeSet<PathBuf>,
    /// Every other path a manifest gives as a `path` or a `build`, and that
    /// manifest. One that is a file is a crate root; a dependency's is not.
    other_roots: BTreeMap<PathBuf, PathBuf>,
    /// How many more bytes of paths the files to come may ask for.
    left: usize,
    /// The first file that asked for more than was left.
    past: Option<PathBuf>,
}

impl Tree {
    /// A tree of no files.
    pub(super) fn new() -> Self {
        let cwd = match std::env::current_dir() {
            Ok(cwd) => Some(cwd),
            Err(cause) => {
                tracing::warn!(%cause, "no working directory: no file is read as test code");
                None
            }
        };
        Self {
            cwd,
            files: BTreeMap::new(),
            packages: BTreeSet::new(),
            named_roots: BTreeSet::new(),
            other_roots: BTreeMap::new(),
            left: MAX_LOADED_BYTES,
            past: None,
        }
    }

    /// The one path a file is held under, however it is spelled.
    pub(super) fn key(&self, path: &Path) -> PathBuf {
        match self.cwd {
            Some(ref cwd) => normal(&cwd.join(path)),
            None => normal(path),
        }
    }

    /// Hold what the parsed `text` of the file at `key` loads.
    pub(super) fn read(&mut self, key: PathBuf, text: &str, root: Node<'_>) {
        let reading = Reading::of(&key, text, root, self.left);
        if reading.spent > self.left {
            tracing::debug!(file = %key.display(), left = self.left, "paths past the bound");
            self.past.get_or_insert_with(|| key.clone());
            self.unread(key);
            return;
        }
        self.left = self.left.saturating_sub(reading.spent);
        self.insert(key, reading);
    }

    /// Hold the file at `key` as one nobody could read.
    pub(super) fn unread(&mut self, key: PathBuf) {
        self.insert(key, Reading::unread());
    }

    /// Hold a reading. A file named twice keeps the first, and stays unread when
    /// either was.
    fn insert(&mut self, key: PathBuf, reading: Reading) {
        let blind = reading.blind;
        self.files.entry(key).or_insert(reading).blind |= blind;
    }

    /// Hold the crate roots of the manifest at `key`: every string in it that
    /// ends in `.rs`, a target's `path` and the package's `build` among them, and
    /// whatever else is one of those two. An escape may spell any of it.
    pub(super) fn manifest(&mut self, key: &Path, text: &str) {
        let at = parent(key);
        for text in [text, &unescaped(text)] {
            let (mut earlier, mut before) = ("", "");
            for part in text.split(['"', '\'']).filter(|part| !part.is_empty()) {
                let part = on_one_line(part);
                if is_rust(Path::new(part)) {
                    self.named_roots.insert(normal(&at.join(part)));
                } else if is_target(earlier, before) {
                    self.other_roots
                        .insert(normal(&at.join(part)), key.to_path_buf());
                }
                (earlier, before) = (before, part);
            }
        }
        self.packages.insert(at);
    }

    /// Whether cargo builds `file` as a crate of its own outside a test run.
    fn is_root(&self, file: &Path) -> bool {
        if self.named_roots.contains(file) {
            return true;
        }
        let at = parent(file);
        match (base_name(file).as_deref(), base_name(&at).as_deref()) {
            (Some("lib.rs" | "main.rs"), _) | (_, Some("bin")) => true,
            (Some("build.rs"), _) => self.is_package(&at),
            (_, Some("examples" | "benches")) => self.is_package(&parent(&at)),
            _ => false,
        }
    }

    /// Whether `file`, loaded by nothing in the set, owns its own directory in
    /// every build that reads it: a crate root and a `mod.rs` do, and any other
    /// may be a plain module whose parent the scan was not given.
    fn owns_its_directory(&self, file: &Path) -> bool {
        let at = parent(file);
        self.is_root(file)
            || base_name(file).as_deref() == Some("mod.rs")
            || (base_name(&at).as_deref() == Some("tests") && self.is_package(&parent(&at)))
    }

    /// Whether `dir` is a package's own directory. A module may share the name
    /// of a directory cargo searches for crates, so below `src` only a manifest
    /// makes one. The `src` is the nearest package's, or with none known one
    /// below the working directory: where a checkout is kept says nothing.
    fn is_package(&self, dir: &Path) -> bool {
        let package = dir.ancestors().find(|&above| self.packages.contains(above));
        let inside = match package.or(self.cwd.as_deref()) {
            Some(above) => dir.strip_prefix(above).unwrap_or(dir),
            None => dir,
        };
        !inside.components().any(|part| part.as_os_str() == "src")
    }

    /// The modules of the set among `targets`.
    fn held(&self, targets: Vec<(PathBuf, bool)>) -> impl Iterator<Item = Module<'_>> {
        targets.into_iter().filter_map(|(path, owns)| {
            let (file, _) = self.files.get_key_value(&path)?;
            Some((file.as_path(), owns))
        })
    }

    /// The first file through which shipped code may load one nobody read, and so
    /// any other: a shipped file, or a manifest with such a crate root.
    fn unread_by<'t>(&'t self, shipped: &Modules<'t>) -> Option<&'t Path> {
        let mut roots = self.other_roots.iter();
        let is_unread = |root: &Path| root.is_file() && !self.files.contains_key(root);
        if let Some((_, manifest)) = roots.find(|&(root, _)| is_unread(root)) {
            return Some(manifest);
        }
        let named = self.by_name();
        let strays = self.strays(shipped);
        let is_read = |names: &Vec<String>, needed: bool| {
            let mut names = names.iter();
            strays.as_ref().is_some_and(|strays| {
                !names.clone().any(|name| strays.contains(name))
                    && (!needed || names.any(|name| named.contains_key(name)))
            })
        };
        let mut modules = shipped.iter().copied();
        let unread = modules.find(|&(file, owns)| {
            self.files.get(file).is_none_or(|reading| {
                let mut names = reading.names.iter();
                let mut loads = reading.loads.iter().filter(|load| !load.test);
                reading.blind
                    || names.any(|(names, needed)| !is_read(names, *needed))
                    || loads.any(|load| {
                        load.from(owns).iter().any(|target| {
                            !self.files.contains_key(&target.0)
                                && (load.included || may_hold_code(&target.0))
                        })
                    })
            })
        });
        unread.map(|module| module.0)
    }

    /// The names a macro would call the Rust files that are on the disk beside
    /// shipped ones and not in the set, such as one behind a link; `None` when a
    /// directory cannot be listed. The file a macro is called in has its `mod`s
    /// beside it, and which file that is the macro's text does not say.
    fn strays(&self, shipped: &Modules<'_>) -> Option<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        let mut readings = shipped.iter().filter_map(|module| self.files.get(module.0));
        if readings.all(|reading| reading.names.is_empty()) {
            return Some(found);
        }
        let directories: BTreeSet<PathBuf> = shipped
            .iter()
            .map(|&(file, owns)| {
                if owns {
                    parent(file)
                } else {
                    file.with_extension("")
                }
            })
            .collect();
        for directory in directories {
            let listed = std::fs::read_dir(&directory).and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<io::Result<Vec<_>>>()
            });
            let names = match listed {
                Ok(names) => names,
                Err(cause) if is_absent(&cause) => continue,
                Err(cause) => {
                    tracing::warn!(%cause, directory = %directory.display(), "not listed");
                    return None;
                }
            };
            for name in names {
                let path = directory.join(&name);
                let name = name.to_string_lossy();
                if is_rust(&path) {
                    if !self.files.contains_key(&path) {
                        found.insert(name.into_owned());
                    }
                    continue;
                }
                let inside = path.join("mod.rs");
                if !self.files.contains_key(&inside) && is_there(&inside) {
                    found.insert(format!("{name}/mod.rs"));
                }
            }
        }
        Some(found)
    }

    /// The files only a test build compiles. When there may be some but for a file
    /// nobody read, there are none, and the file that may load it is second.
    pub(super) fn test_only(&self) -> (BTreeSet<&Path>, Option<&Path>) {
        if self.cwd.is_none() {
            return (BTreeSet::new(), None);
        }
        let mut loaded: BTreeSet<&Path> = BTreeSet::new();
        for (file, reading) in &self.files {
            for load in &reading.loads {
                let targets = [load.from(true), load.from(false)];
                let held = targets.into_iter().flat_map(|target| self.held(target));
                loaded.extend(held.map(|at| at.0).filter(|at| at != file));
            }
        }
        let every = || self.files.keys().map(PathBuf::as_path);
        let mut seeds: BTreeSet<&Path> = every()
            .filter(|&file| self.is_root(file) || !loaded.contains(file))
            .collect();
        let mut found = self.settle(&seeds);
        // Files that only load each other are reached from nowhere: they ship.
        let reached: BTreeSet<&Path> = found.0.iter().chain(&found.1).map(|at| at.0).collect();
        if every().any(|file| !reached.contains(file)) {
            seeds.extend(every().filter(|file| !reached.contains(file)));
            found = self.settle(&seeds);
        }
        let shipped: BTreeSet<&Path> = found.0.iter().map(|at| at.0).collect();
        let mut tested: BTreeSet<&Path> = found.1.iter().map(|at| at.0).collect();
        tested.retain(|file| !shipped.contains(file));
        if tested.is_empty() {
            return (tested, self.past.as_deref());
        }
        match self.unread_by(&found.0) {
            Some(blamed) => (BTreeSet::new(), Some(blamed)),
            None => (tested, None),
        }
    }

    /// The modules shipped code reaches from `seeds`, and those test-only
    /// declarations reach beyond them.
    fn settle<'t>(&'t self, seeds: &BTreeSet<&'t Path>) -> (Modules<'t>, Modules<'t>) {
        let named = self.by_name();
        // What a name loads does not depend on the file that names it, so each
        // is followed once however many macros hold it.
        let mut followed: BTreeSet<&String> = BTreeSet::new();
        let mut shipped = Modules::new();
        let mut pending: Vec<Module<'t>> = Vec::new();
        for &seed in seeds {
            pending.push((seed, true));
            if !self.owns_its_directory(seed) {
                pending.push((seed, false));
            }
        }
        while let Some(module) = pending.pop() {
            if !shipped.insert(module) {
                continue;
            }
            let Some(reading) = self.files.get(module.0) else {
                continue;
            };
            for load in reading.loads.iter().filter(|load| !load.test) {
                pending.extend(self.held(load.from(module.1)));
            }
            for name in reading.names.keys().flatten() {
                if !followed.insert(name) {
                    continue;
                }
                for &file in named.get(name).into_iter().flatten() {
                    pending.extend([(file, true), (file, false)]);
                }
            }
        }
        for module in &shipped {
            // Read both ways, a file's test-only declarations count only where
            // the two readings agree on what they load.
            let unsure = shipped.contains(&(module.0, !module.1));
            let loads = self
                .files
                .get(module.0)
                .into_iter()
                .flat_map(|read| &read.loads);
            for load in loads {
                if load.test && (!unsure || load.from(true) == load.from(false)) {
                    pending.extend(self.held(load.from(module.1)));
                }
            }
        }
        let mut tested = Modules::new();
        while let Some(module) = pending.pop() {
            if shipped.contains(&module) || !tested.insert(module) {
                continue;
            }
            let loads = self
                .files
                .get(module.0)
                .into_iter()
                .flat_map(|read| &read.loads);
            for load in loads {
                pending.extend(self.held(load.from(module.1)));
            }
        }
        (shipped, tested)
    }

    /// The files by the name a macro would call them: `x.rs`, or `x/mod.rs`.
    fn by_name(&self) -> BTreeMap<String, Vec<&Path>> {
        let mut named: BTreeMap<String, Vec<&Path>> = BTreeMap::new();
        for file in self.files.keys() {
            let Some(name) = base_name(file) else {
                continue;
            };
            if name == "mod.rs"
                && let Some(above) = base_name(parent(file))
            {
                named
                    .entry(format!("{above}/mod.rs"))
                    .or_default()
                    .push(file);
            }
            named.entry(name).or_default().push(file);
        }
        named
    }
}
