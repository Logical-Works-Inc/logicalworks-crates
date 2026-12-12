//! Seeded simulations of the adoption sweep's leader-first read (#1253).
//!
//! The kernel rule under test: an orphan re-parents to its subreaper's first
//! live thread (`find_new_reaper` into `find_alive_thread`, `kernel/exit.c`),
//! and the thread list starts at the thread-group leader. So the adoptees sit in
//! `/proc/<pid>/task/<pid>/children`, and one read finds them whatever the
//! number of threads. Each sim stands a fake `/proc` for a process of N idle
//! threads (N drawn from the seed, 1 to 256), reads it through the injected
//! reader, and counts the reads. The oracle is the list the sim wrote, never the
//! code's own output. The same claim on the real `/proc`, with real threads and
//! a real orphan, is `tests/it/sim_sweep_leader.rs`.

use std::error::Error;
use std::io;
use std::path::Path;

use super::super::table::read_children_with;
use super::adoptees_under;
use crate::seeded::{DrawError, SWEEP_SEEDS, Seeded};

/// What every sim returns: a fixture that cannot be built fails with its cause.
type SimResult = Result<(), Box<dyn Error>>;

/// Why a fixture could not be drawn or built.
#[derive(Debug)]
enum Fault {
    /// A file or directory of the fake tree could not be made.
    Io(io::Error),
    /// A bounded draw had no value.
    Draw(DrawError),
    /// A drawn count did not fit the width it was needed in.
    Range(std::num::TryFromIntError),
    /// A thread id would pass `i32::MAX`.
    ThreadId,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Io(ref error) => write!(formatter, "fixture file: {error}"),
            Self::Draw(ref error) => write!(formatter, "fixture draw: {error}"),
            Self::Range(ref error) => write!(formatter, "fixture count: {error}"),
            Self::ThreadId => formatter.write_str("a fixture thread id passes i32::MAX"),
        }
    }
}

impl Error for Fault {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match *self {
            Self::Io(ref error) => Some(error),
            Self::Draw(ref error) => Some(error),
            Self::Range(ref error) => Some(error),
            Self::ThreadId => None,
        }
    }
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<DrawError> for Fault {
    fn from(error: DrawError) -> Self {
        Self::Draw(error)
    }
}

impl From<std::num::TryFromIntError> for Fault {
    fn from(error: std::num::TryFromIntError) -> Self {
        Self::Range(error)
    }
}

/// The most idle threads a drawn process holds.
const MAX_IDLE_THREADS: u64 = 256;

/// The thread bound a whole scan is held to in these sims, as the shipped
/// capture's is.
const SCAN_BOUND: usize = 64;

/// Seeds drawn per sweep beyond the named four.
const EXTRA_SEEDS: u64 = 28;

/// How the leader's task entry stands in a fake `/proc`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Leader {
    /// Listed: its `children` file names the adoptees.
    Listed,
    /// Gone: no task entry for the leader; an idle thread holds the adoptees.
    Gone,
    /// Unreadable: its `children` is a directory, so a read fails with `EISDIR`.
    Unreadable,
}

/// A fake `/proc` for one process, and what its files say.
struct Proc {
    /// The tree's root, removed on drop.
    root: tempfile::TempDir,
    /// The process id.
    pid: i32,
    /// The idle threads beside the leader.
    idle: usize,
    /// The orphans the subreaper adopted, ascending.
    adoptees: Vec<i32>,
    /// The children the idle threads forked themselves, ascending.
    direct: Vec<i32>,
}

impl Proc {
    /// Every child any thread lists, ascending: what a whole scan answers.
    fn everyone(&self) -> Vec<i32> {
        let mut all = self.adoptees.clone();
        all.extend_from_slice(&self.direct);
        all.sort_unstable();
        all
    }
}

/// One `children` file's text as the kernel writes it: pids and a space each.
fn kernel_text(pids: &[i32]) -> String {
    pids.iter().map(|pid| format!("{pid} ")).collect()
}

/// The fake `/proc` the seed draws, with the leader in the given state.
fn build(seed: u64, leader: Leader) -> Result<Proc, Fault> {
    let mut rng = Seeded::from_seed(seed);
    let pid = i32::try_from(1_000_u64.saturating_add(rng.below(1_000)?))?;
    let idle = usize::try_from(rng.below(MAX_IDLE_THREADS)?.saturating_add(1))?;
    let mut adoptees = Vec::new();
    for slot in 0..rng.below(4)?.saturating_add(1) {
        let base = 10_000_u64.saturating_add(slot.saturating_mul(97));
        adoptees.push(i32::try_from(base.saturating_add(rng.below(97)?))?);
    }
    let holder = usize::try_from(rng.below(u64::try_from(idle)?)?)?.saturating_add(1);
    let root = tempfile::tempdir()?;
    let task = root.path().join(pid.to_string()).join("task");
    let own_dir = task.join(pid.to_string());
    match leader {
        Leader::Listed => {
            std::fs::create_dir_all(&own_dir)?;
            std::fs::write(own_dir.join("children"), kernel_text(&adoptees))?;
        }
        Leader::Gone => {}
        Leader::Unreadable => std::fs::create_dir_all(own_dir.join("children"))?,
    }
    let mut direct = Vec::new();
    let mut next = 20_000_i32;
    for offset in 1..=idle {
        let tid = pid
            .checked_add(i32::try_from(offset)?)
            .ok_or(Fault::ThreadId)?;
        let dir = task.join(tid.to_string());
        std::fs::create_dir_all(&dir)?;
        let mut forked = Vec::new();
        for _ in 0..rng.below(3)? {
            forked.push(next);
            direct.push(next);
            next = next.saturating_add(1);
        }
        if leader != Leader::Listed && offset == holder {
            forked.extend_from_slice(&adoptees);
        }
        std::fs::write(dir.join("children"), kernel_text(&forked))?;
    }
    Ok(Proc {
        root,
        pid,
        idle,
        adoptees,
        direct,
    })
}

