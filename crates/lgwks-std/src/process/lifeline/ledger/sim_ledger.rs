//! The ledger sweep against a hostile directory (#1160 mechanism 3).
//!
//! Each seed fills a ledger directory with records the way a crashed fleet
//! leaves them: owners still alive (their lock held), owners dead, a record
//! torn mid-line by a power cut, lines no ledger writes, records from another
//! boot, devices a live owner still holds, devices re-attached from another
//! image, and files that only look like records. The sweep runs against a
//! model host that records each release. The oracle is the rule in the
//! module doc, computed from what the seed drew, never from the sweep's own
//! answer: exactly the dead records' open leases are released, each once, in
//! the order groups, devices, programs, and only the dead records are gone.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::{Host, Lease, fold, image_in, sweep};
use crate::process::ProcessIdentity;
use crate::seeded::Seeded;

/// The boot every seed sweeps on.
const BOOT: &str = "kinfo:1795700000.000001";

/// Another boot, which a record may carry.
const OTHER_BOOT: &str = "kinfo:1795600000.000002";

/// A disk image file path, with the space `hdiutil info` prints as is.
const DMG: &str = "/Volumes/images/My Disk.dmg";

/// Another image a device number may be re-attached from.
const OTHER_DMG: &str = "/Volumes/images/Other.dmg";

/// A RAM disk's image path.
const RAM: &str = "ram://8388608";

/// Seeds swept.
const SEEDS: u64 = 256;

/// One release the model host saw.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Call {
    /// A group reaped.
    Reap(String),
    /// A device detached.
    Detach(String),
    /// A program run.
    Run(String, String),
}

/// A host that records each release and answers images from a table.
struct Model {
    /// What was released, in order.
    calls: RefCell<Vec<Call>>,
    /// The image each attached device is attached from now.
    images: BTreeMap<String, String>,
}

impl Host for Model {
    fn reap(&self, leader: &ProcessIdentity) {
        self.calls.borrow_mut().push(Call::Reap(leader.to_string()));
    }

    fn image(&self, device: &str) -> Option<String> {
        self.images.get(device).cloned()
    }

    fn detach(&self, device: &str) {
        self.calls
            .borrow_mut()
            .push(Call::Detach(device.to_owned()));
    }

    fn run(&self, program: &str, argument: &str) {
        self.calls
            .borrow_mut()
            .push(Call::Run(program.to_owned(), argument.to_owned()));
    }
}

/// A draw below `bound`.
fn below(rng: &mut Seeded, bound: u64) -> io::Result<u64> {
    rng.below(bound)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, format!("{error:?}")))
}

/// A directory removed with what it holds when the seed ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = if self.0.is_dir() {
            fs::remove_dir_all(&self.0)
        } else {
            fs::remove_file(&self.0)
        };
        if let Err(error) = removed {
            #[cfg(feature = "trace")]
            crate::trace::debug!(%error, "a ledger sim path could not be removed");
            #[cfg(not(feature = "trace"))]
            let _unreported = error;
        }
    }
}

/// What one seed drew and what the rule says must follow.
struct World {
    /// Locked handles of live owners, held through the sweep.
    live: Vec<File>,
    /// Records a dead owner left.
    dead: BTreeSet<PathBuf>,
    /// Files the sweep must leave.
    kept: BTreeSet<PathBuf>,
    /// The releases the rule demands, in the order it demands them.
    want: Vec<Call>,
    /// The host's attached images.
    images: BTreeMap<String, String>,
}

/// Draw one lease of id `id`.
fn draw_lease(rng: &mut Seeded, id: u64) -> io::Result<Lease> {
    Ok(match below(rng, 3)? {
        0 => {
            let pid = i32::try_from(below(rng, 90_000)?.saturating_add(2))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            let leader = ProcessIdentity::new(pid, &format!("kinfo:{id}.{pid}"))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            Lease::Group(leader)
        }
        1 => {
            let image = match below(rng, 3)? {
                0 => None,
                1 => Some(RAM.to_owned()),
                _ => Some(DMG.to_owned()),
            };
            Lease::Device {
                device: format!("/dev/disk{}", below(rng, 6)?.saturating_add(20)),
                image,
            }
        }
        _ => Lease::Run(
            "/nonexistent-lgwks-sim/rm".to_owned(),
            format!("/tmp/lgwks-sim-{id}.lock"),
        ),
    })
}

