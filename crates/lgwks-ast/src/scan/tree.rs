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
//! - every file, when shipped code holds a file nobody could read or a path only
//!   a macro or a build knows.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use tree_sitter::Node;

use super::syntax::{self, Fielded, Tok};
use super::{TestSpan, cfg};

/// The longest path a declaration may add up to. Each declaration in a module
/// holds that module's path, so without a bound one long name costs its length
/// for every line below it. No system opens a longer one by name.
const MAX_PATH_BYTES: usize = 4096;

/// A file, and whether it owns its own directory (`true`) or the one named
/// after it, when it is loaded.
type Module<'t> = (&'t Path, bool);

/// A set of modules.
type Modules<'t> = BTreeSet<Module<'t>>;

/// The directory declarations at one place resolve in, for one way of loading
/// the file.
#[derive(Clone)]
struct Dir {
    /// Where `#[path]` starts.
    at: PathBuf,
    /// The directory below `at` a plain `mod` adds, when the file does not own
    /// `at`. An inline module or a function body takes it away.
    own: Option<PathBuf>,
}

impl Dir {
    /// The directory a plain `mod` starts from.
    fn plain(&self) -> PathBuf {
        match self.own {
            Some(ref own) => self.at.join(own),
            None => self.at.clone(),
        }
    }

    /// The directory inside an inline module of this one.
    fn inside(&self, name: &str, path: Option<&str>) -> Self {
        Self {
            at: match path {
                Some(path) => self.at.join(path),
                None => self.plain().join(name),
            },
            own: None,
        }
    }
}

/// One declaration that loads a file.
struct Load {
    /// Whether only a test build reads it.
    test: bool,
    /// The files it may load, each with whether that file then owns its own
    /// directory: first when the declaring file owns its own, then when not.
    targets: [Vec<(PathBuf, bool)>; 2],
}

impl Load {
    /// The files loaded, for a declaring file that `owns` its directory or not.
    const fn from(&self, owns: bool) -> &Vec<(PathBuf, bool)> {
        let [ref owned, ref named] = self.targets;
        if owns { owned } else { named }
    }
}

/// What one file loads.
#[derive(Default)]
pub(super) struct Reading {
    /// Its declarations and its shipped `include!`s of a written path.
    loads: Vec<Load>,
    /// File names its shipped macros name, `x.rs` or `x/mod.rs`.
    names: BTreeSet<String>,
    /// Whether it may load a file it does not name.
    blind: bool,
}

impl Reading {
    /// The reading of a file nobody could read: it may load any other.
    pub(super) const fn unread() -> Self {
        Self {
            loads: Vec::new(),
            names: BTreeSet::new(),
            blind: true,
        }
    }

