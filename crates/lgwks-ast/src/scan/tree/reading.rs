//! What one file loads: its `mod` declarations, its `include!`s, and what the
//! text of its macros may load.
//!
//! A path is held as its directory, shared by the declarations beside each
//! other, and its own text, and built when it is looked up. What a file asks for
//! is counted by [`Reading::spend`], because a few bytes under a long name ask
//! for a long path each.

use std::collections::BTreeMap;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tree_sitter::Node;

use super::macro_text::path_values;
use super::{base_name, normal, parent};
use crate::scan::syntax::{self, Fielded, Tok};
use crate::scan::{TestSpan, cfg};

/// The longest path a declaration may add up to. No system opens a longer one
/// by name.
const MAX_PATH_BYTES: usize = 4096;

/// The directory declarations at one place resolve in, for one way of loading
/// the file.
#[derive(Clone)]
pub(super) struct Dir {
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

    /// The bytes of its paths.
    fn bytes(&self) -> usize {
        let own = self.own.iter().map(|own| own.as_os_str().len());
        own.fold(self.at.as_os_str().len(), usize::saturating_add)
    }
}

/// The directory of one place: first when the declaring file owns its own, then
/// when not.
pub(super) type Dirs = [Dir; 2];

/// One declaration that loads a file.
pub(super) struct Load {
    /// Whether only a test build reads it.
    pub(super) test: bool,
    /// Whether it is an `include!`, which a build may write the file of.
    pub(super) included: bool,
    /// Where it stands.
    dirs: Rc<Dirs>,
    /// The name it is looked for by when no written path is read.
    name: Option<String>,
    /// The paths written for it, each of a file that owns its own directory.
    paths: Vec<String>,
}

impl Load {
    /// The files it may load, each with whether that file then owns its own
    /// directory, for a declaring file that `owns` its directory or not.
    pub(super) fn from(&self, owns: bool) -> Vec<(PathBuf, bool)> {
        let [ref owned, ref named] = *self.dirs;
        let dir = if owns { owned } else { named };
        let mut found: Vec<(PathBuf, bool)> = self
            .paths
            .iter()
            .map(|path| (normal(&dir.at.join(path)), true))
            .collect();
        if let Some(ref name) = self.name {
            let plain = dir.plain();
            found.push((normal(&plain.join(format!("{name}.rs"))), false));
            found.push((normal(&plain.join(name).join("mod.rs")), true));
        }
        found
    }

    /// The bytes it holds, and those of every path it may be asked for.
    fn bytes(&self) -> usize {
        let texts = self.paths.iter().chain(&self.name);
        let written = texts.fold(0, |sum: usize, text| sum.saturating_add(text.len()));
        let dirs = self.dirs.iter().map(Dir::bytes);
        let dirs = dirs.fold(0, usize::saturating_add);
        let targets = self.paths.len().saturating_add(2);
        dirs.saturating_mul(targets)
            .saturating_add(written.saturating_mul(4))
            .saturating_add(size_of::<Self>())
    }
}

/// What one file loads.
#[derive(Default)]
pub(super) struct Reading {
    /// Its declarations and its shipped `include!`s of a written path.
    pub(super) loads: Vec<Load>,
    /// The files its shipped macros load, each by the names it may have (`x.rs`
    /// or `x/mod.rs`), and whether the set must hold it.
    pub(super) names: BTreeMap<Vec<String>, bool>,
    /// Whether it may load a file it does not name.
    pub(super) blind: bool,
    /// The bytes of the paths it asks for.
    pub(super) spent: usize,
}

impl Reading {
    /// The reading of a file nobody could read: it may load any other.
    pub(super) const fn unread() -> Self {
        Self {
            loads: Vec::new(),
            names: BTreeMap::new(),
            blind: true,
            spent: 0,
        }
    }

    /// What the parsed `source` of `file` loads. The walk stops once more than
    /// `limit` bytes of paths are asked for, and then holds only some of it.
    ///
    /// The walk holds a stack of nodes, so a deep tree costs heap and never
    /// call stack.
    pub(super) fn of(file: &Path, source: &str, root: Node<'_>, limit: usize) -> Self {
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
        let top = reading.hold([None, stem].map(|own| Dir {
            at: at.clone(),
            own,
        }));
        let mut pending: Vec<_> = items
            .into_iter()
            .map(|item| (item, Rc::clone(&top)))
            .collect();
        while let Some((node, dirs)) = pending.pop() {
            if reading.spent > limit {
                break;
            }
            let test = covers(&spans, node.start_byte());
            match node.kind() {
                "mod_item" => {
                    pending.extend(reading.module(source, node, &dirs, test));
                    continue;
                }
                "macro_invocation" if includes(source, node) => {
                    if !test && let Some(tree) = syntax::macro_tokens(node) {
                        reading.include(Some(&top), &syntax::tokens(source, tree));
                    }
                    continue;
                }
                "token_tree" => {
                    if !test {
                        reading.macro_text(&syntax::tokens(source, node));
                    }
                    continue;
                }
                // `include!` under another name is not looked for.
                "use_as_clause" => {
                    let from = node.by_field("path");
                    let from = from.and_then(|path| syntax::Path::of(source, path));
                    let renamed = from.is_some_and(|path| path.last() == Some("include"));
                    reading.blind |= renamed && !test;
                }
                _ => {}
            }
            let named = |dir: &Dir| dir.own.is_some();
            let inside = if node.kind() == "block" && dirs.iter().any(named) {
                reading.hold(dirs.as_ref().clone().map(|dir| Dir { own: None, ..dir }))
            } else {
                dirs
            };
            for child in syntax::named_kids(node) {
                pending.push((child, Rc::clone(&inside)));
            }
        }
        reading
    }

