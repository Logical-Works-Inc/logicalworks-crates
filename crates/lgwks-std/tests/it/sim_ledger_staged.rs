//! A lease record takes its name only once its owner locks it (#1385), judged
//! through the public hold and the files a ledger leaves on disk.
//!
//! The owner of a record is a real process (this test binary run again in a
//! role, see `roles`), so every lock, link and unlink below is the kernel's,
//! and a peer's sweep is another process's first hold. Four things are
//! promised to whoever reads the ledger directory:
//!
//! 1. A `*.lease` name is never seen unlocked or empty while its owner lives,
//!    however many peers start at once, and no hold is refused for a peer's
//!    sweep.
//! 2. A hold leaves one record, mode 0600, one name, and no `*.lease-staged`
//!    file; what the owner and its lifeline held is released whichever of them
//!    dies, and the ledger is empty once everything is swept.
//! 3. A staged file is only ever removed: never read as a record, never
//!    followed, never taken from a process that locks it, and never allowed to
//!    stall or unbound a sweep.
//! 4. A directory another user can write is refused by name, with nothing in
//!    it removed; a volume that cannot hard-link still takes a hold.
//!
//! One seed draws the fleet; the oracle is a model written from the promises
//! above, never the ledger's own listing.

#![cfg(all(unix, feature = "process"))]

mod files;
mod roles;
mod squat;

use std::collections::BTreeSet;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lgwks_std::process::{identify_process, kill_process};
use lgwks_std::seeded::Seeded;

use crate::seeded_bytes::below;
use crate::seeded_sweep::{SWEEP_SEEDS, fold, fold_usize, initial_trace};
use files::sweep_clean;
use roles::{
    Case, HEADER, Owner, Stop, TestResult, act_by_role, all_stop, names_in, plant, run_sweeper,
    shown_in, trap_line, wait_record_gone, wait_unlocked,
};

/// The test the roles re-run this binary as.
const ENTRY: &str = "sim_ledger_staged::\
    sim_ledger_staged_a_fleet_of_first_holds_loses_no_record_and_leaves_no_residue";

/// How an owner dies in a fleet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Death {
    /// It exits with its holds open; its lifeline releases.
    Quit,
    /// It is SIGKILLed; its lifeline releases.
    KillOwner,
    /// Its lifeline is SIGKILLed, then it is: only a later sweep releases.
    KillBoth,
}

impl Death {
    /// The value of this death in a trace.
    const fn code(self) -> u64 {
        match self {
            Self::Quit => 1,
            Self::KillOwner => 2,
            Self::KillBoth => 3,
        }
    }
}

/// What the seed drew for a fleet.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Plan {
    /// Per owner: its later steps (`true` takes a hold, `false` lets the last
    /// go) and how it dies.
    owners: Vec<(Vec<bool>, Death)>,
    /// The order the steps of all owners are taken in: an owner per step.
    order: Vec<usize>,
}

impl Plan {
    /// Draw a plan.
    fn draw(seed: u64) -> Self {
        let mut rng = Seeded::from_seed(seed);
        let count = below(&mut rng, 9).saturating_add(6);
        let owners: Vec<(Vec<bool>, Death)> = (0..count)
            .map(|_| {
                let steps = (0..below(&mut rng, 5))
                    .map(|_| below(&mut rng, 3) != 0)
                    .collect();
                let death = match below(&mut rng, 3) {
                    0 => Death::Quit,
                    1 => Death::KillOwner,
                    _ => Death::KillBoth,
                };
                (steps, death)
            })
            .collect();
        let mut order: Vec<usize> = owners
            .iter()
            .enumerate()
            .flat_map(|(index, owner)| std::iter::repeat_n(index, owner.0.len()))
            .collect();
        for at in (1..order.len()).rev() {
            let with = below(&mut rng, at.saturating_add(1));
            order.swap(at, with);
        }
        Self { owners, order }
    }
}

