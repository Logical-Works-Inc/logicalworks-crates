#![cfg(test)]
//! Seeded sims for the temp scope's judges, each checked against a reference
//! model written from the rule, never from the code (INV-BOT-TEMP-1).
//!
//! Bugs each fool is for: fat-finger, a name one byte off `xcrun_db-XXXXXXXX`
//! is swept; clock-fool, a file stamped in the future, or one tick short of
//! idle, is swept; double-clicker, a second claim inside one interval sweeps;
//! saboteur, a root with no owner file, a file named like a root, or a root
//! whose owner is still locked is removed; wrong-order, children dropped in
//! any order leave the root behind, or remove it while one still lives.

use super::{
    ABANDONED_AFTER, CHECK_EVERY, OWNER, ROOT, ROOT_PREFIX, ROOTS_CLAIM, SWEEP_EVERY, Scanning,
    Scratch, abandoned, budget_left, claim, elapsed_enough, open_root, sweep_abandoned_by,
    sweep_dead_roots, sweeps_roots,
};
use crate::durable::locked::LockedFile;
use lgwks_std::seeded::Seeded;
use std::error::Error;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// What a sim reports when a precondition did not hold.
type SimResult = Result<(), Box<dyn Error>>;

/// The model: `xcrun_db-` and exactly eight ASCII letters or digits.
fn shaped(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("xcrun_db-") else {
        return false;
    };
    rest.len() == 8 && rest.chars().all(|letter| letter.is_ascii_alphanumeric())
}

/// Bytes a drawn suffix is built from: letters, digits and near misses.
const ALPHABET: [&str; 10] = ["a", "Z", "0", "9", "-", "_", ".", "é", "/", " "];
/// Prefixes a drawn name starts with: the real one and its neighbours.
const PREFIXES: [&str; 4] = ["xcrun_db-", "xcrun_db", "Xcrun_db-", "xcrun_db--"];

#[test]
fn sim_scratch_abandoned_matches_the_model() -> SimResult {
    let base = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    for seed in 0..4_000_u64 {
        let mut draw = Seeded::from_seed(seed);
        let len = draw.below(12)?;
        let mut name = String::from(*PREFIXES.get(draw.index(PREFIXES.len())?).ok_or("prefix")?);
        for _ in 0..len {
            name.push_str(ALPHABET.get(draw.index(ALPHABET.len())?).ok_or("letter")?);
        }
        let regular = draw.below(5)? != 0;
        // Ages around the bound, and some in the future.
        let age = draw.below(40)?;
        let ahead = draw.below(4)? == 0;
        let modified = if ahead {
            base.checked_add(Duration::from_secs(age))
        } else {
            base.checked_sub(Duration::from_secs(age))
        }
        .ok_or("a drawn instant overflows")?;
        let idle = !ahead && Duration::from_secs(age) >= ABANDONED_AFTER;
        let want = shaped(&name) && regular && idle;
        assert_eq!(
            abandoned(&name, regular, modified, base),
            want,
            "seed {seed}: {name:?} regular={regular} age={age} ahead={ahead}"
        );
    }
    Ok(())
}

#[test]
fn sim_scratch_sweep_interval_matches_the_model() -> SimResult {
    let every = u64::try_from(SWEEP_EVERY.as_millis())?;
    for seed in 0..4_000_u64 {
        let mut draw = Seeded::from_seed(seed);
        let last = draw.below(3)?.saturating_mul(draw.below(100_000)?);
        let at = last.saturating_add(draw.below(every.saturating_mul(2))?);
        let want = last == 0 || at.saturating_sub(last) >= every;
        assert_eq!(
            elapsed_enough(last, at),
            want,
            "seed {seed}: last={last} at={at}"
        );
    }
    assert!(
        !elapsed_enough(1, every),
        "one millisecond short is not due"
    );
    assert!(
        elapsed_enough(1, every.saturating_add(1)),
        "the full interval is due"
    );
    Ok(())
}

/// The open root's path and live count, read under its lock.
fn open_root_state() -> Option<(std::path::PathBuf, usize)> {
    ROOT.hold()
        .as_ref()
        .map(|root| (root.path.clone(), root.live))
}