/// The releases the rule demands for one dead record, in its order.
fn demanded(
    open: &BTreeMap<u64, Lease>,
    same_boot: bool,
    world: &World,
    live: &BTreeSet<String>,
) -> Vec<Call> {
    let mut groups = Vec::new();
    let mut devices = Vec::new();
    let mut runs = Vec::new();
    for lease in open.values() {
        match *lease {
            Lease::Group(ref leader) => groups.push(Call::Reap(leader.to_string())),
            Lease::Device {
                ref device,
                image: Some(ref image),
            } if same_boot && !live.contains(device) && world.images.get(device) == Some(image) => {
                devices.push(Call::Detach(device.clone()));
            }
            Lease::Device { .. } => {}
            Lease::Run(ref program, ref argument) => {
                runs.push(Call::Run(program.clone(), argument.clone()));
            }
        }
    }
    groups.extend(devices);
    groups.extend(runs);
    groups
}

/// Fill `dir` with drawn records and return the world they make.
fn draw_world(rng: &mut Seeded, dir: &Path) -> io::Result<World> {
    let mut world = World {
        live: Vec::new(),
        dead: BTreeSet::new(),
        kept: BTreeSet::new(),
        want: Vec::new(),
        images: BTreeMap::new(),
    };
    for disk in 20..26_u64 {
        let image = match below(rng, 3)? {
            0 => continue,
            1 => RAM,
            _ => OTHER_DMG,
        };
        world
            .images
            .insert(format!("/dev/disk{disk}"), image.to_owned());
    }
    // Lookalikes: never a record, never touched.
    for name in ["notes.txt", "12-1-0.lease.tmp", ".lease-not"] {
        let path = dir.join(name);
        fs::write(&path, "+ 1 r /bin/rm,/tmp/x\n")?;
        world.kept.insert(path);
    }
    let mut live_devices = BTreeSet::new();
    let mut dead_records = Vec::new();
    for index in 0..below(rng, 6)?.saturating_add(1) {
        let path = dir.join(format!("{index}-0-0.lease"));
        let other_boot = below(rng, 5)? == 0;
        let boot = if other_boot { OTHER_BOOT } else { BOOT };
        let mut text = format!("lgwks-lease 1\nboot {boot}\n");
        let mut open = BTreeMap::new();
        for id in 1..=below(rng, 8)? {
            let lease = draw_lease(rng, id)?;
            text.push_str(&lease.line(id));
            open.insert(id, lease);
            if below(rng, 3)? == 0 {
                text.push_str("- ");
                text.push_str(&id.to_string());
                text.push('\n');
                open.remove(&id);
            }
        }
        if below(rng, 4)? == 0 {
            text.push_str("? 9 z junk\n+ x g 1/kinfo:1\n+ 7 r relative,arg\n");
        }
        if below(rng, 4)? == 0 {
            // A power cut mid-line: a lease the owner never finished writing.
            text.push_str("+ 99 r /nonexistent-lgwks-sim/rm,/tmp/torn");
        }
        let mut file = File::create(&path)?;
        file.write_all(text.as_bytes())?;
        if below(rng, 2)? == 0 {
            file.try_lock()
                .map_err(|error| io::Error::new(io::ErrorKind::WouldBlock, error))?;
            world.live.push(file);
            world.kept.insert(path);
            live_devices.extend(open.into_values().filter_map(|lease| match lease {
                Lease::Device { device, .. } => Some(device),
                Lease::Group(_) | Lease::Run(..) => None,
            }));
        } else {
            drop(file);
            world.dead.insert(path);
            dead_records.push((!other_boot, open));
        }
    }
    let mut want = Vec::new();
    for &(same_boot, ref open) in &dead_records {
        want.extend(demanded(open, same_boot, &world, &live_devices));
    }
    world.want = want;
    Ok(world)
}

/// Fold a whole trace of calls into one number (FNV-1a).
fn trace_of(calls: &[Call]) -> u64 {
    let text = format!("{calls:?}");
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// One seed: draw, sweep, judge. Returns the trace.
fn one_seed(seed: u64) -> io::Result<u64> {
    let mut rng = Seeded::from_seed(seed);
    let dir = Scratch(
        std::env::temp_dir().join(format!("lgwks-ledger-sim-{}-{seed:x}", std::process::id())),
    );
    fs::create_dir_all(&dir.0)?;
    let world = draw_world(&mut rng, &dir.0)?;
    seal(&dir.0, 0o700, 0o600)?;
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: world.images.clone(),
    };
    let swept = sweep(&dir.0, Some(BOOT), &host);
    let calls = host.calls.into_inner();
    assert_eq!(
        calls, world.want,
        "seed {seed:#x}: the releases the rule demands"
    );
    assert_eq!(
        swept.records,
        world.dead.len(),
        "seed {seed:#x}: every dead record swept"
    );
    assert_eq!(
        swept.released,
        world.want.len(),
        "seed {seed:#x}: the count"
    );
    for path in &world.dead {
        assert!(
            !path.exists(),
            "seed {seed:#x}: {} outlived its sweep",
            path.display()
        );
    }
    for path in &world.kept {
        assert!(
            path.exists(),
            "seed {seed:#x}: {} was swept",
            path.display()
        );
    }
    drop(world.live);
    Ok(trace_of(&calls))
}

