//! A runner's checkout and temp folder, the builds laid in them, and a model of where each build
//! should be.
//!
//! The model is the promise and not the scripts: which build `target` holds, which sit apart, and
//! what work each was given. It reads none of the scripts' own bookkeeping.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::sim::Rng;
use crate::ws_layer_world::action;

/// A folder as its paths: a directory and its mode, a link and where it points, or a file with its
/// mode and bytes.
pub(crate) type Tree = BTreeMap<String, String>;

/// Names a build's files take: spaces, a newline, a glob, a leading dash, unicode and dots.
const ODD: [&str; 9] = [
    "deps/libfoo.rlib",
    ".fingerprint/foo-1/lib-foo.json",
    "debug/build/ring-0/out/a file",
    "-dash",
    "new\nline",
    "glob*[x]",
    "\u{fc}n\u{ef}/\u{e7}ode.rs",
    ".hidden",
    "dollar$HOME;`x`",
];

/// Names a build is kept apart under: the keys real jobs pass, and keys an agent might invent.
pub(crate) const KEYS: [&str; 9] = [
    "feature-docs.rs",
    "doc-tests",
    "bot saturation",
    "glob*",
    "-leading",
    "\u{fc}ber",
    "a$HOME",
    "x$(touch injected)",
    "`touch injected`",
];

/// What one step printed and whether bash exited zero.
pub(crate) struct Ran {
    /// Whether bash exited zero.
    pub(crate) ok: bool,
    /// Standard output and error, joined.
    pub(crate) out: String,
}

/// One runner's scratch: the checkout a step runs in and the temp folder the job keeps builds in.
pub(crate) struct World {
    /// The folder holding both.
    pub(crate) root: PathBuf,
}

/// Removes `path` whatever the modes inside it say.
fn clear(path: &Path) -> Result<(), Failure> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(next) = stack.pop() {
        if fs::symlink_metadata(&next)?.is_dir() {
            fs::set_permissions(&next, fs::Permissions::from_mode(0o755))?;
            for entry in fs::read_dir(&next)? {
                stack.push(entry?.path());
            }
        }
    }
    fs::remove_dir_all(path)?;
    Ok(())
}

impl World {
    /// A fresh world named `label`.
    pub(crate) fn new(label: &str) -> Result<Self, Failure> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-build-swap-{label}"));
        clear(&root)?;
        fs::create_dir_all(root.join("checkout"))?;
        fs::create_dir_all(root.join("temp"))?;
        Ok(Self { root })
    }

    /// The checkout, where every step runs.
    pub(crate) fn checkout(&self) -> PathBuf {
        self.root.join("checkout")
    }

    /// The folder hosted-rust and use-build keep builds in.
    pub(crate) fn builds(&self) -> PathBuf {
        self.root.join("temp/lgwks-builds")
    }

    /// The `target` the job compiles in.
    pub(crate) fn target(&self) -> PathBuf {
        self.checkout().join("target")
    }

    /// Runs `body` as a composite action's `shell: bash` step does, with exactly `env`; the
    /// programs of `front` come first on `PATH`.
    pub(crate) fn run(
        &self,
        body: &str,
        env: &[(&str, &str)],
        front: Option<&Path>,
    ) -> Result<Ran, Failure> {
        let mut path = String::new();
        if let Some(dir) = front {
            path.push_str(&dir.display().to_string());
            path.push(':');
        }
        path.push_str("/usr/bin:/bin");
        let out = Command::new("/bin/bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", body])
            .current_dir(self.checkout())
            .env_clear()
            .env("PATH", path)
            .env("RUNNER_TEMP", self.root.join("temp"))
            .envs(env.iter().map(|pair| (pair.0, pair.1)))
            .output()?;
        Ok(Ran {
            ok: out.status.success(),
            out: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        })
    }

    /// Runs the `use-build` action's step for `key`.
    pub(crate) fn use_build(&self, key: &str, front: Option<&Path>) -> Result<Ran, Failure> {
        let body = step_body(&action("use-build")?, "Put the build in place")?;
        self.run(&body, &[("KEY", key)], front)
    }

    /// Runs the hosted-rust step called `name`.
    pub(crate) fn hosted(&self, name: &str, env: &[(&str, &str)]) -> Result<Ran, Failure> {
        let body = step_body(&action("hosted-rust")?, name)?;
        self.run(&body, env, None)
    }

    /// Removes the world.
    pub(crate) fn finish(self) -> Result<(), Failure> {
        clear(&self.root)
    }
}