/// A watcher: every `*.lease` it can open, while its owners live, is locked
/// and begins with its header. What it sees otherwise is returned.
fn watch(dir: &Path, stop: &AtomicBool) -> Vec<String> {
    let mut seen = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".lease") {
                continue;
            }
            let Ok(file) = File::open(entry.path()) else {
                continue;
            };
            if file.try_lock().is_ok() {
                seen.push(format!("{name}: seen under its record name, unlocked"));
                continue;
            }
            match fs::read_to_string(entry.path()) {
                Ok(text) if !text.starts_with(&format!("{HEADER}\n")) => {
                    seen.push(format!(
                        "{name}: seen under its record name, headless: {text:?}"
                    ));
                }
                _ => {}
            }
        }
        std::thread::yield_now();
    }
    seen
}

/// What a freshly written record of `owner`'s first hold must say.
fn first_record(case: &Case, owner: &Owner, boot: Option<&str>) -> String {
    let mark = case.marks().join(format!("{}-0", owner.tag));
    let boot = match boot {
        Some(boot) => format!("{boot}\n"),
        None => String::new(),
    };
    format!("{HEADER}\n{boot}+ 1 r /bin/mkdir,{}\n", mark.display())
}

/// Judge the ledger once every owner has taken its first hold and none has
/// done more: one record each, whole, locked, private, one name, and nothing
/// else in the directory.
fn judge_first_holds(case: &Case, owners: &[Owner]) -> Result<Vec<String>, Box<dyn Error>> {
    let boot = identify_process(1)?.map(|init| format!("boot {}", init.started()));
    let mut problems = Vec::new();
    let mut owned = BTreeSet::new();
    for entry in fs::read_dir(case.leases())? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".lease") else {
            problems.push(format!(
                "{name}: a file that is no record outlived every create"
            ));
            continue;
        };
        let pid: Option<i32> = stem.split('-').next().and_then(|pid| pid.parse().ok());
        let Some(owner) = owners.iter().find(|owner| Some(owner.pid) == pid) else {
            problems.push(format!("{name}: no owner of this fleet made it"));
            continue;
        };
        if !owned.insert(owner.pid) {
            problems.push(format!("{name}: a second record for {}", owner.tag));
        }
        let meta = fs::symlink_metadata(entry.path())?;
        let mode = meta.permissions().mode() & 0o7777;
        if !meta.is_file() || mode != 0o600 || meta.nlink() != 1 {
            problems.push(format!(
                "{name}: mode {mode:o}, {} names, file {}",
                meta.nlink(),
                meta.is_file()
            ));
        }
        let file = File::open(entry.path())?;
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => {}
            Ok(()) => problems.push(format!("{name}: its owner lives and its lock is free")),
            Err(TryLockError::Error(error)) => problems.push(format!("{name}: {error}")),
        }
        let text = fs::read_to_string(entry.path())?;
        let want = first_record(case, owner, boot.as_deref());
        if text != want {
            problems.push(format!("{name}: holds {text:?}, not {want:?}"));
        }
    }
    for owner in owners {
        if !owned.contains(&owner.pid) {
            problems.push(format!("{}: its record is gone while it lives", owner.tag));
        }
    }
    Ok(problems)
}

/// One later step of an owner: a hold taken or the last let go.
fn step_owner(owner: &mut Owner, take: bool) -> Result<Option<String>, Box<dyn Error>> {
    let take = take || owner.held.is_empty();
    owner.send(if take { "hold" } else { "drop" })?;
    let said = owner.hear()?;
    if take {
        return Ok(owner.took(&said));
    }
    if said != "dropped" {
        return Ok(Some(format!("{}: a drop was answered {said:?}", owner.tag)));
    }
    if let Some(mark) = owner.held.pop() {
        owner.dropped.push(mark);
    }
    Ok(None)
}

/// End `owner` the way `death` says, and reap it.
fn end_owner(owner: &mut Owner, death: Death) -> Result<Option<String>, Box<dyn Error>> {
    let mut problem = None;
    match death {
        Death::Quit => {
            owner.send("quit")?;
            let said = owner.hear()?;
            if said != "quitting" {
                problem = Some(format!("{}: quit was answered {said:?}", owner.tag));
            }
        }
        Death::KillOwner => kill_process(owner.pid)?,
        Death::KillBoth => {
            kill_process(owner.lifeline)?;
            if !all_stop(&[owner.lifeline])? {
                problem = Some(format!("{}: its lifeline outlived SIGKILL", owner.tag));
            }
            kill_process(owner.pid)?;
        }
    }
    owner.child.wait()?;
    Ok(problem)
}