/// The seeds one sweep replays: the named four and a drawn run beyond them.
fn seeds() -> Vec<u64> {
    let mut all = SWEEP_SEEDS.to_vec();
    all.extend((0..EXTRA_SEEDS).map(|step| 0x1253_0000_0000_0000_u64.wrapping_add(step)));
    all
}

/// A reader that counts each call and reads the real file.
fn counted(reads: &mut u32) -> impl FnMut(&Path) -> io::Result<String> + '_ {
    move |path| {
        *reads = reads.saturating_add(1);
        std::fs::read_to_string(path)
    }
}

/// One step of an FNV-1a style fold, so a replayed seed compares by hash.
fn fold(trace: &mut u64, word: u64) {
    *trace = (*trace ^ word).wrapping_mul(0x0100_0000_01b3);
}

/// What one seed's leader-first run saw.
struct Run {
    /// The adoptees the sweep named.
    found: Vec<i32>,
    /// Files the sweep read.
    after: u32,
    /// Files a whole scan of the same tree reads.
    before: u32,
    /// Idle threads in the tree.
    idle: usize,
}

/// One seed's leader-first run beside a whole scan of the same tree.
fn leader_run(seed: u64) -> Result<Run, Fault> {
    let tree = build(seed, Leader::Listed)?;
    let mut after = 0_u32;
    let found = adoptees_under(
        tree.root.path(),
        tree.pid,
        SCAN_BOUND,
        &mut counted(&mut after),
    )?;
    assert_eq!(
        found, tree.adoptees,
        "seed {seed:#x}: the sweep names the orphans the fixture wrote"
    );
    let mut before = 0_u32;
    let mut scanned = read_children_with(
        tree.root.path(),
        tree.pid,
        tree.idle.saturating_add(1),
        &mut counted(&mut before),
    )?;
    scanned.sort_unstable();
    assert_eq!(
        scanned,
        tree.everyone(),
        "seed {seed:#x}: the whole scan is the model's union, so the fixture is faithful"
    );
    Ok(Run {
        found,
        after,
        before,
        idle: tree.idle,
    })
}

#[test]
/// Bug caught: a sweep that reads one file per thread. N idle threads and one
/// orphan: the sweep names the orphan and reads exactly one `children` file,
/// where the whole scan of the same tree reads N plus one.
fn sim_sweep_reads_one_children_file_whatever_the_thread_count() -> SimResult {
    let mut seen_counts = std::collections::BTreeSet::new();
    for seed in seeds() {
        let run = leader_run(seed)?;
        assert_eq!(
            run.after, 1,
            "seed {seed:#x}: one read with {} idle threads",
            run.idle
        );
        assert_eq!(
            usize::try_from(run.before)?,
            run.idle.saturating_add(1),
            "seed {seed:#x}: the whole scan reads every thread, which is the cost removed"
        );
        seen_counts.insert(run.after);
    }
    assert_eq!(
        seen_counts.len(),
        1,
        "the read count must not depend on the thread count"
    );
    Ok(())
}

#[test]
/// Bug caught: a read that depends on anything but the seed. The same seed
/// replays the same orphans, reads and thread count.
fn sim_sweep_replays_the_same_trace_for_the_same_seed() -> SimResult {
    for seed in seeds() {
        let mut traces = [0_u64; 2];
        for trace in &mut traces {
            *trace = 0xcbf2_9ce4_8422_2325;
            let run = leader_run(seed)?;
            for pid in run.found {
                fold(trace, u64::try_from(pid)?);
            }
            fold(trace, u64::from(run.after));
            fold(trace, u64::from(run.before));
            fold(trace, u64::try_from(run.idle)?);
        }
        let [first, second] = traces;
        assert_eq!(first, second, "seed {seed:#x}: the replay diverged");
    }
    Ok(())
}

