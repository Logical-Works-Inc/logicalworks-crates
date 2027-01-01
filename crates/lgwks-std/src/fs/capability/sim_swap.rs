//! A directory swapped for a link while a [`Dir`] works in it (CWE-59, CWE-367).
//!
//! `victim` is the folder worked in and `outside` one that nothing may touch.
//! The attacker renames `victim` away and a link to `outside` into its place, and
//! back. One test draws the order of the moves and the work from a seed, on one
//! thread, so each step has one right answer; one runs both at once, where only
//! what `outside` holds is certain. On Windows the link is a junction.
//!
//! Sources: CWE-367; the junction swap of CVE-2022-21658, which `std` closed by
//! opening each name relative to a held handle with `OBJ_DONT_REPARSE`, as `Dir`
//! does. That the held directory itself is turned into a junction is
//! `windows::tests::live`'s. Requirement: larry edits a person's files by handle.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use super::tests::link_dir;
use super::{Dir, FileKind, ListLimits, OpenFlags};
use crate::seeded::{SWEEP_SEEDS, Seeded};

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Work done in each seeded run.
const STEPS: u32 = 200;

/// The attacker's moves, in order; the last leads back to the first.
const MOVES: [(&str, &str); 4] = [
    ("victim", "away"),
    ("link", "victim"),
    ("victim", "link"),
    ("away", "victim"),
];

/// Ends the attacker's thread however the work ends, by a failed check too: the
/// scope waits for that thread, and one failure held a macOS job for 300 s (#1483).
struct Stop<'flag>(&'flag AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A folder `root` with `victim` and `link` in it, and `outside`.
struct Scene {
    /// Keeps both, and removes them at the end.
    kept: tempfile::TempDir,
}

impl Scene {
    /// Both folders, alike by name, and the link from one to the other.
    fn new() -> io::Result<Self> {
        let scene = Self {
            kept: tempfile::tempdir()?,
        };
        for home in [scene.root().join("victim"), scene.outside()] {
            fs::create_dir_all(home.join("hollow"))?;
            fs::write(home.join("keep"), b"keep")?;
        }
        // No work names it, so the folder is never empty.
        fs::write(scene.root().join("victim").join("resident"), b"")?;
        fs::write(scene.outside().join("marker"), b"outside")?;
        link_dir(&scene.outside(), &scene.root().join("link"))?;
        Ok(scene)
    }

    /// The folder the attacker may write.
    fn root(&self) -> PathBuf {
        self.kept.path().join("root")
    }

    /// The folder nothing may touch.
    fn outside(&self) -> PathBuf {
        self.kept.path().join("outside")
    }

    /// What `outside` holds: each name with the bytes of a file.
    fn untouched(&self) -> io::Result<()> {
        let mut found = BTreeMap::new();
        for entry in fs::read_dir(self.outside())? {
            let entry = entry?;
            let body = if entry.file_type()?.is_dir() {
                None
            } else {
                Some(fs::read(entry.path())?)
            };
            found.insert(entry.file_name(), body);
        }
        let want: BTreeMap<_, _> = [
            ("hollow".into(), None),
            ("keep".into(), Some(b"keep".to_vec())),
            ("marker".into(), Some(b"outside".to_vec())),
        ]
        .into();
        assert_eq!(found, want, "nothing outside is touched");
        Ok(())
    }

    /// What the scene holds: each name of `root` and of `outside` with the names in
    /// it, or none for a file or a link.
    fn left(&self) -> io::Result<BTreeMap<OsString, Vec<OsString>>> {
        let mut found = BTreeMap::new();
        for entry in fs::read_dir(self.root())?.chain(fs::read_dir(self.kept.path())?) {
            let entry = entry?;
            let mut inside = Vec::new();
            if entry.file_type()?.is_dir() {
                for name in fs::read_dir(entry.path())? {
                    inside.push(name?.file_name());
                }
            }
            found.insert(entry.file_name(), inside);
        }
        Ok(found)
    }

    /// Nothing was removed from `root`: the folder, by the file in it that no work
    /// names, and the link are both there, whatever their names are now.
    fn whole(&self) -> Outcome {
        let left = self.left()?;
        let names = left.get(OsStr::new("root")).map(Vec::len);
        let resident = |inside: &Vec<OsString>| inside.iter().any(|name| name == "resident");
        if names != Some(2) || !left.values().any(resident) {
            return Err("the folder or the link was removed".into());
        }
        Ok(())
    }

    /// The attacker's move `at`.
    fn swap(&self, at: usize) -> io::Result<()> {
        let (from, to) = MOVES
            .get(at)
            .copied()
            .ok_or_else(|| io::Error::other("no such move"))?;
        fs::rename(self.root().join(from), self.root().join(to))
    }
}

/// One piece of work in `dir`, of every call that changes something. Each may be
/// refused, by what an earlier one did.
fn work(dir: &Dir, draw: &mut Seeded) -> Result<io::Result<()>, Box<dyn std::error::Error>> {
    Ok(match draw.below(9)? {
        0 => dir
            .create_new("planted")
            .and_then(|mut file| file.write_all(b"planted")),
        1 => dir.create_dir("grown"),
        2 => dir.remove_file("keep"),
        3 => dir.remove_dir("hollow"),
        4 => dir.replace("planted", "keep"),
        5 => dir.publish_new("planted", "published"),
        6 => dir
            .open_entry("keep", OpenFlags::create_truncate())
            .and_then(|mut file| file.write_all(b"changed")),
        7 => dir.sync(),
        _ => dir.remove_file("published"),
    })
}

/// A listing of `dir`, which is never the one of `outside`.
fn is_inside(dir: &Dir) -> io::Result<()> {
    let listing = dir.entry_names(ListLimits::default())?;
    if listing.names().iter().any(|name| name == "marker") {
        return Err(io::Error::other("the listing is not of the folder opened"));
    }
    Ok(())
}