/// One fleet: owners starting their first holds together, each stepped, then
/// killed or ended, then one sweeper. Returns what broke.
fn one_fleet(seed: u64, plan: &Plan) -> Result<Vec<String>, Box<dyn Error>> {
    let case = Case::new(&format!("fleet-{seed:x}"))?;
    let leases = case.leases();
    let mut problems = Vec::new();
    let mut owners = Vec::new();
    for index in 0..plan.owners.len() {
        owners.push(Owner::start(
            &case,
            ENTRY,
            &format!("o{index}"),
            (&leases, None),
        )?);
    }
    // Every first hold at once, with a watcher on the directory.
    let stop = AtomicBool::new(false);
    let (said, seen) = std::thread::scope(|scope| {
        let _guard = Stop(&stop);
        let watcher = scope.spawn(|| watch(&leases, &stop));
        let mut sent = Vec::new();
        for owner in &mut owners {
            sent.push(owner.send("hold"));
        }
        let said: Vec<_> = owners.iter_mut().map(Owner::hear).collect();
        stop.store(true, Ordering::Relaxed);
        (said, (sent, watcher.join()))
    });
    let (sent, watched) = seen;
    for (owner, sent) in owners.iter().zip(sent) {
        if let Err(error) = sent {
            problems.push(format!("{}: {error}", owner.tag));
        }
    }
    match watched {
        Ok(seen) => problems.extend(seen),
        Err(_) => problems.push("the watcher panicked".to_owned()),
    }
    for (owner, said) in owners.iter_mut().zip(said) {
        problems.extend(owner.took(&said?));
    }
    problems.extend(judge_first_holds(&case, &owners)?);
    // Later steps, in the drawn order.
    let mut taken = vec![0_usize; owners.len()];
    for &index in &plan.order {
        let (Some(owner), Some(slot), Some(drawn)) = (
            owners.get_mut(index),
            taken.get_mut(index),
            plan.owners.get(index),
        ) else {
            lgwks_std::trace::debug!(index, "a fleet plan: returning an error to the caller");
            return Err(format!("the plan names owner {index}, past the fleet").into());
        };
        let step = *slot;
        *slot = slot.saturating_add(1);
        let Some(&take) = drawn.0.get(step) else {
            lgwks_std::trace::debug!(index, "a fleet plan: returning an error to the caller");
            return Err(format!("the plan ran owner {index} past its steps").into());
        };
        problems.extend(step_owner(owner, take)?);
    }
    for (owner, &(_, death)) in owners.iter_mut().zip(&plan.owners) {
        problems.extend(end_owner(owner, death)?);
    }
    if !wait_unlocked(&leases)? {
        problems.push("a record stayed locked after every owner and lifeline died".to_owned());
    }
    // One more process's first hold sweeps what no lifeline released.
    let swept = run_sweeper(&case, ENTRY, "final", &leases)?;
    if !swept.held() {
        problems.push(format!(
            "the last sweeper said {:?}, ok {}",
            swept.said, swept.ok
        ));
    }
    if !wait_record_gone(&leases, swept.pid)? {
        problems.push("the last sweeper's own record was never removed".to_owned());
    }
    let left = shown_in(&leases)?;
    if !left.is_empty() {
        problems.push(format!("the ledger is not empty after the sweep: {left:?}"));
    }
    for owner in &owners {
        for &mark in &owner.held {
            if !case.marks().join(format!("{}-{mark}", owner.tag)).is_dir() {
                problems.push(format!(
                    "{}-{mark}: held at its death, never released",
                    owner.tag
                ));
            }
        }
        for &mark in &owner.dropped {
            if case.marks().join(format!("{}-{mark}", owner.tag)).exists() {
                problems.push(format!("{}-{mark}: let go, yet released", owner.tag));
            }
        }
    }
    if case.marks().join("final").exists() {
        problems.push("the last sweeper's dropped hold was released".to_owned());
    }
    Ok(problems)
}