    /// What the parsed `source` of `file` loads.
    ///
    /// The walk holds a stack of nodes, so a deep tree costs heap and never
    /// call stack.
    pub(super) fn of(file: &Path, source: &str, root: Node<'_>) -> Self {
        let mut reading = Self::default();
        // Nothing loads a file without one of these words, and most items hold
        // neither, so those are not walked.
        let words = |item: &Node<'_>| {
            let text = syntax::text(source, *item);
            text.contains("mod") || text.contains("include")
        };
        let mut items = syntax::named_kids(root);
        items.retain(words);
        if items.is_empty() {
            return reading;
        }
        let spans = cfg::test_only_spans(source, root);
        let at = parent(file);
        let stem = file.file_stem().map(PathBuf::from);
        let top = Rc::new([None, stem].map(|own| Dir {
            at: at.clone(),
            own,
        }));
        let mut pending: Vec<_> = items
            .into_iter()
            .map(|item| (item, Rc::clone(&top)))
            .collect();
        while let Some((node, dirs)) = pending.pop() {
            let test = covers(&spans, node.start_byte());
            match node.kind() {
                "mod_item" => {
                    if let Some((body, inside)) = reading.module(source, node, &dirs, test) {
                        pending.push((body, Rc::new(inside)));
                    }
                    continue;
                }
                "macro_invocation" if includes(source, node) => {
                    if !test && let Some(tree) = syntax::macro_tokens(node) {
                        reading.include(&at, &syntax::tokens(source, tree));
                    }
                    continue;
                }
                "token_tree" => {
                    if !test {
                        reading.macro_text(&at, &syntax::tokens(source, node));
                    }
                    continue;
                }
                _ => {}
            }
            let named = |dir: &Dir| dir.own.is_some();
            let inside = if node.kind() == "block" && dirs.iter().any(named) {
                Rc::new(dirs.as_ref().clone().map(|dir| Dir { own: None, ..dir }))
            } else {
                dirs
            };
            for child in syntax::named_kids(node) {
                pending.push((child, Rc::clone(&inside)));
            }
        }
        reading
    }

    /// Read one `mod`: the file it loads, or the body still to walk with the
    /// directories inside it.
    fn module<'t>(
        &mut self,
        source: &str,
        item: Node<'t>,
        dirs: &[Dir; 2],
        test: bool,
    ) -> Option<(Node<'t>, [Dir; 2])> {
        let name = syntax::unraw(syntax::text(source, item.by_field("name")?));
        let paths = Paths::of(source, item);
        let body = item.by_field("body");
        // Which directory a conditional path gives an inline module depends on
        // the build. Whatever is not known here loads nothing under test, and
        // may load anything in shipped code.
        let inside = dirs
            .clone()
            .map(|dir| dir.inside(name, paths.always.as_deref()));
        let long = |dir: &Dir| dir.at.as_os_str().len() > MAX_PATH_BYTES;
        if paths.unknown
            || inside.iter().any(long)
            || (body.is_some() && !paths.conditional.is_empty())
        {
            self.blind |= !test;
            return None;
        }
        if let Some(body) = body {
            return Some((body, inside));
        }
        let targets = dirs.clone().map(|dir| {
            let mut found: Vec<(PathBuf, bool)> = paths
                .conditional
                .iter()
                .chain(&paths.always)
                .map(|path| (normal(&dir.at.join(path)), true))
                .collect();
            if paths.always.is_none() {
                let plain = dir.plain();
                found.push((normal(&plain.join(format!("{name}.rs"))), false));
                found.push((normal(&plain.join(name).join("mod.rs")), true));
            }
            found
        });
        self.loads.push(Load { test, targets });
        None
    }

    /// Read the arguments of an `include!` in shipped code. A written path is
    /// from the file's own directory; one a macro ends in (`concat!(.., "/x.rs")`)
    /// is known by its file name; any other is not known.
    fn include(&mut self, at: &Path, arguments: &[Tok]) {
        let arguments = match arguments {
            &[ref rest @ .., ref last] if last.punct() == Some(",") => rest,
            whole => whole,
        };
        let only = arguments.first().filter(|_| arguments.len() == 1);
        if let Some(path) = only.and_then(Tok::literal).and_then(written) {
            let target = vec![(normal(&at.join(path)), true)];
            self.loads.push(Load {
                test: false,
                targets: [target.clone(), target],
            });
            return;
        }
        let ending = last_token(arguments)
            .and_then(Tok::literal)
            .and_then(written);
        match ending.as_deref().and_then(|path| path.rsplit_once('/')) {
            Some((_, name)) => {
                self.names.insert(name.to_owned());
            }
            None => self.blind = true,
        }
    }

    /// Read what a shipped macro's own text would load: `include!(..)`,
    /// `mod x;` and `#[path = ".."]`, wherever the macro puts them.
    fn macro_text(&mut self, at: &Path, tokens: &[Tok]) {
        for (index, token) in tokens.iter().enumerate() {
            let after = |offset: usize| tokens.get(index.saturating_add(offset));
            let punct = |offset: usize, text: &str| {
                after(offset)
                    .and_then(Tok::punct)
                    .is_some_and(|found| found == text)
            };
            if token.ident() == Some("include")
                && punct(1, "!")
                && let Some(arguments) = after(2).and_then(Tok::group)
            {
                self.include(at, arguments);
            } else if token.ident() == Some("mod") && punct(2, ";") {
                match after(1).and_then(Tok::ident) {
                    Some(name) => {
                        let name = syntax::unraw(name);
                        self.names.insert(format!("{name}.rs"));
                        self.names.insert(format!("{name}/mod.rs"));
                    }
                    None => self.blind = true,
                }
            } else if token.punct() == Some("#")
                && let Some(attribute) = after(1).and_then(Tok::group)
            {
                let mut paths = Vec::new();
                self.blind |= !path_values(attribute, &mut paths);
                self.names.extend(paths.iter().filter_map(base_name));
            }
            if let Some(inner) = token.group() {
                self.macro_text(at, inner);
            }
        }
    }
}

/// The `#[path]`s written above one `mod`.
#[derive(Default)]
struct Paths {
    /// The path every build reads.
    always: Option<String>,
    /// The paths a `cfg_attr` writes in some builds.
    conditional: Vec<String>,
    /// Whether one is not a path written out here.
    unknown: bool,
}

impl Paths {
    /// The paths above `item`.
    fn of(source: &str, item: Node<'_>) -> Self {
        let mut found = Self::default();
        for attribute in syntax::attributes(item) {
            let Some(attribute) = syntax::attribute(source, attribute) else {
                continue;
            };
            match attribute.path.single() {
                Some("path") => {
                    let path = attribute
                        .value
                        .and_then(|value| written(syntax::text(source, value)));
                    found.unknown |= path.is_none();
                    if found.always.is_none() {
                        found.always = path;
                    }
                }
                Some("cfg_attr") => {
                    if let Some(tree) = attribute.arguments {
                        let tokens = syntax::tokens(source, tree);
                        found.unknown |= !path_values(&tokens, &mut found.conditional);
                    }
                }
                _ => {}
            }
        }
        found
    }
}

