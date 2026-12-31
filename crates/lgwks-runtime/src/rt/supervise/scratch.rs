//! A private temp directory for every supervised child, removed with its group.
//!
//! A child writes temp files where `TMPDIR` points. A child killed by a
//! deadline, a cancel or a dropped task never removes them, and a shared temp
//! dir fills until the disk is full (2026-11-23: 110,965 leaked files, 86 GiB,
//! on the estate's build Mac). So each child gets its own directory as
//! `TMPDIR`, `TMP` and `TEMP`, and the process-group guard that owns the child
//! removes it after the group is killed: what a child leaves in temp ends with
//! the child, on every path (INV-BOT-TEMP-1).
//!
//! - **Crash-safe.** The directories live under one root per supervising
//!   process, `lgwks-tmp-<16 hex>`, whose `.owner` file that process holds an
//!   exclusive lock on while any child directory under it lives. The last
//!   child's drop removes the root, lock still held, so a process leaves no root
//!   behind (#1128 G2); the next child opens a fresh one. The kernel drops the
//!   lock when the process dies, `SIGKILL` included, so a root a supervisor
//!   opens removes every sibling root whose lock it can take, at most once per
//!   [`SWEEP_EVERY`]. A reused pid never keeps a dead root alive: the lock
//!   decides, not the pid.
//! - **The caller's choice wins.** A spec that sets `TMPDIR`, or clears the
//!   environment (whose contract is exactly what the caller names), gets
//!   nothing injected.
//! - **Writers that ignore `TMPDIR`.** macOS `xcrun`, behind the `/usr/bin`
//!   shims for `cc`, `git` and `clang`, writes its cache in the Darwin user
//!   temp dir whatever `TMPDIR` says, through `xcrun_db-XXXXXXXX`; one cut off
//!   (killed, or past a file-size limit) never removes it. While a group runs,
//!   and when it ends, such files idle past [`ABANDONED_AFTER`] are removed, at
//!   most once per [`SWEEP_EVERY`] per process. That dir is shared by every
//!   tool on the machine, so only the process that wins its stamp's [`claim`]
//!   scans it, once per interval per machine (#1130).
//! - **A scan costs one directory read.** A name is judged before any stat, so
//!   a temp dir of other tools' leftovers is read and never stat'd. One scan
//!   runs at a time in a process ([`Scanning`]) and on a machine (the stamp's
//!   lock is held until the scan ends), and each scan stops at
//!   [`SWEEP_BUDGET`]: a dir of 147,035 leaked entries hung a supervisor for
//!   minutes before this (#1215).
//!
//! Not claimed: a child that writes to a fixed path such as `/tmp/x`, or sets
//! its own `TMPDIR` before it forks, writes where it says.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::start::KernelWide;
use crate::durable::locked::LockedFile;
use std::time::{Duration, Instant, SystemTime};

/// The prefix of one supervising process's root of child directories.
const ROOT_PREFIX: &str = "lgwks-tmp-";
/// The file whose exclusive lock marks a root's owner as alive.
const OWNER: &str = ".owner";
/// A file a platform writer abandoned is idle this long: `xcrun` writes and
/// renames its cache within milliseconds.
const ABANDONED_AFTER: Duration = Duration::from_secs(10);
/// The shortest time between two sweeps by one process. A cut-off writer
/// leaked about 1,500 files every few seconds on 2026-11-23, so the bound on
/// what can pile up is this interval plus [`ABANDONED_AFTER`].
const SWEEP_EVERY: Duration = Duration::from_secs(2);
/// The most entries one directory read takes, so a pathological dir bounds it.
const SWEEP_MAX: usize = 1_000_000;
/// The longest one scan runs before it stops, wherever it is. It runs on a
/// dropping child's thread, so it is short; what it leaves, a later scan takes.
const SWEEP_BUDGET: Duration = Duration::from_millis(100);
/// A scan checks [`SWEEP_BUDGET`] before each run of this many entries.
const CHECK_EVERY: usize = 1024;
/// Temp writers that ignore `TMPDIR`: a name prefix and the length of the
/// alphanumeric `mkstemp` suffix after it.
const ABANDONED: &[(&str, usize)] = &[("xcrun_db-", 8)];
/// The stamp in the shared Darwin user temp dir whose claim lets one process
/// per machine scan it for abandoned files each [`SWEEP_EVERY`] (#1130).
const FILES_CLAIM: &str = ".lgwks-sweep-files";
/// The stamp whose claim lets one process per machine scan it for dead roots.
const ROOTS_CLAIM: &str = ".lgwks-sweep-roots";