/// A crowd of owners each take a first hold at the same moment, each peer's
/// first hold sweeping the others' records, and then die by every route
/// (#1385). A watcher on the directory sees every `.lease` name locked and
/// headed while its owner lives; no hold is refused; each owner has exactly
/// one 0600 record of one name and no `.lease-staged` file is left; what each
/// held is released whichever of owner and lifeline died, and what was let go
/// is not; and a last sweep leaves the ledger empty. Catches a record linked
/// before it is locked or headed, a create refused for a peer's sweep, a
/// staged file left behind, and a sweep that takes a live owner's record.
#[test]
fn sim_ledger_staged_a_fleet_of_first_holds_loses_no_record_and_leaves_no_residue() -> TestResult {
    if let Some(done) = act_by_role() {
        return done;
    }
    let mut trace = initial_trace();
    for seed in SWEEP_SEEDS {
        let plan = Plan::draw(seed);
        assert_eq!(plan, Plan::draw(seed), "seed {seed:#x}: the plan replays");
        let problems = one_fleet(seed, &plan)?;
        assert!(problems.is_empty(), "seed {seed:#x}: {problems:#?}");
        fold_usize(&mut trace, plan.owners.len());
        fold_usize(&mut trace, plan.order.len());
        for &(_, death) in &plan.owners {
            fold(&mut trace, death.code());
        }
    }
    assert_ne!(trace, initial_trace(), "the seeds drew fleets");
    Ok(())
}

/// A directory another user can write is never made a ledger and nothing in it
/// is removed, staged files included (#1266, #1385): the hold is refused as
/// `PermissionDenied` naming why, and the directory holds exactly what it did.
/// Catches a staged pass that runs on a directory the record pass refuses, and
/// a create that falls back to making a record there.
#[test]
fn sim_ledger_staged_a_directory_another_user_can_write_keeps_its_files_and_refuses_the_hold()
-> TestResult {
    for (n, mode) in [0o720_u32, 0o702, 0o777, 0o770].into_iter().enumerate() {
        let case = Case::new(&format!("shared-{n}"))?;
        let leases = case.leases();
        let trap = trap_line(&case, n);
        plant(
            &leases,
            OsStr::new("1-1-0.lease-staged"),
            &format!("{HEADER}\n{trap}"),
        )?;
        plant(
            &leases,
            OsStr::new("2-2-0.lease"),
            &format!("{HEADER}\n{trap}"),
        )?;
        fs::set_permissions(&leases, fs::Permissions::from_mode(mode))?;
        let before = names_in(&leases)?;
        let swept = run_sweeper(&case, ENTRY, "shared", &leases)?;
        fs::set_permissions(&leases, fs::Permissions::from_mode(0o700))?;
        assert!(
            swept.said.starts_with("refused PermissionDenied"),
            "mode {mode:o}: {:?}",
            swept.said
        );
        assert!(
            swept.said.contains("only this user can write")
                || swept.said.contains("LGWKS_LEASE_DIR"),
            "mode {mode:o}: the refusal does not say why: {:?}",
            swept.said
        );
        assert_eq!(
            names_in(&leases)?,
            before,
            "mode {mode:o}: the directory changed"
        );
        assert!(
            shown_in(&case.marks())?.is_empty(),
            "mode {mode:o}: a planted line ran"
        );
    }
    Ok(())
}