#[test]
fn sim_scratch_root_lives_exactly_while_a_child_does() -> SimResult {
    // The model: a count of live children. The root exists exactly while it is
    // above zero, every live child's directory exists under it, and a caller
    // that owns its temp gets nothing and moves nothing.
    for seed in 0..64_u64 {
        let mut draw = Seeded::from_seed(seed);
        let mut live: Vec<Scratch> = Vec::new();
        let mut roots_seen: Vec<std::path::PathBuf> = Vec::new();
        for _ in 0..=draw.below(24)? {
            match draw.below(4)? {
                0 | 1 => {
                    let scratch = Scratch::for_spawn(false)?.ok_or("a child gets a dir")?;
                    live.push(scratch);
                }
                2 if !live.is_empty() => {
                    // Any child, not the newest: the drawn one moves to the end
                    // and the truncate runs its drop.
                    let at = draw.index(live.len())?;
                    let last = live.len().saturating_sub(1);
                    live.swap(at, last);
                    live.truncate(last);
                }
                _ => {
                    assert!(
                        Scratch::for_spawn(true)?.is_none(),
                        "seed {seed}: the caller's own temp gets nothing"
                    );
                }
            }
            match open_root_state() {
                Some((root, count)) => {
                    assert_eq!(count, live.len(), "seed {seed}: the live count");
                    assert!(
                        root.join(OWNER).exists(),
                        "seed {seed}: an open root holds its owner"
                    );
                    for child in &live {
                        assert!(
                            child.dir.starts_with(&root) && child.dir.is_dir(),
                            "seed {seed}: a live child's dir is under the open root"
                        );
                    }
                    if !roots_seen.contains(&root) {
                        roots_seen.push(root);
                    }
                }
                None => assert!(live.is_empty(), "seed {seed}: no root while a child lives"),
            }
            for root in &roots_seen {
                let open = open_root_state().is_some_and(|(path, _)| &path == root);
                assert_eq!(
                    root.exists(),
                    open,
                    "seed {seed}: only the open root exists"
                );
            }
        }
        live.clear();
        assert!(
            open_root_state().is_none(),
            "seed {seed}: the last drop closes the root"
        );
        for root in &roots_seen {
            assert!(!root.exists(), "seed {seed}: no root outlives its children");
        }
    }
    Ok(())
}

/// #1130 meets the per-child root: a process reopens its root for each child,
/// so the dead-root sweep runs when this process is due and, for the shared
/// Darwin dir, only on the machine's claim. Model: a private parent sweeps
/// exactly when due and never gets a stamp, which would itself be residue.
#[test]
fn sim_scratch_root_sweep_claims_only_the_shared_dir() -> SimResult {
    let (parent, _owner) = open_root(&std::env::temp_dir())?;
    let base = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    for seed in 0..256_u64 {
        let mut draw = Seeded::from_seed(seed);
        let due = draw.below(2)? == 0;
        let now = base
            .checked_add(Duration::from_millis(draw.below(1_000_000)?))
            .ok_or("a drawn instant overflows")?;
        assert_eq!(
            sweeps_roots(&parent, due, now).is_some(),
            due,
            "seed {seed}: a private parent sweeps exactly when due"
        );
        assert!(
            !parent.join(ROOTS_CLAIM).exists(),
            "seed {seed}: a private parent gets no stamp"
        );
    }
    fs::remove_dir_all(&parent)?;
    Ok(())
}

/// #1130: every process scanned the shared Darwin temp dir (30,145 entries on
/// the build Mac) at its first spawn and each interval, and logical_ci's lanes
/// ran seven times slower. The claim lets one process per machine scan it per
/// interval. Model: a claim wins when the stamp is new, or the last win is a
/// full interval behind, or more than one interval ahead (a stepped clock),
/// and never while another process holds the stamp's lock.
#[test]
fn sim_scratch_machine_claim_matches_the_model() -> SimResult {
    let (parent, _owner) = open_root(&std::env::temp_dir())?;
    let stamp = parent.join(".lgwks-sweep-sim");
    let base = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    let every = u64::try_from(SWEEP_EVERY.as_millis())?;
    let mut last_win: Option<SystemTime> = None;
    let mut now = base;
    for seed in 0..2_000_u64 {
        let mut draw = Seeded::from_seed(seed);
        // Steps around the interval, and some clock steps backwards.
        let step = Duration::from_millis(draw.below(every.saturating_mul(2))?);
        now = if draw.below(10)? == 0 {
            now.checked_sub(step.saturating_mul(3))
        } else {
            now.checked_add(step)
        }
        .ok_or("a drawn instant overflows")?;
        // A contended draw needs a stamp to lock, so the first win comes first.
        // The holder's lock lasts to the end of this iteration.
        let contended = last_win.is_some() && draw.below(6)? == 0;
        let _holder = if contended {
            let other = File::open(&stamp)?;
            other.lock()?;
            Some(other)
        } else {
            None
        };
        let due = match last_win {
            None => true,
            Some(last) => match now.duration_since(last) {
                Ok(age) => age >= SWEEP_EVERY,
                Err(ahead) => ahead.duration() > SWEEP_EVERY,
            },
        };
        let want = due && !contended;
        assert_eq!(
            claim(&stamp, now).is_some(),
            want,
            "seed {seed}: due={due} contended={contended}"
        );
        if want {
            last_win = Some(now);
        }
        if last_win.is_none() {
            return Err("the first claim of a new stamp must win".into());
        }
    }
    fs::remove_dir_all(&parent)?;
    Ok(())
}