/// One child's private temp directory, removed when it drops.
#[derive(Debug)]
pub(super) struct Scratch {
    /// The directory the child sees as `TMPDIR`, `TMP` and `TEMP`.
    dir: PathBuf,
}

impl Scratch {
    /// A new directory for one child, or `None` when the caller owns its temp.
    ///
    /// # Errors
    ///
    /// The [`io::Error`] from creating the root or the directory: a child is
    /// never started without the temp scope it was promised.
    pub(super) fn for_spawn(caller_owns_temp: bool) -> io::Result<Option<Self>> {
        if caller_owns_temp {
            return Ok(None);
        }
        let parent = std::env::temp_dir();
        let mut held = ROOT.hold();
        // Two tries: a root something outside this process removed (a temp
        // cleaner, `rm -rf /tmp/*`) is abandoned and a fresh one opened once.
        let mut fresh = false;
        loop {
            let root = match held.take() {
                Some(root) => root,
                None => {
                    fresh = true;
                    open_process_root(&parent)?
                }
            };
            let root = held.insert(root);
            let dir = root
                .path
                .join(NEXT_CHILD.fetch_add(1, Ordering::Relaxed).to_string());
            match fs::create_dir(&dir) {
                Ok(()) => {
                    root.live = root.live.saturating_add(1);
                    return Ok(Some(Self { dir }));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound && !fresh => {
                    lgwks_std::trace::debug!(%error, root = %root.path.display(), "scratch: the open root was removed from outside; opening a fresh one");
                    // Its children's dirs went with it, and their drops count
                    // against no other root.
                    if let Some(gone) = held.take() {
                        drop(gone.owner);
                    }
                }
                Err(error) => {
                    lgwks_std::trace::debug!(%error, dir = %dir.display(), "scratch: the child's temp dir could not be made");
                    // A root opened for this child and never used goes now.
                    close_if_idle(&mut held);
                    return Err(error);
                }
            }
        }
    }

    /// The child's directory, under every name a tool reads its temp from.
    pub(super) fn env(&self) -> [(&'static str, &Path); 3] {
        [
            ("TMPDIR", &self.dir),
            ("TMP", &self.dir),
            ("TEMP", &self.dir),
        ]
    }
}

impl Drop for Scratch {
    /// Remove the child's directory, and the process root with the last one,
    /// then sweep what writers that ignore `TMPDIR` abandoned. Best effort: a
    /// cleanup never fails a run.
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.dir)
            && error.kind() != io::ErrorKind::NotFound
        {
            lgwks_std::trace::debug!(%error, dir = %self.dir.display(), "scratch: the child's temp dir was not removed");
        }
        let mut held = ROOT.hold();
        // Only the root this child was made under counts it: one removed from
        // outside and replaced is not the open root.
        if let Some(root) = held.as_mut()
            && self.dir.parent() == Some(root.path.as_path())
        {
            root.live = root.live.saturating_sub(1);
        }
        close_if_idle(&mut held);
        drop(held);
        sweep_if_due();
    }
}

/// One supervising process's open root.
#[derive(Debug)]
struct Root {
    /// `lgwks-tmp-<16 hex>` under the temp dir it was opened in.
    path: PathBuf,
    /// The `.owner` file whose exclusive lock says this process lives.
    owner: LockedFile,
    /// Child directories under it not yet dropped.
    live: usize,
}

/// Remove the root in `slot` once no child directory under it lives.
///
/// The tree goes first and the owner lock after it, so no other process sees
/// the root unlocked while it still exists. A root that cannot be removed has
/// its lock dropped anyway: the next supervisor's sweep takes it.
fn close_if_idle(slot: &mut Option<Root>) {
    if slot.as_ref().is_none_or(|root| root.live > 0) {
        return;
    }
    let Some(Root { path, owner, .. }) = slot.take() else {
        return;
    };
    if let Err(error) = fs::remove_dir_all(&path)
        && error.kind() != io::ErrorKind::NotFound
    {
        lgwks_std::trace::debug!(%error, root = %path.display(), "scratch: an idle root was not removed; the next supervisor sweeps it");
    }
    drop(owner);
}