/// An owner under a umask that strips owner bits, as a hardened shell leaves:
/// its record must still be one a later sweep can read, or what its owner and
/// lifeline both died holding is never released and the record is never
/// removed.
#[test]
fn sim_ledger_staged_a_record_made_under_a_strict_umask_is_still_swept() -> TestResult {
    let mut problems = Vec::new();
    for mask in ["0", "0277", "0377", "0777"] {
        let case = Case::new(&format!("umask-{mask}"))?;
        let leases = case.leases();
        let mut owner = Owner::start(&case, ENTRY, "mask", (&leases, Some(mask)))?;
        owner.send("hold")?;
        let said = owner.hear()?;
        assert_eq!(owner.took(&said), None, "umask {mask}");
        kill_process(owner.lifeline)?;
        assert!(
            all_stop(&[owner.lifeline])?,
            "umask {mask}: the lifeline outlived SIGKILL"
        );
        kill_process(owner.pid)?;
        owner.child.wait()?;
        assert!(wait_unlocked(&leases)?, "umask {mask}");
        let mut modes = Vec::new();
        for name in shown_in(&leases)? {
            let meta = fs::symlink_metadata(leases.join(&name))?;
            modes.push(format!("{name}:{:o}", meta.permissions().mode() & 0o7777));
        }
        let swept = sweep_clean(&case, "after-mask", &leases)?;
        if !case.marks().join("mask-0").is_dir() {
            problems.push(format!(
                "umask {mask}: the hold of a dead owner was never released \
                 (records before the sweep {modes:?}, sweeper said {:?})",
                swept.said
            ));
        }
        let left = shown_in(&leases)?;
        if !left.is_empty() {
            problems.push(format!(
                "umask {mask}: the record was never removed: {left:?}"
            ));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// A ledger on a volume that cannot hard-link (a FAT or exFAT stick, an SMB
/// share) still takes holds: the record needs no second name to be whole. An
/// 8 MB FAT image is made and attached for the case and detached after.
#[cfg(target_os = "macos")]
#[test]
fn sim_ledger_staged_a_volume_that_cannot_hard_link_still_takes_a_hold() -> TestResult {
    /// The attached image, detached and removed when it drops.
    struct Volume(std::path::PathBuf);

    impl Drop for Volume {
        fn drop(&mut self) {
            let detached = std::process::Command::new("hdiutil")
                .args(["detach", "-force", "-quiet"])
                .arg(self.0.join("mnt"))
                .status();
            if !matches!(detached, Ok(status) if status.success()) {
                lgwks_std::trace::debug!(?detached, "a FAT image could not be detached");
            }
            if let Err(error) = fs::remove_dir_all(&self.0) {
                lgwks_std::trace::debug!(%error, "a FAT image directory could not be removed");
            }
        }
    }

    let root = std::env::temp_dir().join(format!("lgwks-staged-fat-{}", std::process::id()));
    fs::create_dir_all(root.join("mnt"))?;
    let volume = Volume(root);
    let image = volume.0.join("fat.sparseimage");
    let made = std::process::Command::new("hdiutil")
        .args([
            "create", "-quiet", "-size", "8m", "-fs", "MS-DOS", "-volname", "LGFAT",
        ])
        .args(["-type", "SPARSE"])
        .arg(&image)
        .status()?;
    assert!(made.success(), "a FAT image could not be made");
    // A hosted runner can refuse an attach while its disk arbitration is busy
    // (queue run 50538522856), so it is tried three times and every refusal
    // is shown whole.
    let mut refusals = Vec::new();
    for _ in 0..3 {
        let attached = std::process::Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-mountpoint"])
            .arg(volume.0.join("mnt"))
            .arg(&image)
            .output()?;
        if attached.status.success() {
            break;
        }
        refusals.push(String::from_utf8_lossy(&attached.stderr).into_owned());
    }
    assert!(
        refusals.len() < 3,
        "a FAT image could not be attached: {refusals:#?}"
    );
    let leases = volume.0.join("mnt").join("leases");
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&leases)?;
    let case = Case::new("fat")?;
    let mut owner = Owner::start(&case, ENTRY, "fat", (&leases, None))?;
    owner.send("hold")?;
    let said = owner.hear()?;
    assert_eq!(
        owner.took(&said),
        None,
        "a hold on a volume with no hard links was refused"
    );
    let names = shown_in(&leases)?;
    assert_eq!(names.len(), 1, "one record expected: {names:?}");
    assert!(
        names.iter().all(|name| name.ends_with(".lease")),
        "a staged file was left: {names:?}"
    );
    owner.send("quit")?;
    assert_eq!(owner.hear()?, "quitting");
    owner.child.wait()?;
    let marked = crate::seeded_bytes::poll_within(roles::POLL, || {
        Ok(case.marks().join("fat-0").is_dir().then_some(()))
    })?;
    assert!(
        marked.is_some(),
        "the hold was not released when its owner ended"
    );
    Ok(())
}