#[test]
/// Bug caught: no fallback. With the leader's task entry gone, the sweep reads
/// the leader once, fails, then reads every thread, and still names the orphan.
fn sim_fallback_scans_every_thread_when_the_leader_entry_is_gone() -> SimResult {
    for seed in seeds() {
        let tree = build(seed, Leader::Gone)?;
        let mut reads = 0_u32;
        let found = adoptees_under(
            tree.root.path(),
            tree.pid,
            tree.idle.saturating_add(1),
            &mut counted(&mut reads),
        )?;
        assert_eq!(
            found,
            tree.everyone(),
            "seed {seed:#x}: the whole scan answers"
        );
        for adoptee in &tree.adoptees {
            assert!(
                found.contains(adoptee),
                "seed {seed:#x}: orphan {adoptee} missing from {found:?}"
            );
        }
        assert_eq!(
            usize::try_from(reads)?,
            tree.idle.saturating_add(1),
            "seed {seed:#x}: the leader's failed read, then one read per idle thread"
        );
    }
    Ok(())
}

#[test]
/// Bug caught: a fallback that trusts one failed read as "no children". A
/// transient fault on the leader read (here `EACCES`, once) makes the sweep
/// scan every thread, and the orphan is still named.
fn sim_a_transient_leader_fault_falls_back_and_still_finds_the_adoptee() -> SimResult {
    for seed in seeds() {
        let tree = build(seed, Leader::Listed)?;
        let mut calls = 0_u32;
        let mut flaky = |path: &Path| {
            calls = calls.saturating_add(1);
            if calls == 1 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                std::fs::read_to_string(path)
            }
        };
        let found = adoptees_under(
            tree.root.path(),
            tree.pid,
            tree.idle.saturating_add(1),
            &mut flaky,
        )?;
        assert_eq!(
            found,
            tree.everyone(),
            "seed {seed:#x}: the scan answers whole"
        );
        for adoptee in &tree.adoptees {
            assert!(
                found.contains(adoptee),
                "seed {seed:#x}: orphan {adoptee} missing"
            );
        }
        assert_eq!(
            usize::try_from(calls)?,
            tree.idle.saturating_add(2),
            "seed {seed:#x}: the failed leader read, then the whole scan"
        );
    }
    Ok(())
}

#[test]
/// Bug caught: an empty list that means "could not read". A leader whose list
/// cannot be read by either path is an error, never an empty answer the sweep
/// would take for "nothing adopted".
fn sim_an_unreadable_leader_and_scan_is_an_error_never_an_empty_list() -> SimResult {
    for seed in seeds() {
        let tree = build(seed, Leader::Unreadable)?;
        let mut reads = 0_u32;
        let answer = adoptees_under(
            tree.root.path(),
            tree.pid,
            tree.idle.saturating_add(1),
            &mut counted(&mut reads),
        );
        assert!(
            answer.is_err(),
            "seed {seed:#x}: an unreadable leader must be an error, got {answer:?}"
        );
    }
    Ok(())
}

#[test]
/// Bug caught: the thread bound refusing the sweep. Past the scan bound the
/// leader-first read still answers in one read, where the whole scan refuses; a
/// fallback past the bound refuses after at most the bound plus one reads.
fn sim_the_leader_read_is_not_held_to_the_scan_bound() -> SimResult {
    for seed in seeds() {
        let tree = build(seed, Leader::Listed)?;
        let mut reads = 0_u32;
        let found = adoptees_under(
            tree.root.path(),
            tree.pid,
            SCAN_BOUND,
            &mut counted(&mut reads),
        )?;
        assert_eq!(found, tree.adoptees, "seed {seed:#x}");
        assert_eq!(
            reads, 1,
            "seed {seed:#x}: one read at {} threads",
            tree.idle
        );
        let mut scan_reads = 0_u32;
        let scanned = read_children_with(
            tree.root.path(),
            tree.pid,
            SCAN_BOUND,
            &mut counted(&mut scan_reads),
        );
        assert_eq!(
            scanned.is_err(),
            tree.idle.saturating_add(1) > SCAN_BOUND,
            "seed {seed:#x}: the whole scan refuses exactly when threads pass the bound"
        );
        let gone = build(seed, Leader::Gone)?;
        let mut fallback_reads = 0_u32;
        let fallback = adoptees_under(
            gone.root.path(),
            gone.pid,
            SCAN_BOUND,
            &mut counted(&mut fallback_reads),
        );
        assert!(
            usize::try_from(fallback_reads)? <= SCAN_BOUND.saturating_add(1),
            "seed {seed:#x}: the fallback spent {fallback_reads} reads past the bound"
        );
        assert_eq!(
            fallback.is_err(),
            gone.idle > SCAN_BOUND,
            "seed {seed:#x}: the fallback refuses a partial list, never returns a prefix"
        );
    }
    Ok(())
}

#[test]
/// Bug caught: a missing process read as an empty list. A pid with no task
/// directory is `NotFound`, from the leader read and from the fallback alike.
fn a_process_with_no_task_directory_is_not_found() -> SimResult {
    let root = tempfile::tempdir()?;
    let mut reads = 0_u32;
    let answer = adoptees_under(root.path(), 4_242, SCAN_BOUND, &mut counted(&mut reads));
    assert_eq!(
        answer.as_ref().err().map(io::Error::kind),
        Some(io::ErrorKind::NotFound),
        "a gone process is NotFound, got {answer:?}"
    );
    Ok(())
}