/// Sweep the abandoned-writer files now when [`SWEEP_EVERY`] has passed and no
/// other scan of this process runs.
///
/// Synchronous and bounded by [`SWEEP_BUDGET`] and [`SWEEP_MAX`] entries per
/// directory; the driver calls [`sweep_while_running`], which moves it to the
/// blocking pool.
pub(super) fn sweep_if_due() {
    if !sweep_due(Instant::now()) {
        return;
    }
    let Some(_scanning) = Scanning::begin() else {
        lgwks_std::trace::debug!(
            "scratch: a scan of this process still runs, so this one is skipped"
        );
        return;
    };
    let now = SystemTime::now();
    let mut more = within_budget();
    let mut swept = 0_usize;
    for dir in sweep_dirs() {
        // The claim holds the shared dir's stamp until this dir's scan ends.
        if let Some(_claim) = may_scan(&dir, FILES_CLAIM, now) {
            let removed =
                sweep_abandoned_by(&dir, now, &mut |path| path.symlink_metadata(), &mut more);
            swept = swept.saturating_add(removed);
        }
    }
    // Every due sweep reports its count, zero included: at most one line per
    // interval, and a quiet zero is how an operator sees the sweep is alive.
    lgwks_std::trace::debug!(swept, "scratch: abandoned temp files removed");
}

/// A scan's budget: true until [`SWEEP_BUDGET`] from now has passed.
fn within_budget() -> impl FnMut() -> bool {
    let started = Instant::now();
    move || budget_left(started.elapsed(), SWEEP_BUDGET)
}

/// Whether a scan that has `spent` this long still has `budget` left: none
/// once all of it is spent.
fn budget_left(spent: Duration, budget: Duration) -> bool {
    spent < budget
}

/// The one abandoned-file scan this process runs; the next waits until it drops.
struct Scanning {
    /// Made only by [`Scanning::begin`].
    _private: (),
}

impl Scanning {
    /// Begin a scan, or `None` while another of this process runs.
    fn begin() -> Option<Self> {
        SCANNING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
            .then_some(Self { _private: () })
    }
}

impl Drop for Scanning {
    fn drop(&mut self) {
        SCANNING.store(false, Ordering::Release);
    }
}

/// The right to scan one dir until it drops: nothing to hold for a private
/// dir, the locked stamp for the shared one, so no other process on the
/// machine scans it meanwhile.
struct ScanClaim {
    /// The shared dir's stamp, locked; `None` for a private dir.
    _stamp: Option<LockedFile>,
}

/// The sweep a running group's driver makes from its exit poll: due at most
/// once per [`SWEEP_EVERY`], run on the blocking pool, awaited, never detached.
/// A refused pool sheds this sweep; the next poll tries again. The pool is the
/// supervisor's (ADR 0119), so its sweeps share that supervisor's ceiling.
pub(super) async fn sweep_while_running(pool: &lgwks_std::task::BlockingPool) {
    if !sweep_pending(Instant::now()) {
        return;
    }
    let ended = match pool.try_spawn_blocking(sweep_if_due) {
        Ok(job) => job.await.err(),
        Err(refused) => Some(lgwks_std::task::JoinError::Refused(refused)),
    };
    // A sweep that did not finish is shed, never fatal: the next poll's sweep
    // reads the same directory again (ADR 0120).
    if let Some(error) = ended {
        lgwks_std::trace::debug!(%error, "scratch: the running sweep did not finish");
    }
}

/// The next child directory's number within this process's root.
static NEXT_CHILD: AtomicU64 = AtomicU64::new(0);
/// This process's open root, if a child directory under it lives. Kernel-wide
/// by design: the temp dir and the owner lock belong to the process, not a
/// tenant. Held for short filesystem calls, never across an await.
static ROOT: KernelWide<Option<Root>> = KernelWide::new(None);
/// When this process last swept: milliseconds since [`SWEEP_BASE`], plus one.
static LAST_SWEEP: AtomicU64 = AtomicU64::new(0);
/// Set while a [`Scanning`] of this process lives.
static SCANNING: AtomicBool = AtomicBool::new(false);
/// When this process last swept dead owners' roots, on the same clock.
static LAST_ROOT_SWEEP: AtomicU64 = AtomicU64::new(0);
/// The instant sweep times are counted from.
static SWEEP_BASE: OnceLock<Instant> = OnceLock::new();
/// The Darwin user temp dir, read once.
static USER_TEMP: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Where abandoned writers leave files: the Darwin user temp dir `xcrun` uses,
/// and this process's own temp dir, once each.
fn sweep_dirs() -> Vec<PathBuf> {
    let own = std::env::temp_dir();
    let mut dirs = vec![own.clone()];
    if let Some(ref user) = *USER_TEMP.get_or_init(darwin_user_temp) {
        let same = match (user.canonicalize(), own.canonicalize()) {
            (Ok(darwin), Ok(this)) => darwin == this,
            _ => false,
        };
        if !same {
            dirs.push(user.clone());
        }
    }
    dirs
}