/// Set `dir` to mode `dir_mode` and every file in it to `file_mode`, so the
/// test's own umask never decides what a sweep trusts.
fn seal(dir: &Path, dir_mode: u32, file_mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() {
            fs::set_permissions(&path, fs::Permissions::from_mode(file_mode))?;
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(dir_mode))
}

/// One seed's world, swept after another user could have written its
/// directory (`dir_mode`) or its records (`file_mode`): the sweep must release
/// nothing and remove nothing, because nothing there is this user's alone.
fn one_shared_seed(seed: u64, dir_mode: u32, file_mode: u32) -> io::Result<()> {
    let mut rng = Seeded::from_seed(seed);
    let dir = Scratch(std::env::temp_dir().join(format!(
        "lgwks-ledger-shared-{}-{seed:x}-{dir_mode:o}-{file_mode:o}",
        std::process::id()
    )));
    fs::create_dir_all(&dir.0)?;
    let world = draw_world(&mut rng, &dir.0)?;
    seal(&dir.0, dir_mode, file_mode)?;
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: world.images.clone(),
    };
    let swept = sweep(&dir.0, Some(BOOT), &host);
    assert!(
        host.calls.into_inner().is_empty(),
        "seed {seed:#x} {dir_mode:o}/{file_mode:o}: a shared ledger released something"
    );
    assert_eq!(
        swept.records, 0,
        "seed {seed:#x}: a shared record was swept"
    );
    for path in &world.dead {
        assert!(
            path.exists(),
            "seed {seed:#x}: {} was removed",
            path.display()
        );
    }
    drop(world.live);
    Ok(())
}

/// A directory or a record another user can write is never read (#1266): a
/// planted ledger reaps no group and runs no program. Every group and other
/// mode that carries either write bit is swept once on the directory and once
/// on the records, so a check that missed one bit fails here.
#[test]
fn sim_ledger_a_shared_directory_or_record_is_never_read() -> io::Result<()> {
    let shared = (0..0o100_u32).filter(|bits| bits & 0o022 != 0);
    for (seed, bits) in (0_u64..).zip(shared) {
        one_shared_seed(seed, 0o700 | bits, 0o600)?;
        one_shared_seed(seed, 0o700, 0o600 | bits)?;
    }
    Ok(())
}

/// A ledger directory `name` under the temp dir, private to this user.
fn private_dir(name: &str) -> io::Result<Scratch> {
    use std::os::unix::fs::DirBuilderExt as _;
    let dir = Scratch(std::env::temp_dir().join(format!("{name}-{}", std::process::id())));
    fs::DirBuilder::new().mode(0o700).create(&dir.0)?;
    Ok(dir)
}

/// A dead record that runs a release, private to this user.
const DEAD_RECORD: &str = "lgwks-lease 1\n+ 1 r /nonexistent-lgwks-sim/rm,/tmp/x\n";