/// `dir` read whole, links not followed.
pub(crate) fn snapshot(dir: &Path) -> Result<Tree, Failure> {
    let mut found = Tree::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in fs::read_dir(dir.join(&rel))? {
            let entry = entry?;
            let child = rel.join(entry.file_name());
            let meta = fs::symlink_metadata(entry.path())?;
            let mode = meta.permissions().mode() & 0o7777;
            let shown = if meta.is_dir() {
                stack.push(child.clone());
                format!("dir {mode:o}")
            } else if meta.file_type().is_symlink() {
                format!("link {}", fs::read_link(entry.path())?.display())
            } else {
                let bytes = fs::read(entry.path())?;
                let stamp = meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos();
                format!(
                    "file {mode:o} links {} modified {stamp} {}",
                    meta.nlink(),
                    String::from_utf8_lossy(&bytes)
                )
            };
            found.insert(child.display().to_string(), shown);
        }
    }
    Ok(found)
}

/// `dir` read whole, or an empty tree when it is not there.
pub(crate) fn snapshot_or_empty(dir: &Path) -> Result<Tree, Failure> {
    if dir.exists() {
        snapshot(dir)
    } else {
        Ok(Tree::new())
    }
}

/// The world's checkout and temp folder read whole, as one tree.
pub(crate) fn whole(world: &World) -> Result<Tree, Failure> {
    let mut all = Tree::new();
    for (prefix, dir) in [
        ("checkout", world.checkout()),
        ("temp", world.root.join("temp")),
    ] {
        for (path, shown) in snapshot(&dir)? {
            all.insert(format!("{prefix}/{path}"), shown);
        }
    }
    Ok(all)
}

/// Every path under `dir` named `built-by`, relative to it: one for each whole build in it. None
/// when `dir` is not there.
pub(crate) fn markers(dir: &Path) -> Result<Vec<String>, Failure> {
    Ok(snapshot_or_empty(dir)?
        .into_keys()
        .filter(|path| path.rsplit('/').next() == Some("built-by"))
        .collect())
}

/// Lays a build named `name` in `dir`: its marker, then files and links drawn from `rng`.
pub(crate) fn lay_build(dir: &Path, name: &str, rng: &mut Rng) -> Result<(), Failure> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join("built-by"), name)?;
    let aged = UNIX_EPOCH
        .checked_add(Duration::from_secs(
            1_000_000_000 + u64::from(rng.below(1000)),
        ))
        .ok_or("a time past this platform's clock")?;
    fs::File::options()
        .write(true)
        .open(dir.join("built-by"))?
        .set_modified(aged)?;
    if rng.coin() {
        fs::hard_link(dir.join("built-by"), dir.join("built-by.twin"))?;
    }
    for _ in 0..rng.between(0, 4) {
        let path = dir.join(rng.pick_named("odd names", &ODD)?);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, format!("{name}:{}", rng.next_u64()))?;
        if rng.coin() {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
        }
    }
    if rng.coin() && !dir.join("latest").exists() {
        symlink("deps", dir.join("latest"))?;
    }
    if rng.coin() && !dir.join("abs-link").exists() {
        symlink("/nonexistent/absolute", dir.join("abs-link"))?;
    }
    if rng.coin() {
        fs::create_dir_all(dir.join("sealed"))?;
        fs::write(dir.join("sealed/inside"), name)?;
        fs::set_permissions(dir.join("sealed"), fs::Permissions::from_mode(0o555))?;
    }
    Ok(())
}

/// Which build `target` holds, which sit apart, what the job calls its own, and the work done.
pub(crate) struct Model {
    /// The build in `target`, or none before anything compiled there.
    pub(crate) holder: Option<String>,
    /// The builds kept apart.
    pub(crate) apart: BTreeSet<String>,
    /// The build the job started from: its own, else the one it falls back on, else the first it
    /// compiled.
    pub(crate) own: Option<String>,
    /// Paths each build was given, relative to it.
    pub(crate) work: BTreeMap<String, BTreeSet<String>>,
}

impl Model {
    /// A job that has built nothing.
    pub(crate) fn new(holder: Option<String>, apart: BTreeSet<String>) -> Self {
        Self {
            own: holder.clone(),
            holder,
            apart,
            work: BTreeMap::new(),
        }
    }