/// Whether this process scans `dir` now for the scan kind `stamp` names: the
/// claim to hold while it does, or `None`.
///
/// A private temp dir is small and scanned whenever this process's interval
/// allows. The shared Darwin user temp dir holds every tool's leftovers (30,145
/// entries on the build Mac, #1130), so one process per machine scans it per
/// interval: whichever wins the [`claim`] on its stamp.
fn may_scan(dir: &Path, stamp: &str, now: SystemTime) -> Option<ScanClaim> {
    let shared = match *USER_TEMP.get_or_init(darwin_user_temp) {
        Some(ref user) => match (user.canonicalize(), dir.canonicalize()) {
            (Ok(darwin), Ok(this)) => darwin == this,
            _ => false,
        },
        None => false,
    };
    if !shared {
        return Some(ScanClaim { _stamp: None });
    }
    claim(&dir.join(stamp), now).map(|stamp| ScanClaim {
        _stamp: Some(stamp),
    })
}

/// Claim the machine-wide stamp at `path` for a scan at `now`: the stamp,
/// locked, on a win. The lock lasts until the returned file drops, so a scan
/// longer than [`SWEEP_EVERY`] is never joined by another process's (#1215).
///
/// Wins when this process creates the stamp, or locks it and its last win is
/// [`SWEEP_EVERY`] or more before `now`, or more than that after it (a clock
/// stepped back). A win stamps `now`. A stamp another process holds, or one
/// that cannot be opened, locked or stamped, is not won: the next interval
/// tries again, and one stamp file is all the scan ever leaves.
fn claim(path: &Path, now: SystemTime) -> Option<LockedFile> {
    let (stamp, fresh) = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(stamp) => (stamp, true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            match fs::OpenOptions::new().write(true).open(path) {
                Ok(stamp) => (stamp, false),
                Err(error) => {
                    lgwks_std::trace::debug!(%error, stamp = %path.display(), "scratch: the sweep stamp could not be opened");
                    return None;
                }
            }
        }
        Err(error) => {
            lgwks_std::trace::debug!(%error, stamp = %path.display(), "scratch: the sweep stamp could not be made");
            return None;
        }
    };
    let Ok(stamp) = LockedFile::by(stamp, File::try_lock) else {
        // Another process is deciding or scanning: this interval is its.
        return None;
    };
    let due = fresh
        || match stamp.metadata().and_then(|meta| meta.modified()) {
            Ok(last) => match now.duration_since(last) {
                Ok(age) => age >= SWEEP_EVERY,
                Err(ahead) => ahead.duration() > SWEEP_EVERY,
            },
            Err(error) => {
                lgwks_std::trace::debug!(%error, stamp = %path.display(), "scratch: the sweep stamp has no readable age");
                false
            }
        };
    if !due {
        return None;
    }
    match stamp.set_modified(now) {
        Ok(()) => Some(stamp),
        Err(error) => {
            lgwks_std::trace::debug!(%error, stamp = %path.display(), "scratch: the sweep stamp could not be stamped");
            None
        }
    }
}

/// `getconf DARWIN_USER_TEMP_DIR`: the directory `xcrun` writes to, which
/// `TMPDIR` does not move. `None` off macOS or when it cannot be read.
fn darwin_user_temp() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let getconf = match lgwks_std::process::system_tool("getconf") {
        Ok(getconf) => getconf,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "scratch: no system getconf");
            return None;
        }
    };
    let output = match std::process::Command::new(getconf)
        .arg("DARWIN_USER_TEMP_DIR")
        .output()
    {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            lgwks_std::trace::debug!(status = ?output.status, "scratch: getconf refused DARWIN_USER_TEMP_DIR");
            return None;
        }
        Err(error) => {
            lgwks_std::trace::debug!(%error, "scratch: getconf could not run");
            return None;
        }
    };
    let text = match String::from_utf8(output.stdout) {
        Ok(text) => text,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "scratch: DARWIN_USER_TEMP_DIR is not UTF-8");
            return None;
        }
    };
    let dir = text.trim();
    if dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(dir))
    }
}