#[test]
fn sim_scratch_dead_roots_match_the_model() -> SimResult {
    // The parent is itself a held root, so no concurrent sweep removes it.
    let (parent, _parent_owner) = open_root(&std::env::temp_dir())?;
    let (keep, _mine) = open_root(&parent)?;
    assert!(
        keep.starts_with(&parent) && keep.join(OWNER).exists(),
        "a root holds its owner file"
    );
    // The sweep's instant: fixed, so the sim reads no clock. A dead owner file
    // is stamped far before it; a young one (an owner still opening its root)
    // one second before, inside the idle bound.
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the sweep instant overflows")?;
    let old = now
        .checked_sub(ABANDONED_AFTER.saturating_mul(6))
        .ok_or("the old instant underflows")?;
    let young = now
        .checked_sub(Duration::from_secs(1))
        .ok_or("the young instant underflows")?;
    for seed in 0..64_u64 {
        // 0: dead root, 1: live root, 2: root with no owner file, 3: a file
        // named like a root, 4: a directory whose name is not a root's, 5: a
        // root whose owner made it a moment ago and has not locked it yet.
        let kind = Seeded::from_seed(seed).below(6)?;
        let name = if kind == 4 {
            format!("other-{seed}")
        } else {
            format!("{ROOT_PREFIX}sim-{seed}")
        };
        let path = parent.join(&name);
        let mut held = None;
        if kind == 3 {
            fs::write(&path, b"x")?;
        } else {
            fs::create_dir_all(path.join("child"))?;
            if kind != 2 {
                let owner = File::create(path.join(OWNER))?;
                owner.set_modified(if kind == 5 { young } else { old })?;
                if kind == 1 {
                    owner.lock()?;
                    held = Some(owner);
                }
            }
        }
        let removed = sweep_dead_roots(&parent, &keep, now, &mut || true);
        let want_gone = kind == 0;
        assert_eq!(
            removed,
            usize::from(want_gone),
            "seed {seed} kind {kind}: removed count"
        );
        assert_eq!(!path.exists(), want_gone, "seed {seed} kind {kind}: {name}");
        assert!(keep.exists(), "seed {seed}: this process's own root stays");
        drop(held);
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else if path.exists() {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir_all(&parent)?;
    Ok(())
}

#[test]
fn sim_scratch_a_root_removed_from_outside_is_replaced() -> SimResult {
    // The saboteur: a temp cleaner removes the open root while two children
    // live. The next child gets a fresh root, the two old drops count against
    // no root, and the fresh root lives exactly as long as its own child.
    let mut old = vec![
        Scratch::for_spawn(false)?.ok_or("a child gets a dir")?,
        Scratch::for_spawn(false)?.ok_or("a child gets a dir")?,
    ];
    let (gone, count) = open_root_state().ok_or("two children hold a root")?;
    assert_eq!(count, 2, "two children are counted");
    fs::remove_dir_all(&gone)?;
    let mut third = Some(Scratch::for_spawn(false)?.ok_or("a removed root is replaced")?);
    let dir = third
        .as_ref()
        .map(|child| child.dir.clone())
        .ok_or("the third child")?;
    let (fresh, count) = open_root_state().ok_or("the third child holds a root")?;
    assert!(
        fresh != gone && dir.starts_with(&fresh) && dir.is_dir(),
        "a fresh root"
    );
    assert_eq!(count, 1, "the fresh root counts only its own child");
    old.clear();
    assert_eq!(
        open_root_state(),
        Some((fresh.clone(), 1)),
        "old children's drops leave the fresh root open"
    );
    assert!(dir.is_dir(), "the live child's dir stays");
    third = None;
    assert!(
        third.is_none() && open_root_state().is_none(),
        "the last drop closes the root"
    );
    assert!(!fresh.exists(), "no root outlives its children");
    Ok(())
}

/// Names a temp dir fills with that no abandoned-writer sweep may stat: the
/// shapes #1215 found leaked on the build Mac, numbered. The oracle counts
/// stats, so it holds at any count; 200,000 was measured once (ADR 0108), and
/// 20,000 keeps this sim inside the mutation gate's budget.
const FILLER: usize = 20_000;
/// A shaped file's names are drawn from these suffix letters.
const SUFFIX: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// A fresh held root to sweep, so no concurrent sweep removes it.
fn held_dir() -> std::io::Result<(std::path::PathBuf, LockedFile)> {
    open_root(&std::env::temp_dir())
}

/// Make a regular file `name` in `dir`, last written at `at`.
fn touch(dir: &Path, name: &str, at: SystemTime) -> SimResult {
    File::create(dir.join(name))?.set_modified(at)?;
    Ok(())
}

/// #1215, measured 2026-12-05: a Darwin temp dir of 147,035 leaked entries hung
/// a supervisor for minutes, because the sweep stat'd every entry before it
/// read the name. Model: a stat per `xcrun_db-` + 8 name and none for any
/// other; the idle regular ones go, a young one, a directory and every near
/// miss stay.
#[test]
fn sim_scratch_sweep_stats_only_shaped_names() -> SimResult {
    let (dir, _owner) = held_dir()?;
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    let old = now
        .checked_sub(ABANDONED_AFTER.saturating_mul(6))
        .ok_or("the old instant underflows")?;
    for n in 0..FILLER {
        let name = match n % 4 {
            0 => format!(".tmp{n:06}"),
            1 => format!("{n}-director-x"),
            2 => format!("{n}-state-y"),
            _ => format!("xcrun_db-{n:09}"),
        };
        touch(&dir, &name, old)?;
    }
    let mut draw = Seeded::from_seed(1_215);
    let (mut shaped_names, mut want_gone) = (0_usize, Vec::new());
    for n in 0..256_usize {
        let mut name = String::from("xcrun_db-");
        for _ in 0..8 {
            let at = draw.index(SUFFIX.len())?;
            name.push(char::from(*SUFFIX.get(at).ok_or("suffix letter")?));
        }
        if dir.join(&name).exists() {
            continue;
        }
        shaped_names = shaped_names.saturating_add(1);
        match n % 3 {
            0 => fs::create_dir(dir.join(&name))?,
            1 => touch(&dir, &name, now)?,
            _ => {
                touch(&dir, &name, old)?;
                want_gone.push(name);
            }
        }
    }
    let mut stats = 0_usize;
    let removed = sweep_abandoned_by(
        &dir,
        now,
        &mut |path| {
            stats = stats.saturating_add(1);
            path.symlink_metadata()
        },
        &mut || true,
    );
    let left: Vec<&String> = want_gone
        .iter()
        .filter(|name| dir.join(name).exists())
        .collect();
    let filler = [
        ".tmp000000",
        "1-director-x",
        "2-state-y",
        "xcrun_db-000000003",
    ];
    let filler_left = filler.iter().all(|name| dir.join(name).exists());
    // The dir goes before the verdict, so a failing run leaves no residue.
    fs::remove_dir_all(&dir)?;
    assert_eq!(
        stats, shaped_names,
        "one stat per shaped name, none for filler"
    );
    assert_eq!(
        removed,
        want_gone.len(),
        "exactly the idle regular files go"
    );
    assert!(
        left.is_empty(),
        "every idle shaped file is swept: {left:?} stay"
    );
    assert!(filler_left, "filler and near misses stay");
    Ok(())
}

/// A spent budget stops the scan at its next check: with `k` checks granted, a
/// dir of shaped idle files loses exactly `min(total, k * CHECK_EVERY)`.
#[test]
fn sim_scratch_a_spent_budget_stops_the_scan() -> SimResult {
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    let old = now
        .checked_sub(ABANDONED_AFTER.saturating_mul(6))
        .ok_or("the old instant underflows")?;
    let total = CHECK_EVERY.saturating_mul(3).saturating_add(5);
    for granted in 0..=4_usize {
        let (dir, owner) = held_dir()?;
        // Only shaped files remain, so every entry seen is one the model counts.
        drop(owner);
        fs::remove_file(dir.join(OWNER))?;
        for n in 0..total {
            touch(&dir, &format!("xcrun_db-{n:08}"), old)?;
        }
        let mut checks = 0_usize;
        let removed =
            sweep_abandoned_by(&dir, now, &mut |path| path.symlink_metadata(), &mut || {
                checks = checks.saturating_add(1);
                checks <= granted
            });
        fs::remove_dir_all(&dir)?;
        assert_eq!(
            removed,
            total.min(granted.saturating_mul(CHECK_EVERY)),
            "{granted} checks granted"
        );
    }
    Ok(())
}

/// The budget's edge: time left while less than the budget is spent, none once
/// all of it is, judged on drawn durations, never a clock.
#[test]
fn sim_scratch_the_budget_ends_at_its_deadline() -> SimResult {
    for seed in 0..512_u64 {
        let mut draw = Seeded::from_seed(seed);
        let budget = Duration::from_millis(draw.below(1_000)?);
        let spent = Duration::from_millis(draw.below(1_000)?);
        assert_eq!(budget_left(spent, budget), spent < budget, "seed {seed}");
    }
    let budget = Duration::from_millis(100);
    assert!(!budget_left(budget, budget), "none once all of it is spent");
    assert!(
        budget_left(budget.saturating_sub(Duration::from_nanos(1)), budget),
        "a nanosecond short still has budget"
    );
    Ok(())
}

/// #1215: eight threads scanned at once, and a scan longer than the interval
/// was joined by the next machine-wide. Model: one scan per process while the
/// first runs, and a held stamp refuses a due claim until it drops.
#[test]
fn sim_scratch_one_scan_at_a_time() -> SimResult {
    let first = Scanning::begin().ok_or("the first scan begins")?;
    assert!(
        Scanning::begin().is_none(),
        "a second scan waits for the first"
    );
    drop(first);
    assert!(
        Scanning::begin().is_some(),
        "a finished scan frees the next"
    );
    let (parent, _owner) = held_dir()?;
    let stamp = parent.join(".lgwks-sweep-sim");
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .ok_or("the base instant overflows")?;
    let later = now
        .checked_add(SWEEP_EVERY.saturating_mul(3))
        .ok_or("the later instant overflows")?;
    let held = claim(&stamp, now).ok_or("a fresh stamp is won")?;
    assert!(
        claim(&stamp, later).is_none(),
        "a held stamp refuses a due claim"
    );
    drop(held);
    assert!(
        claim(&stamp, later).is_some(),
        "a dropped stamp is won when due"
    );
    fs::remove_dir_all(&parent)?;
    Ok(())
}

/// Source: the third Opus risk review of #1252: no test drove the running
/// sweep on a pool that refused it. ADR 0120: a sweep that did not finish is
/// shed, never fatal. Requirement: a refused sweep is still owed, and the next
/// poll on a pool that runs it pays it.
#[test]
fn a_refused_running_sweep_is_still_owed_and_the_next_poll_pays_it() {
    use lgwks_std::task::{BlockingPool, PoolShutdown, block_on};
    use std::sync::atomic::Ordering;
    let closed = BlockingPool::new();
    assert!(matches!(
        closed.shutdown(Duration::from_secs(5)),
        PoolShutdown::Drained { .. }
    ));
    // A stamp of zero is a process that has never swept, so its sweep is owed.
    assert_eq!(
        super::LAST_SWEEP.load(Ordering::Acquire),
        0,
        "a fresh process has never swept"
    );
    block_on(super::sweep_while_running(&closed));
    assert_eq!(
        super::LAST_SWEEP.load(Ordering::Acquire),
        0,
        "a sweep the pool refused stamped nothing, so it is still owed"
    );
    block_on(super::sweep_while_running(&BlockingPool::new()));
    assert_ne!(
        super::LAST_SWEEP.load(Ordering::Acquire),
        0,
        "the next poll ran the owed sweep and stamped it"
    );
}
