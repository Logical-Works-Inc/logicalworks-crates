//! The `invariants` lane's register discovery, driven through the shipped `ci-local` binary on
//! seeded crate trees (ADR 0040).
//!
//! The lane reads the root `INVARIANTS.md` and every file of that name within each crate, and it
//! is the only thing that holds a rule's `enforced by:` to a real test. A register it never
//! reads is a rule nobody checks; a register it reads from somewhere else, or reads many times,
//! or a tree it cannot walk without failing, is a verdict that depends on more than the tree.
//! The oracle is the planted tree: which registers sit in it, which hold a reference that no
//! source resolves, and what the lane may therefore say.

use std::error::Error;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::seed::Rng;

type TestResult = Result<(), Box<dyn Error>>;

/// A rule whose reference no source in any planted tree defines.
const BROKEN: &str = "- **INV-GONE-1** A rule. · enforced by: `no_such_case_anywhere`\n";

/// A rule whose reference the planted crate source defines.
const SOUND: &str = "- **INV-DEMO-1** A rule. · enforced by: `demo_case`\n";

/// The lane table of a planted tree: the one lane under test.
const LANES: &str = "[toolchain]\nrust = \"0.0.0\"\n\n[[lane]]\nid = \"invariants\"\nsurfaces = \"local\"\nrequired = true\nfast = true\nbuiltin = \"invariants\"\n";

/// A planted repository that removes itself, restoring any directory it locked first.
struct Tree {
    /// The directory holding the repository root and anything planted beside it.
    base: PathBuf,
    /// The repository root, inside `base`.
    root: PathBuf,
}

/// Makes every directory under `path` listable and writable again, so it can be removed.
fn unlock(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o755)) {
        lgwks_std::trace::debug!(%error, path = %path.display(), "a planted directory stayed locked");
    }
    if let Ok(reader) = fs::read_dir(path) {
        for entry in reader.flatten() {
            unlock(&entry.path());
        }
    }
}

impl Tree {
    /// A tree for `tag` with one sound crate register and the files the lane reads.
    fn new(tag: &str) -> Result<Self, Box<dyn Error>> {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("register-discovery-{tag}"));
        if base.exists() {
            unlock(&base);
            fs::remove_dir_all(&base)?;
        }
        fs::create_dir_all(&base)?;
        let base = fs::canonicalize(base)?;
        let root = base.join("repo");
        let tree = Self { base, root };
        tree.put("scripts/gate-lanes.toml", LANES)?;
        tree.put("contract/INVARIANTS.toml", "")?;
        tree.put("INVARIANTS.md", "")?;
        tree.put("crates/demo/src/lib.rs", "fn demo_case() {}\n")?;
        tree.put("crates/demo/INVARIANTS.md", SOUND)?;
        Ok(tree)
    }

    /// Writes `text` at `relative` under the root, making directories.
    fn put(&self, relative: &str, text: &str) -> TestResult {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    /// Links `relative` under the root to `target`, making its directory.
    fn link(&self, relative: &str, target: impl AsRef<Path>) -> TestResult {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        symlink(target, path)?;
        Ok(())
    }

    /// The lane's exit code and everything it printed.
    fn judge(&self) -> Result<(Option<i32>, String), Box<dyn Error>> {
        run_lane(&self.root, &self.base)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        unlock(&self.base);
        if let Err(error) = fs::remove_dir_all(&self.base) {
            lgwks_std::trace::debug!(%error, "a planted register tree was not removed");
        }
    }
}

/// Runs the `invariants` lane of the shipped `ci-local` on `root`, with `home` as its home.
fn run_lane(root: &Path, home: &Path) -> Result<(Option<i32>, String), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .args([
            "--root",
            &root.to_string_lossy(),
            "--lane",
            "invariants",
            "--jobs",
            "1",
        ])
        .env("HOME", home)
        .output()?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.code(), said))
}

/// The count the pass line reports: how many enforcement references the lane read.
fn references_read(said: &str) -> Option<u64> {
    said.split("— ")
        .nth(1)?
        .split_once(" INVARIANTS.md enforcement references resolve")?
        .0
        .trim()
        .parse()
        .ok()
}