/// A fresh root for this process under `parent`, with no child yet. The caller
/// holds [`ROOT`], so two spawns never open two roots. A due open also removes
/// the roots of owners that died: at most once per [`SWEEP_EVERY`], since a
/// process that spawns one child at a time reopens its root for each.
fn open_process_root(parent: &Path) -> io::Result<Root> {
    let (path, owner) = open_root(parent)?;
    let at = sweep_clock(Instant::now());
    let last = LAST_ROOT_SWEEP.load(Ordering::Relaxed);
    let due = elapsed_enough(last, at);
    if due {
        LAST_ROOT_SWEEP.store(at, Ordering::Relaxed);
    }
    let now = SystemTime::now();
    // The claim holds the shared dir's stamp until the sweep ends.
    if let Some(_claim) = sweeps_roots(parent, due, now) {
        let swept = sweep_dead_roots(parent, &path, now, &mut within_budget());
        lgwks_std::trace::debug!(swept, root = %path.display(), "scratch: dead owners' roots removed");
    }
    Ok(Root {
        path,
        owner,
        live: 0,
    })
}

/// Whether this root open sweeps dead roots under `parent`: this process is
/// `due`, and for the shared Darwin dir it won the machine's claim (#1130).
/// The claim is not tried when not due, so a private parent gets no stamp.
fn sweeps_roots(parent: &Path, due: bool, now: SystemTime) -> Option<ScanClaim> {
    if !due {
        return None;
    }
    may_scan(parent, ROOTS_CLAIM, now)
}

/// Create a fresh root under `parent`, named by 64 random bits (INV-BOT-116),
/// holding its owner lock. The lock, not the name, says whether its owner lives;
/// `create_dir` refuses a name that exists, so a collision is an error.
fn open_root(parent: &Path) -> io::Result<(PathBuf, LockedFile)> {
    let unique = lgwks_std::random::bytes::<8>().map_err(io::Error::other)?;
    let root = parent.join(format!("{ROOT_PREFIX}{:016x}", u64::from_be_bytes(unique)));
    fs::create_dir(&root)?;
    let owner = LockedFile::by(File::create(root.join(OWNER))?, File::lock)?;
    Ok((root, owner))
}

/// Remove every root under `parent` but `keep` whose owner lock is free and
/// whose owner file is idle past [`ABANDONED_AFTER`] at `now`.
///
/// The idle bound closes the window between another process's `create_dir`
/// of its root and its `lock` of the owner file: a root that young is never
/// taken, so a sweep cannot remove a root its owner is still opening.
///
/// A root whose owner file cannot be opened is left alone: only a lock this
/// process took proves its owner gone. The scan asks `more` before each
/// [`CHECK_EVERY`] entries and stops on `false`. Returns how many roots were
/// removed.
fn sweep_dead_roots(
    parent: &Path,
    keep: &Path,
    now: SystemTime,
    more: &mut dyn FnMut() -> bool,
) -> usize {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "scratch: the temp dir is unreadable, so no dead root is swept");
            return 0;
        }
    };
    let mut removed = 0_usize;
    for (seen, entry) in entries.flatten().take(SWEEP_MAX).enumerate() {
        if seen.is_multiple_of(CHECK_EVERY) && !more() {
            lgwks_std::trace::debug!(
                seen,
                removed,
                "scratch: the root sweep's budget is spent; the next sweep goes on"
            );
            break;
        }
        let path = entry.path();
        let named = match entry.file_name().to_str() {
            Some(name) => name.starts_with(ROOT_PREFIX),
            None => false,
        };
        if !named || path == keep {
            continue;
        }
        let Ok(owner) = File::open(path.join(OWNER)) else {
            continue;
        };
        let idle = match owner.metadata().and_then(|meta| meta.modified()) {
            Ok(modified) => owner_idle(modified, now),
            Err(error) => {
                lgwks_std::trace::debug!(%error, root = %path.display(), "scratch: a root's owner file has no readable age, so it stays");
                false
            }
        };
        if idle
            && let Ok(_dead) = LockedFile::by(owner, File::try_lock)
            && fs::remove_dir_all(&path).is_ok()
        {
            removed = removed.saturating_add(1);
        }
    }
    removed
}