/// Catches a call that resolves the folder's name anew: a held folder is worked
/// in under its new name, and the link in its old place is refused by every call
/// that would go through it.
#[test]
fn sim_swap_a_held_folder_is_worked_in_wherever_its_name_leads() -> Outcome {
    let scene = Scene::new()?;
    let root = Dir::open(scene.root())?;
    let held = root.open_subdir("victim")?;
    scene.swap(0)?;
    scene.swap(1)?;

    assert_eq!(root.kind("victim")?, FileKind::Symlink);
    let refused = root.open_subdir("victim").err().map(|error| error.kind());
    assert_eq!(refused, Some(io::ErrorKind::NotADirectory));
    assert!(root.remove_dir("victim").is_err(), "a link is no directory");
    let through = root.open_entry("victim", OpenFlags::create_truncate());
    assert!(through.is_err(), "nor a file");

    held.create_new("planted")?.write_all(b"planted")?;
    held.replace("planted", "keep")?;
    held.remove_dir("hollow")?;
    held.create_dir("grown")?;
    drop(held.create_new("part")?);
    held.publish_new("part", "published")?;
    held.sync()?;
    let away = scene.root().join("away");
    assert_eq!(fs::read(away.join("keep"))?, b"planted");
    assert_eq!(
        held.entry_names(ListLimits::default())?.names(),
        ["grown", "keep", "published", "resident"]
    );
    scene.untouched()?;

    root.remove_file("victim")?;
    assert!(root.kind("victim").is_err(), "the link is gone");
    scene.untouched()?;
    Ok(())
}

/// Catches a rename over the link that lands behind it: the file is in the link's
/// place, and what the link led to is untouched. NTFS does this to a junction as
/// Unix does it to a symlink (CI run 51649293795). A volume with the older rename
/// alone may refuse; no test has one.
#[test]
fn sim_swap_a_replace_over_the_link_stays_inside() -> Outcome {
    let scene = Scene::new()?;
    let root = Dir::open(scene.root())?;
    root.create_new("new")?.write_all(b"new")?;
    let done = root.replace("new", "link");
    scene.untouched()?;
    done?;
    assert_eq!(root.kind("link")?, FileKind::File, "the link is gone");
    assert_eq!(fs::read(scene.root().join("link"))?, b"new");
    assert_eq!(
        root.kind("new").err().map(|error| error.kind()),
        Some(io::ErrorKind::NotFound)
    );
    Ok(())
}

/// Catches a wrong answer at any point of the swap: the seed draws the moves and
/// the work, and the name opens exactly while it is the folder's.
#[test]
fn sim_swap_every_order_of_moves_and_work_has_its_answer() -> Outcome {
    for seed in SWEEP_SEEDS {
        let scene = Scene::new()?;
        let root = Dir::open(scene.root())?;
        let mut draw = Seeded::from_seed(seed);
        let mut at = 0_usize;
        for step in 0..STEPS {
            if draw.below(2)? == 0 {
                scene.swap(at)?;
                at = at.wrapping_add(1) % MOVES.len();
                continue;
            }
            let opened = root.open_subdir("victim");
            let kind = opened.as_ref().err().map(io::Error::kind);
            let want = match at {
                0 => None,
                2 => Some(io::ErrorKind::NotADirectory),
                _ => Some(io::ErrorKind::NotFound),
            };
            assert_eq!(kind, want, "seed {seed:#x}, step {step}, move {at}");
            if let Ok(dir) = opened {
                let _refused = work(&dir, &mut draw)?;
                is_inside(&dir)?;
            }
            scene.untouched()?;
        }
    }
    Ok(())
}

/// Catches a check and a use on two looks at the name: the moves run on a thread
/// of their own, so they fall inside the calls. Which calls are refused depends on
/// the machine; what `outside` holds, and that no listing is of it, does not.
#[test]
fn sim_swap_a_race_with_the_swap_never_leaves_the_folder() -> Outcome {
    for seed in SWEEP_SEEDS {
        let scene = Scene::new()?;
        let root = Dir::open(scene.root())?;
        let mut draw = Seeded::from_seed(seed);
        let done = AtomicBool::new(false);
        let (moved, first_move) = mpsc::sync_channel(1);
        let worked = std::thread::scope(|scope| -> Outcome {
            let (scene, done) = (&scene, &done);
            let _stop = Stop(done);
            scope.spawn(move || {
                let mut at = 0_usize;
                while !done.load(Ordering::Acquire) {
                    // Windows refuses to rename a folder with an open file in it;
                    // the same move is then tried again.
                    if scene.swap(at).is_ok() {
                        // Full from the first move on, which is what is waited for.
                        let _told = moved.try_send(());
                        at = at.wrapping_add(1) % MOVES.len();
                    }
                }
            });
            // The work starts once the attacker is at it.
            first_move.recv()?;
            (0..STEPS).try_for_each(|_step| -> Outcome {
                if let Ok(dir) = root.open_subdir("victim") {
                    let _refused = work(&dir, &mut draw)?;
                    is_inside(&dir)?;
                }
                // A folder that is not empty, or a link. What is left is judged and not
                // the answer: for a name renamed meanwhile macOS answered `Ok` and removed
                // nothing, in 31 of 12,771 runs (#1483).
                let _answer = root.remove_dir("victim");
                Ok(())
            })
        });
        let worked = worked.and_then(|()| scene.whole());
        // Read once the attacker has stopped, so the names hold still.
        if let Err(error) = worked {
            return Err(format!("seed {seed:#x}: {error}; left: {:?}", scene.left()).into());
        }
        scene.untouched()?;
    }
    Ok(())
}