    /// A step that compiles, leaving `paths` in whatever build is in `target`.
    pub(crate) fn compile(&mut self, paths: &[String]) {
        let held = match self.holder {
            Some(ref id) => id.clone(),
            None => {
                self.own.get_or_insert_with(|| "cold".to_owned());
                self.holder = Some("cold".to_owned());
                "cold".to_owned()
            }
        };
        self.work
            .entry(held)
            .or_default()
            .extend(paths.iter().cloned());
    }

    /// `use-build key`: a restored build, or `own`, is put in `target`; another name does nothing.
    pub(crate) fn swap_in(&mut self, key: &str) {
        let wanted = if key == "own" {
            self.own.clone()
        } else {
            Some(key.to_owned())
        };
        let Some(wanted) = wanted else { return };
        if self.holder.as_deref() == Some(wanted.as_str()) || !self.apart.remove(&wanted) {
            return;
        }
        if let Some(old) = self.holder.replace(wanted) {
            self.apart.insert(old);
        }
    }
}

/// The builds kept apart, each found by the marker it holds: the folder names are the scripts' own.
fn apart_dirs(world: &World, when: &str) -> Result<BTreeMap<String, PathBuf>, Failure> {
    let mut found = BTreeMap::new();
    if !world.builds().exists() {
        return Ok(found);
    }
    for entry in fs::read_dir(world.builds())? {
        let entry = entry?;
        let marker = match fs::read_to_string(entry.path().join("built-by")) {
            Ok(text) => text,
            Err(why) => {
                let name = entry.file_name();
                return refuse(format!(
                    "{when}: {name:?} among the builds is no build: {why}"
                ));
            }
        };
        if found.insert(marker.clone(), entry.path()).is_some() {
            return refuse(format!("{when}: two builds apart both hold {marker:?}"));
        }
    }
    Ok(found)
}

/// Every build is whole where the model puts it, holds the work the model gave it, and nothing
/// else is in the builds folder.
pub(crate) fn verify(world: &World, model: &Model, when: &str) -> Result<(), Failure> {
    if model.holder.is_none() && world.target().exists() {
        return refuse(format!(
            "{when}: target holds a build the model never put there"
        ));
    }
    let apart = apart_dirs(world, when)?;
    let named: BTreeSet<String> = apart.keys().cloned().collect();
    if named != model.apart {
        return refuse(format!(
            "{when}: builds apart are {named:?}, the model has {:?}",
            model.apart
        ));
    }
    let mut held: Vec<(&str, PathBuf)> = apart
        .iter()
        .map(|pair| (pair.0.as_str(), pair.1.clone()))
        .collect();
    if let Some(ref id) = model.holder {
        held.push((id.as_str(), world.target()));
    }
    for (id, dir) in held {
        let found = match fs::read_to_string(dir.join("built-by")) {
            Ok(text) => text,
            Err(why) => return refuse(format!("{when}: {} has no marker: {why}", dir.display())),
        };
        if found != id {
            return refuse(format!(
                "{when}: {} holds {found:?}, want {id:?}",
                dir.display()
            ));
        }
        let inside = markers(&dir)?;
        if inside != ["built-by"] {
            return refuse(format!("{when}: {id} holds other builds in it: {inside:?}"));
        }
        let want = match model.work.get(id) {
            Some(paths) => paths.clone(),
            None => BTreeSet::new(),
        };
        if let Some(lost) = want.iter().find(|path| !dir.join(path).exists()) {
            return refuse(format!("{when}: {id} lost {lost:?}"));
        }
        let extra: Vec<String> = snapshot(&dir)?
            .into_keys()
            .filter(|path| path.starts_with("work-") && !want.contains(path))
            .collect();
        if !extra.is_empty() {
            return refuse(format!("{when}: {id} holds work it never did: {extra:?}"));
        }
    }
    Ok(())
}

/// Where the build `id` is now: `target` when it holds it, else the folder apart that holds its
/// marker.
pub(crate) fn locate(world: &World, model: &Model, id: &str) -> Result<PathBuf, Failure> {
    if model.holder.as_deref() == Some(id) {
        return Ok(world.target());
    }
    match apart_dirs(world, "locating")?.remove(id) {
        Some(dir) => Ok(dir),
        None => refuse(format!("the build {id:?} is nowhere")),
    }
}

/// A build read whole, without the work the steps gave it.
pub(crate) fn without_work(dir: &Path) -> Result<Tree, Failure> {
    Ok(snapshot(dir)?
        .into_iter()
        .filter(|pair| !pair.0.starts_with("work-"))
        .collect())
}