    /// Count `bytes` of path text this file asks for.
    const fn spend(&mut self, bytes: usize) {
        self.spent = self.spent.saturating_add(bytes);
    }

    /// Hold the directories of one place.
    fn hold(&mut self, dirs: Dirs) -> Rc<Dirs> {
        for dir in &dirs {
            self.spend(dir.bytes());
        }
        self.spend(size_of::<Dirs>());
        Rc::new(dirs)
    }

    /// Hold one declaration.
    fn load(&mut self, load: Load) {
        self.spend(load.bytes());
        self.loads.push(load);
    }

    /// Read one `mod`: the file it loads, or the body still to walk with the
    /// directories inside it.
    fn module<'t>(
        &mut self,
        source: &str,
        item: Node<'t>,
        dirs: &Rc<Dirs>,
        test: bool,
    ) -> Option<(Node<'t>, Rc<Dirs>)> {
        let name = syntax::unraw(syntax::text(source, item.by_field("name")?));
        let mut paths = Paths::of(source, item);
        let always = paths.always.as_deref();
        // The `x` of `x/mod.rs` is as long as the directory of a body.
        let inside = dirs.as_ref().clone().map(|dir| dir.inside(name, always));
        let long = |dir: &Dir| dir.at.as_os_str().len() > MAX_PATH_BYTES;
        let body = item.by_field("body");
        // Which directory a conditional path gives an inline module depends on
        // the build. Whatever is not known here loads nothing under test, and
        // may load anything in shipped code.
        if paths.unknown
            || inside.iter().any(long)
            || (body.is_some() && !paths.conditional.is_empty())
        {
            self.blind |= !test;
            return None;
        }
        if let Some(body) = body {
            return Some((body, self.hold(inside)));
        }
        let name = paths.always.is_none().then(|| name.to_owned());
        paths.conditional.extend(paths.always);
        self.load(Load {
            test,
            included: false,
            dirs: Rc::clone(dirs),
            name,
            paths: paths.conditional,
        });
        None
    }

    /// Hold a file a macro loads, by the names it may have. The directory is not
    /// known, so one the set must hold is not looked for in one place alone.
    pub(super) fn name(&mut self, names: Vec<String>, needed: bool) {
        for name in &names {
            self.spend(name.len().saturating_add(size_of::<String>()));
        }
        *self.names.entry(names).or_default() |= needed;
    }

    /// Read the arguments of an `include!` in shipped code. A written path is
    /// from the directory of the file, `at`. Inside a macro's own text there is
    /// none, because it is that of the file the macro is called in, so there the
    /// file name is what is known. So it is of a path a macro ends in
    /// (`concat!(.., "/x.rs")`), and only one from `OUT_DIR` need not be in the
    /// set. Any other is unknown.
    pub(super) fn include(&mut self, at: Option<&Rc<Dirs>>, arguments: &[Tok]) {
        let arguments = match arguments {
            &[ref rest @ .., ref last] if last.punct() == Some(",") => rest,
            whole => whole,
        };
        let only = arguments.first().filter(|_| arguments.len() == 1);
        if let Some(path) = only.and_then(Tok::literal).and_then(written) {
            match at {
                Some(at) => self.load(Load {
                    test: false,
                    included: true,
                    dirs: Rc::clone(at),
                    name: None,
                    paths: vec![path],
                }),
                None => match base_name(path) {
                    Some(name) => self.name(vec![name], true),
                    None => self.blind = true,
                },
            }
            return;
        }
        let ending = last_token(arguments)
            .and_then(Tok::literal)
            .and_then(written);
        match ending.as_deref().and_then(|path| path.rsplit_once('/')) {
            Some((_, name)) => self.name(vec![name.to_owned()], !from_out_dir(arguments)),
            None => self.blind = true,
        }
    }
}

/// Whether tokens hold `env!("OUT_DIR")`, where a build script writes files no
/// scan of the sources reads.
fn from_out_dir(tokens: &[Tok]) -> bool {
    tokens.iter().any(|token| match token.group() {
        Some(inner) => from_out_dir(inner),
        None => token.literal() == Some("\"OUT_DIR\""),
    })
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

/// The text of a string literal, or `None` for any other token, and for a string
/// with an escape or past [`MAX_PATH_BYTES`], which is no path this reads.
pub(super) fn written(literal: &str) -> Option<String> {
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
