//! A peer of the same user spoils records while they are staged (#1385): it
//! unlinks a staged file, or takes the record name a staged file is about to be
//! linked to. A first hold is still taken, and nothing is left behind.

use std::error::Error;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::files::sweep_clean;
use super::roles::{Case, Owner, POLL, Stop, TestResult, shown_in, wait_unlocked};
use super::{Death, ENTRY, end_owner, judge_first_holds};
use crate::seeded_bytes::poll_within;

/// What the spoiler does to a staged file it sees.
#[derive(Clone, Copy, Debug)]
enum Spoil {
    /// Removes it, so its owner finds no file to link.
    Unlink,
    /// Creates the record name it would be linked to, so the name is taken.
    Squat,
}

/// Owners taking their first hold in one war.
const OWNERS: usize = 24;

/// The attempts of a hold the spoiler spoils: later ones are left to succeed.
const SPOILED_ATTEMPTS: u32 = 3;

/// Spoil the first attempts of every record staged in `dir` until `stop`, and
/// count the spoils that took.
fn spoil(dir: &Path, how: Spoil, stop: &AtomicBool, wins: &AtomicUsize) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".lease-staged") else {
                continue;
            };
            let attempt = stem.rsplit('-').next().and_then(|n| n.parse::<u32>().ok());
            if !matches!(attempt, Some(n) if n < SPOILED_ATTEMPTS) {
                continue;
            }
            let spoiled = match how {
                Spoil::Unlink => fs::remove_file(entry.path()).is_ok(),
                Spoil::Squat => OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(dir.join(format!("{stem}.lease")))
                    .is_ok(),
            };
            if spoiled {
                wins.fetch_add(1, Ordering::Relaxed);
            }
        }
        std::thread::yield_now();
    }
}

/// Every owner's first hold at once, against a spoiler: what each said, and
/// how many spoils took.
fn fight(
    leases: &Path,
    owners: &mut [Owner],
    how: Spoil,
) -> Result<(Vec<String>, usize), Box<dyn Error>> {
    let stop = AtomicBool::new(false);
    let wins = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let _guard = Stop(&stop);
        let spoiler = scope.spawn(|| spoil(leases, how, &stop, &wins));
        for owner in &mut *owners {
            owner.send("hold")?;
        }
        let said: Result<Vec<String>, _> = owners.iter_mut().map(Owner::hear).collect();
        stop.store(true, Ordering::Relaxed);
        if spoiler.join().is_err() {
            lgwks_std::trace::debug!("fight: returning an error to the caller");
            return Err("the spoiler panicked".into());
        }
        Ok((said?, wins.load(Ordering::Relaxed)))
    })
}

/// One war: what is wrong with the ledger after `how`, as lines.
fn one_war(how: Spoil) -> Result<Vec<String>, Box<dyn Error>> {
    let case = Case::new(&format!("war-{how:?}"))?;
    let leases = case.leases();
    let mut owners = Vec::new();
    for n in 0..OWNERS {
        owners.push(Owner::start(
            &case,
            ENTRY,
            &format!("war{n}"),
            (&leases, None),
        )?);
    }
    let (said, wins) = fight(&leases, &mut owners, how)?;
    let mut problems = Vec::new();
    for (owner, said) in owners.iter_mut().zip(&said) {
        problems.extend(owner.took(said));
    }
    // A spoil lands only when the scheduler gives the spoiler the window, so
    // the count is reported, never required: what is judged is that no
    // owner was refused and nothing was left, however many spoils took.
    lgwks_std::trace::debug!(wins, ?how, "spoils that took");
    // What a spoiled attempt left is unlocked, and the next sweep takes it.
    sweep_clean(&case, "war-sweep", &leases)?;
    problems.extend(judge_first_holds(&case, &owners)?);
    for owner in &mut owners {
        problems.extend(end_owner(owner, Death::Quit)?);
    }
    if !wait_unlocked(&leases)? {
        problems.push(format!(
            "{how:?}: a record stayed locked after its owner quit"
        ));
    }
    // Every owner's hold was released by its lifeline: a mark each, no more.
    let marks = case.marks();
    let mut want: Vec<String> = (0..OWNERS).map(|n| format!("war{n}-0")).collect();
    want.sort();
    let released = poll_within(POLL >> 4, || Ok((shown_in(&marks)? == want).then_some(())))?;
    if released.is_none() {
        problems.push(format!(
            "{how:?}: the releases made {:?}, not {want:?}",
            shown_in(&marks)?
        ));
    }
    sweep_clean(&case, "war-last", &leases)?;
    let left = shown_in(&leases)?;
    if !left.is_empty() {
        problems.push(format!("{how:?}: the ledger kept {left:?} after a sweep"));
    }
    Ok(problems)
}

#[test]
fn sim_ledger_staged_a_peer_spoiling_staged_records_never_refuses_a_hold() -> TestResult {
    // A same-user peer unlinks every early staged file, or squats every early
    // record name: each owner moves to its next name, is never refused, and
    // the ledger holds only the owners' whole records once a sweep has run.
    let mut problems = Vec::new();
    for how in [Spoil::Unlink, Spoil::Squat] {
        problems.extend(one_war(how)?);
    }
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}