/// Whether an owner file last written at `modified` is old enough at `now` for
/// its root to be swept. One written after `now` (a clock step) is not.
fn owner_idle(modified: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(modified) {
        Ok(age) => age >= ABANDONED_AFTER,
        Err(ahead) => {
            lgwks_std::trace::debug!(ahead = ?ahead.duration(), "scratch: a root's owner file is newer than the sweep, so it stays");
            false
        }
    }
}

/// Milliseconds since [`SWEEP_BASE`] at `now`, plus one so zero means never.
fn sweep_clock(now: Instant) -> u64 {
    let base = *SWEEP_BASE.get_or_init(|| now);
    let elapsed = now.saturating_duration_since(base).as_millis();
    match u64::try_from(elapsed) {
        Ok(ms) => ms.saturating_add(1),
        Err(_) => u64::MAX,
    }
}

/// Whether `at` is [`SWEEP_EVERY`] or more past `last`, where `last == 0` is
/// never swept.
fn elapsed_enough(last: u64, at: u64) -> bool {
    last == 0 || u128::from(at.saturating_sub(last)) >= SWEEP_EVERY.as_millis()
}

/// Whether a sweep is due at `now`, without claiming it.
fn sweep_pending(now: Instant) -> bool {
    elapsed_enough(LAST_SWEEP.load(Ordering::Relaxed), sweep_clock(now))
}

/// Whether a sweep is due at `now`, claiming it when it is: one sweeper wins.
fn sweep_due(now: Instant) -> bool {
    let last = LAST_SWEEP.load(Ordering::Relaxed);
    let at = sweep_clock(now);
    elapsed_enough(last, at)
        && LAST_SWEEP
            .compare_exchange(last, at, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// Whether `name` has the shape of a file a writer that ignores `TMPDIR`
/// leaves: one of [`ABANDONED`]'s prefixes and its exact alphanumeric suffix.
/// Judged from the name alone, so a scan stats only these.
fn shaped(name: &str) -> bool {
    ABANDONED
        .iter()
        .any(|&(prefix, len)| match name.strip_prefix(prefix) {
            Some(rest) => {
                rest.len() == len && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }
            None => false,
        })
}

/// Whether `name`, a regular file last written at `modified`, is a temp file a
/// writer that ignores `TMPDIR` abandoned, judged at `now`.
fn abandoned(name: &str, regular: bool, modified: SystemTime, now: SystemTime) -> bool {
    let shaped = shaped(name);
    let idle = match now.duration_since(modified) {
        Ok(idle) => idle >= ABANDONED_AFTER,
        // Written after `now`: a live write, or a clock step. Never abandoned.
        Err(ahead) => {
            lgwks_std::trace::debug!(ahead = ?ahead.duration(), name, "scratch: a temp file is newer than the sweep, so it stays");
            false
        }
    };
    shaped && regular && idle
}

/// Remove the abandoned temp files directly in `dir`, judged at `now`.
///
/// Only a [`shaped`] name is passed to `stat`, so a dir of other tools'
/// leftovers costs one read and no stat (#1215). The scan asks `more` before
/// each [`CHECK_EVERY`] entries and stops on `false`. Returns how many files
/// were removed.
fn sweep_abandoned_by(
    dir: &Path,
    now: SystemTime,
    stat: &mut dyn FnMut(&Path) -> io::Result<fs::Metadata>,
    more: &mut dyn FnMut() -> bool,
) -> usize {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            lgwks_std::trace::debug!(%error, dir = %dir.display(), "scratch: a temp dir is unreadable, so nothing in it is swept");
            return 0;
        }
    };
    let mut removed = 0_usize;
    for (seen, entry) in entries.flatten().take(SWEEP_MAX).enumerate() {
        if seen.is_multiple_of(CHECK_EVERY) && !more() {
            lgwks_std::trace::debug!(seen, removed, dir = %dir.display(), "scratch: the file sweep's budget is spent; the next sweep goes on");
            break;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !shaped(name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = stat(&path) else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if abandoned(name, meta.is_file(), modified, now) && fs::remove_file(&path).is_ok() {
            removed = removed.saturating_add(1);
        }
    }
    removed
}

#[cfg(test)]
#[path = "sim_scratch.rs"]
mod sim_scratch;