/// A link stands for nothing in a ledger (#1266): a directory reached through
/// a symlink, and a record that is a symlink to a private dead record, are
/// both left unread, and a record is never created through a shared directory.
#[test]
fn sim_ledger_a_link_or_a_shared_directory_is_never_followed() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: BTreeMap::new(),
    };
    let real = private_dir("lgwks-ledger-real")?;
    fs::write(real.0.join("0-0-0.lease"), DEAD_RECORD)?;
    fs::set_permissions(
        real.0.join("0-0-0.lease"),
        fs::Permissions::from_mode(0o600),
    )?;
    let linked = Scratch(real.0.with_extension("link"));
    symlink(&real.0, &linked.0)?;
    assert_eq!(sweep(&linked.0, Some(BOOT), &host), super::Swept::default());
    assert!(
        real.0.join("0-0-0.lease").exists(),
        "a linked directory was swept"
    );

    let holder = private_dir("lgwks-ledger-holder")?;
    symlink(real.0.join("0-0-0.lease"), holder.0.join("1-0-0.lease"))?;
    assert_eq!(sweep(&holder.0, Some(BOOT), &host), super::Swept::default());
    assert!(host.calls.borrow().is_empty(), "a linked record was read");

    let shared = private_dir("lgwks-ledger-open")?;
    fs::set_permissions(&shared.0, fs::Permissions::from_mode(0o777))?;
    assert!(matches!(
        super::create(&shared.0, Some(BOOT)),
        Err(ref error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert_eq!(
        fs::read_dir(&shared.0)?.count(),
        0,
        "a record was made in a shared directory"
    );
    Ok(())
}

/// A FIFO named like a record opens without blocking and is left unread, so a
/// planted pipe never stalls the first hold (#1266).
#[cfg(not(target_vendor = "apple"))]
#[test]
fn sim_ledger_a_fifo_record_never_blocks_the_sweep() -> io::Result<()> {
    use rustix::fs::{CWD, Mode};
    let dir = private_dir("lgwks-ledger-fifo")?;
    rustix::fs::mkfifoat(CWD, dir.0.join("0-0-0.lease"), Mode::RUSR | Mode::WUSR)?;
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: BTreeMap::new(),
    };
    assert_eq!(sweep(&dir.0, Some(BOOT), &host), super::Swept::default());
    assert!(host.calls.into_inner().is_empty());
    Ok(())
}

/// No `hdiutil` found: no image is read and no device is detached, and the
/// lookup's refusal is all either does.
#[test]
fn sim_ledger_a_missing_hdiutil_reads_and_detaches_nothing() {
    let missing = || Err(io::Error::from(io::ErrorKind::NotFound));
    assert_eq!(super::image_with(missing(), "/dev/disk6"), None);
    assert!(!super::detach_with(missing(), "/dev/disk6"));
}

/// The hostile directory, seed by seed, each seed replayed to one trace.
#[test]
fn sim_ledger_sweep_releases_exactly_the_dead_records_leases() -> io::Result<()> {
    for seed in 0..SEEDS {
        let first = one_seed(seed)?;
        assert_eq!(
            first,
            one_seed(seed)?,
            "seed {seed:#x} replays to one trace"
        );
    }
    Ok(())
}

/// A sweep of a directory that is not there, or is a file, releases nothing
/// and never fails the hold that started it.
#[test]
fn sim_ledger_sweep_of_no_directory_is_empty() -> io::Result<()> {
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: BTreeMap::new(),
    };
    let missing = std::env::temp_dir().join(format!("lgwks-ledger-none-{}", std::process::id()));
    assert_eq!(sweep(&missing, Some(BOOT), &host), super::Swept::default());
    let file = Scratch(missing.with_extension("file"));
    fs::write(&file.0, "x")?;
    assert_eq!(sweep(&file.0, Some(BOOT), &host), super::Swept::default());
    assert!(host.calls.into_inner().is_empty());
    Ok(())
}

/// The fold: a torn last line is ignored, a let-go lease is gone, and a line
/// no ledger writes is skipped.
#[test]
fn sim_ledger_fold_keeps_only_whole_open_leases() {
    let folded = fold(concat!(
        "lgwks-lease 1\n",
        "boot kinfo:1.2\n",
        "+ 1 r /bin/rm,/tmp/a\n",
        "+ 2 d /dev/disk30 ram://64\n",
        "- 1\n",
        "+ 3 d /dev/disk31 -\n",
        "+ 4 r rm,/tmp/relative\n",
        "zz\n",
        "+ 5 r /bin/rm,/tmp/torn",
    ));
    assert_eq!(folded.boot.as_deref(), Some("kinfo:1.2"));
    let ids: Vec<u64> = folded.leases.keys().copied().collect();
    assert_eq!(ids, [2, 3]);
    assert_eq!(fold(""), super::Folded::default());
}

/// A record renamed over by its rewrite: the sweep's open file is no longer
/// the one the path names, though both sit on the same device, so it must not
/// remove the fresh record its live owner just wrote.
#[test]
fn sim_ledger_a_renamed_over_record_is_not_the_one_its_path_names() -> io::Result<()> {
    let dir = private_dir("lgwks-ledger-renamed")?;
    let pinned = super::place::Pinned::open(&dir.0)?;
    let name = std::ffi::OsStr::new("old.lease");
    fs::write(dir.0.join(name), "old")?;
    let open = File::open(dir.0.join(name))?;
    assert!(
        pinned.names_file(&open, name),
        "an untouched record is the one its name names"
    );
    fs::write(dir.0.join("fresh"), "fresh")?;
    fs::rename(dir.0.join("fresh"), dir.0.join(name))?;
    assert!(
        !pinned.names_file(&open, name),
        "a same-device rename over the name was taken for the open record"
    );
    Ok(())
}