/// Append every `path = ".."` in the tokens of an attribute, and say whether
/// each was written out.
fn path_values(tokens: &[Tok], paths: &mut Vec<String>) -> bool {
    let mut known = true;
    for (index, token) in tokens.iter().enumerate() {
        let after = |offset: usize| tokens.get(index.saturating_add(offset));
        if token.ident() == Some("path") && after(1).and_then(Tok::punct) == Some("=") {
            match after(2).and_then(Tok::literal).and_then(written) {
                Some(path) => paths.push(path),
                None => known = false,
            }
        }
        if let Some(inner) = token.group() {
            known &= path_values(inner, paths);
        }
    }
    known
}

/// The text of a string literal, or `None` for any other token, and for a string
/// with an escape or past [`MAX_PATH_BYTES`], which is no path this reads.
fn written(literal: &str) -> Option<String> {
    let raw = literal.strip_prefix('r');
    let quoted = match raw {
        Some(raw) => raw.trim_matches('#'),
        None => literal,
    };
    let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let read = inner.len() <= MAX_PATH_BYTES && (raw.is_some() || !inner.contains('\\'));
    read.then(|| inner.to_owned())
}

/// The last token of `tokens`, inside the groups it ends in.
fn last_token(tokens: &[Tok]) -> Option<&Tok> {
    let last = tokens.last()?;
    match last.group() {
        Some(inner) => last_token(inner),
        None => Some(last),
    }
}

/// Whether a macro invocation is `include!`.
fn includes(source: &str, invocation: Node<'_>) -> bool {
    invocation
        .by_field("macro")
        .and_then(|name| syntax::Path::of(source, name))
        .is_some_and(|path| path.last() == Some("include"))
}

/// Whether a span holds the byte `at`; the spans are in order and apart.
fn covers(spans: &[TestSpan], at: usize) -> bool {
    let after = spans.partition_point(|span| span.bytes.start <= at);
    after
        .checked_sub(1)
        .and_then(|index| spans.get(index))
        .is_some_and(|span| span.bytes.contains(&at))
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
pub(super) fn normal(path: &Path) -> PathBuf {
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

/// The files of one scan and what each loads, keyed by [`normal`] path.
#[derive(Default)]
pub(super) struct Tree {
    /// Every Rust file.
    files: BTreeMap<PathBuf, Reading>,
    /// Every directory with a manifest.
    packages: BTreeSet<PathBuf>,
    /// Every file a manifest names.
    named_roots: BTreeSet<PathBuf>,
}

impl Tree {
    /// Hold what `file` loads. A file named twice keeps the first reading, and
    /// stays unread when either was.
    pub(super) fn insert(&mut self, file: &Path, reading: Reading) {
        let blind = reading.blind;
        self.files.entry(normal(file)).or_insert(reading).blind |= blind;
    }

    /// Hold the crate roots of the manifest at `file`: every string in it that
    /// ends in `.rs`, a target's `path` and the package's `build` among them.
    pub(super) fn manifest(&mut self, file: &Path, text: &str) {
        let at = parent(file);
        let strings = text.split(['"', '\'']).filter(|part| part.ends_with(".rs"));
        self.named_roots
            .extend(strings.map(|path| normal(&at.join(path))));
        self.packages.insert(normal(&at));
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
    /// makes one.
    fn is_package(&self, dir: &Path) -> bool {
        let below_src = dir.components().any(|part| part.as_os_str() == "src");
        !below_src || self.packages.contains(dir)
    }

    /// The modules of the set among `targets`.
    fn held<'t>(&'t self, targets: &[(PathBuf, bool)]) -> impl Iterator<Item = Module<'t>> {
        targets.iter().filter_map(|target| {
            let (file, _) = self.files.get_key_value(&target.0)?;
            Some((file.as_path(), target.1))
        })
    }

    /// The files only a test build compiles.
    pub(super) fn test_only(&self) -> BTreeSet<&Path> {
        let mut loaded: BTreeSet<&Path> = BTreeSet::new();
        for (file, reading) in &self.files {
            for target in reading.loads.iter().flat_map(|load| &load.targets) {
                loaded.extend(self.held(target).map(|at| at.0).filter(|at| at != file));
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
        let shipped: BTreeSet<&Path> = found.0.into_iter().map(|at| at.0).collect();
        let blind = |file: &&Path| self.files.get(*file).is_some_and(|reading| reading.blind);
        if shipped.iter().any(blind) {
            return BTreeSet::new();
        }
        let tested = found.1.into_iter().map(|at| at.0);
        tested.filter(|file| !shipped.contains(file)).collect()
    }

    /// The modules shipped code reaches from `seeds`, and those test-only
    /// declarations reach beyond them.
    fn settle<'t>(&'t self, seeds: &BTreeSet<&'t Path>) -> (Modules<'t>, Modules<'t>) {
        let named = self.by_name();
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
            for name in &reading.names {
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
                let [ref owned, ref plain] = load.targets;
                if load.test && (!unsure || owned == plain) {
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