/// A dangling link, a link to itself and a link into a store that is gone are not registers and
/// not directories, and none of them is the gate's failure.
fn sim_a_dangling_link_in_a_crate_does_not_fail_the_gate() -> TestResult {
    // A `nix build` leaves `result -> /nix/store/...` beside the sources, and a garbage
    // collection leaves it pointing at nothing; an editor leaves a link to a file it removed.
    const NAMES: [&str; 5] = ["result", "latest", "current", "notes.md", "build"];
    const PLACES: [&str; 3] = ["crates/demo", "crates/demo/src", "crates/demo/src/a"];
    for seed in 0..18_u64 {
        let mut rng = Rng::new(seed);
        let tree = Tree::new(&format!("dangling-{seed}"))?;
        let place = PLACES
            .get(usize::try_from(rng.below(3))?)
            .ok_or("a place past the table")?;
        let name = NAMES
            .get(usize::try_from(rng.below(5))?)
            .ok_or("a name past the table")?;
        let path = format!("{place}/{name}");
        match rng.below(3) {
            0 => tree.link(&path, format!("/nix/store/{seed}-gone"))?,
            1 => tree.link(&path, name)?,
            _ => tree.link(&path, format!("../no-such-sibling-{seed}"))?,
        }
        let (code, said) = tree.judge()?;
        assert_eq!(
            code,
            Some(0),
            "seed {seed}: a dangling link at {path} is not a register error: {said}"
        );
        assert_eq!(
            references_read(&said),
            Some(1),
            "seed {seed}: the one register is read once: {said}"
        );
    }
    Ok(())
}

/// A link back up into the crate is the same tree again, and its register is one register.
fn sim_a_link_back_into_the_crate_does_not_multiply_its_register() -> TestResult {
    // A crate that links `docs -> .` or `src/up -> ..` makes a cycle; the gate reported the one
    // register once per lap of the walk (and a second such link squares the laps, so a crate with
    // several hangs the lane: one link per seed keeps this test's own cost linear).
    for seed in 0..9_u64 {
        let mut rng = Rng::new(seed);
        let tree = Tree::new(&format!("lap-{seed}"))?;
        let links = 1_u64;
        let (path, target) = match rng.below(3) {
            0 => ("crates/demo/loop".to_owned(), "."),
            1 => ("crates/demo/src/up".to_owned(), ".."),
            _ => ("crates/demo/src/a/up".to_owned(), "../.."),
        };
        tree.link(&path, target)?;
        let (code, said) = tree.judge()?;
        assert_eq!(code, Some(0), "seed {seed}: {links} links back: {said}");
        assert_eq!(
            references_read(&said),
            Some(1),
            "seed {seed}: {links} links back into the crate read its one register more than once: {said}"
        );
    }
    Ok(())
}

/// Another checkout's register, reached through a link, is not this tree's rule.
fn sim_a_link_out_of_the_tree_is_not_read() -> TestResult {
    // An agent keeps a second worktree beside this one and a crate links to it for convenience;
    // a rule in the other checkout that resolves nothing here must not turn this gate red.
    for (seed, relative) in [(0_u64, true), (1, false)] {
        let tree = Tree::new(&format!("outside-{seed}"))?;
        let other = tree.base.join("other-worktree");
        fs::create_dir_all(&other)?;
        fs::write(other.join("INVARIANTS.md"), BROKEN)?;
        if relative {
            tree.link("crates/demo/src/other", "../../../../other-worktree")?;
        } else {
            tree.link("crates/demo/src/other", &other)?;
        }
        let (code, said) = tree.judge()?;
        assert_eq!(
            code,
            Some(0),
            "seed {seed}: a register outside the repository decided this gate: {said}"
        );
        assert_eq!(
            references_read(&said),
            Some(1),
            "seed {seed}: only this tree's register is read: {said}"
        );
    }
    Ok(())
}

/// A source module that happens to be named `target` is source, and its register is read.
fn sim_a_register_in_a_module_named_target_is_read() -> TestResult {
    // A deployment crate has `src/target/` for its release targets. Only a crate's own build
    // directory is build output; a rule beside that module's code is a rule like any other.
    let control = Tree::new("target-control")?;
    control.put("crates/demo/src/targets/INVARIANTS.md", BROKEN)?;
    let (code, said) = control.judge()?;
    assert_eq!(
        code,
        Some(1),
        "the control: a broken register in a module is refused: {said}"
    );
    let tree = Tree::new("target-module")?;
    tree.put("crates/demo/src/target/INVARIANTS.md", BROKEN)?;
    let (code, said) = tree.judge()?;
    assert_eq!(
        code,
        Some(1),
        "a broken register beside the code of a module named target was never read: {said}"
    );
    Ok(())
}

/// The documented depth bound includes its own last level.
fn sim_a_register_sixteen_directories_below_the_crate_is_read() -> TestResult {
    for depth in [1_usize, 8, 16] {
        let tree = Tree::new(&format!("depth-{depth}"))?;
        let nested = format!("crates/demo/{}INVARIANTS.md", "d/".repeat(depth));
        tree.put(&nested, BROKEN)?;
        let (code, said) = tree.judge()?;
        assert_eq!(
            code,
            Some(1),
            "a broken register {depth} directories below its crate is refused: {said}"
        );
    }
    Ok(())
}