/// A release that never ends, here one that stops itself, is cut off at its
/// bound and reads as failed, whatever it would have printed.
#[test]
fn sim_ledger_a_release_past_its_bound_is_killed_and_failed() {
    let stopped = super::bounded_within(
        "/bin/sh",
        &["-c", "echo started; kill -STOP $$"],
        std::time::Duration::from_millis(200),
    );
    assert_eq!(stopped, None, "a release past its bound read as a success");
    let ended = super::bounded_within(
        "/bin/sh",
        &["-c", "echo done"],
        std::time::Duration::from_secs(10),
    );
    assert_eq!(ended.as_deref(), Some("done\n"));
}

/// `hdiutil info` as macOS prints it: each image's block names its path, and
/// the device lines under it.
#[test]
fn sim_ledger_reads_the_image_a_device_is_attached_from() {
    let info = concat!(
        "framework       : 710.60.2\n",
        "================================================\n",
        "image-path      : /Volumes/images/My Disk.dmg\n",
        "image-type      : read-only disk image\n",
        "/dev/disk6          \tGUID_partition_scheme          \t\n",
        "/dev/disk6s1        \tApple_APFS                     \t/Volumes/My Disk\n",
        "================================================\n",
        "image-path      : ram://8388608\n",
        "/dev/disk14\t\t/Volumes/lgwks-test-tmp\n",
    );
    assert_eq!(image_in(info, "/dev/disk6").as_deref(), Some(DMG));
    assert_eq!(image_in(info, "/dev/disk14").as_deref(), Some(RAM));
    assert_eq!(image_in(info, "/dev/disk1"), None);
    assert_eq!(image_in(info, "/dev/disk6s"), None);
}

/// Records made beside a sweep that runs without a pause.
const RACED_CREATES: u32 = 400;

/// Source: in CI a smoke test's lease record fell back to its TMPDIR (run
/// 50524595120, `residue: ... lgwks-leases-0`): a parallel test's sweep locked
/// the fresh record before its creator did, so the create was refused (#1385).
/// Requirement: a sweep running beside record creation never refuses a create
/// and never takes a live owner's record, and a dead creator's staged file is
/// removed by the next sweep.
#[test]
fn sim_ledger_a_sweep_beside_a_create_never_takes_the_fresh_record() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = private_dir("lgwks-ledger-race")?;
    let stop = AtomicBool::new(false);
    let mut failures = Vec::new();
    std::thread::scope(|scope| {
        let sweeper = scope.spawn(|| {
            let host = Model {
                calls: RefCell::new(Vec::new()),
                images: BTreeMap::new(),
            };
            while !stop.load(Ordering::Relaxed) {
                sweep(&dir.0, Some(BOOT), &host);
            }
        });
        for round in 0..RACED_CREATES {
            match super::create(&dir.0, Some(BOOT)) {
                Ok((file, path)) if path.is_file() => drop(file),
                Ok((_, path)) => failures.push(format!("{round}: {} was taken", path.display())),
                Err(error) => failures.push(format!("{round}: refused: {error}")),
            }
        }
        stop.store(true, Ordering::Relaxed);
        if sweeper.join().is_err() {
            failures.push("the sweeper panicked".to_owned());
        }
    });
    assert!(failures.is_empty(), "{failures:#?}");
    let host = Model {
        calls: RefCell::new(Vec::new()),
        images: BTreeMap::new(),
    };
    let (live, path) = super::create(&dir.0, Some(BOOT))?;
    fs::write(dir.0.join("1-1-0.lease-staged"), "lgwks-lease 1\n")?;
    fs::set_permissions(
        dir.0.join("1-1-0.lease-staged"),
        fs::Permissions::from_mode(0o600),
    )?;
    sweep(&dir.0, Some(BOOT), &host);
    let mut left: Vec<String> = fs::read_dir(&dir.0)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<_>>()?;
    left.sort();
    let own = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    assert_eq!(
        left,
        own.into_iter().collect::<Vec<_>>(),
        "only the live record is left"
    );
    drop(live);
    Ok(())
}