/// A directory the gate cannot list could hide a register, so the gate refuses and says which.
fn sim_an_unreadable_directory_in_a_crate_is_named_and_never_passes() -> TestResult {
    let tree = Tree::new("locked")?;
    tree.put("crates/demo/src/locked-away/INVARIANTS.md", BROKEN)?;
    let locked = tree.root.join("crates/demo/src/locked-away");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
    // A superuser lists it anyway, and then the broken register inside is read and refused: the
    // gate fails either way, and only the directory's name differs.
    let readable = fs::read_dir(&locked).is_ok();
    let (code, said) = tree.judge()?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755))?;
    assert_eq!(
        code,
        Some(1),
        "an unlistable crate directory passed: {said}"
    );
    if !readable {
        assert!(
            said.contains("locked-away"),
            "the refusal does not name the directory it could not read: {said}"
        );
    }
    Ok(())
}

/// Every `INVARIANTS.md` file under `directory`, walked without following a link and without
/// entering a build or dot directory.
fn registers_under(directory: &Path, out: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("a name that is not UTF-8")?;
        if name == "target" || name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            registers_under(&entry.path(), out)?;
        } else if !kind.is_symlink() && name == "INVARIANTS.md" {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// The root register and every crate's registers on disk.
fn registers_on_disk(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = vec![root.join("INVARIANTS.md")];
    registers_under(&root.join("crates"), &mut found)?;
    Ok(found)
}

/// The shipped tree passes its own lane, and the lane read exactly the registers on disk.
fn the_shipped_registers_are_read_whole_and_once() -> TestResult {
    let root = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let (code, said) = run_lane(&root, Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    assert_eq!(code, Some(0), "{said}");

    // The oracle: the distinct rule ids in the files on disk, counted from the files themselves.
    let mut ids = std::collections::BTreeSet::new();
    let files = registers_on_disk(&root)?;
    assert!(
        files.len() >= 8,
        "the walk found only {} registers: {files:?}",
        files.len()
    );
    for file in &files {
        let text = fs::read_to_string(file)?;
        for (at, _) in text.match_indices("**INV-") {
            let rest = text
                .get(at.saturating_add(6)..)
                .ok_or("a marker at the end of a file")?;
            let run: String = rest
                .chars()
                .take_while(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || *ch == '-')
                .collect();
            let closed = rest
                .get(run.len()..)
                .is_some_and(|after| after.starts_with("**"));
            if !run.is_empty() && closed {
                ids.insert(format!("INV-{run}"));
            }
        }
    }
    ids.remove("INV-DEP-EDGE-OWNED");
    let told: usize = said
        .split(" prose invariants")
        .next()
        .and_then(|front| front.rsplit(' ').next())
        .ok_or("the lane named no prose count")?
        .parse()?;
    assert_eq!(
        told,
        ids.len(),
        "the lane counted a different set of rules than the registers on disk hold: {said}"
    );
    Ok(())
}

/// A reader who follows a link in a register lands on a page, in every register on disk.
fn every_link_in_every_register_lands_on_a_page() -> TestResult {
    let root = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let mut dead = Vec::new();
    for file in registers_on_disk(&root)? {
        let text = fs::read_to_string(&file)?;
        let home = file.parent().ok_or("a register with no directory")?;
        for piece in text.split("](").skip(1) {
            let Some((target, _)) = piece.split_once(')') else {
                continue;
            };
            let Some(target) = target.split('#').next() else {
                continue;
            };
            if target.is_empty() || target.contains("://") || target.starts_with("mailto:") {
                continue;
            }
            if !home.join(target).exists() {
                dead.push(format!("{}: {target}", file.display()));
            }
        }
    }
    assert!(dead.is_empty(), "links that land on nothing: {dead:?}");
    Ok(())
}

/// A link in a crate is never followed: one that dangles, one back into the
/// crate and one out to another checkout neither fail the gate nor feed it.
#[test]
fn sim_a_link_in_a_crate_is_never_followed() -> TestResult {
    sim_a_dangling_link_in_a_crate_does_not_fail_the_gate()?;
    sim_a_link_back_into_the_crate_does_not_multiply_its_register()?;
    sim_a_link_out_of_the_tree_is_not_read()
}

/// Every register in a crate's own tree is read: beside a module named
/// `target`, sixteen directories down, and an unreadable directory is named.
#[test]
fn sim_every_register_in_a_crate_is_read() -> TestResult {
    sim_a_register_in_a_module_named_target_is_read()?;
    sim_a_register_sixteen_directories_below_the_crate_is_read()?;
    sim_an_unreadable_directory_in_a_crate_is_named_and_never_passes()
}

/// The shipped tree's registers are read whole and once, and each link lands.
#[test]
fn the_shipped_registers_are_whole_and_their_links_land() -> TestResult {
    the_shipped_registers_are_read_whole_and_once()?;
    every_link_in_every_register_lands_on_a_page()
}
