//! The refusal and vacancy sweeps: seeded ids that name no group, stated
//! against the probe, the kill and the exit observation.

use std::error::Error;
use std::io::ErrorKind;

use lgwks_std::process::{
    child_has_exited_without_reaping, kill_process_group, process_group_exists,
};

use crate::rng::Rng;
use crate::seeded_sweep::SWEEP_SEEDS;

use super::{TestResult, VACANT_FLOOR, is_esrch};

/// Seeded ids each refusal and vacancy sweep draws, beside its fixed edges.
const DRAWN_IDS: usize = 256;

/// A seeded id in `i32::MIN..=0`, the ids that name no group.
fn non_positive(rng: &mut Rng) -> Result<i32, Box<dyn Error>> {
    let magnitude = i32::try_from(rng.below(usize::try_from(i32::MAX)?))?;
    Ok(0_i32.saturating_sub(magnitude))
}

/// The non-positive ids every refusal sweep states its property at: the
/// fixed edges, then [`DRAWN_IDS`] drawn from `seed`.
fn refused_ids(seed: u64) -> Result<Vec<i32>, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let mut ids = vec![0, -1, i32::MIN, i32::MIN.saturating_add(1)];
    for _ in 0..DRAWN_IDS {
        ids.push(non_positive(&mut rng)?);
    }
    Ok(ids)
}

/// The vacant ids every vacancy sweep states its property at: the floor, the
/// ceiling, then [`DRAWN_IDS`] drawn from `seed` between them.
fn vacant_ids(seed: u64) -> Result<Vec<i32>, Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let span = usize::try_from(i32::MAX.saturating_sub(VACANT_FLOOR))?;
    let mut ids = vec![VACANT_FLOOR, i32::MAX];
    for _ in 0..DRAWN_IDS {
        ids.push(VACANT_FLOOR.saturating_add(i32::try_from(rng.below(span))?));
    }
    Ok(ids)
}

#[test]
/// `0` and negative ids name the caller or a process, so the probe refuses them
/// as `InvalidInput` instead of probing something else.
fn every_non_positive_id_is_refused_by_the_probe() -> TestResult {
    for seed in SWEEP_SEEDS {
        for id in refused_ids(seed)? {
            assert_eq!(
                process_group_exists(id).map_err(|error| error.kind()),
                Err(ErrorKind::InvalidInput),
                "seed {seed:#x}: id {id} names the caller or a process, never a group"
            );
        }
    }
    Ok(())
}

#[test]
/// The kill refuses the same ids before any signal leaves the process.
fn every_non_positive_id_is_refused_by_the_kill() -> TestResult {
    // A regression here would signal this test's own group; nextest runs each
    // test in its own group, so the damage stays inside the failing test.
    for seed in SWEEP_SEEDS {
        for id in refused_ids(seed)? {
            assert_eq!(
                kill_process_group(id).map_err(|error| error.kind()),
                Err(ErrorKind::InvalidInput),
                "seed {seed:#x}: id {id} must be refused before any signal is sent"
            );
        }
    }
    Ok(())
}

#[test]
/// The exit observation refuses non-positive pids as `InvalidInput`.
fn every_non_positive_pid_is_refused_by_the_exit_observation() -> TestResult {
    for seed in SWEEP_SEEDS {
        for pid in refused_ids(seed)? {
            assert_eq!(
                child_has_exited_without_reaping(pid).map_err(|error| error.kind()),
                Err(ErrorKind::InvalidInput),
                "seed {seed:#x}: pid {pid} names no child"
            );
        }
    }
    Ok(())
}

#[test]
/// An id above every supported pid ceiling is absent, not an error: the
/// cleanup confirmation must read a vacant id as "nothing left".
fn ids_beyond_every_pid_ceiling_name_no_group() -> TestResult {
    for seed in SWEEP_SEEDS {
        for id in vacant_ids(seed)? {
            assert!(
                !process_group_exists(id)?,
                "seed {seed:#x}: id {id} is above every pid ceiling, so no group can hold it"
            );
        }
    }
    Ok(())
}

#[test]
/// A kill of a vacant group surfaces `ESRCH` rather than a fabricated success.
fn killing_a_vacant_group_reports_esrch_not_success() -> TestResult {
    for seed in SWEEP_SEEDS {
        for id in vacant_ids(seed)? {
            let killed = kill_process_group(id);
            assert!(
                killed.as_ref().is_err_and(is_esrch),
                "seed {seed:#x}: killing vacant group {id} must say ESRCH, got {killed:?}"
            );
        }
    }
    Ok(())
}

#[test]
/// A pid that is not a child is an error, never an observed exit a caller
/// could use to skip a reap.
fn observing_a_vacant_pid_is_an_error_not_an_exit() -> TestResult {
    for seed in SWEEP_SEEDS {
        for pid in vacant_ids(seed)? {
            assert!(
                child_has_exited_without_reaping(pid).is_err(),
                "seed {seed:#x}: pid {pid} is not a child, so no exit can be observed"
            );
        }
    }
    Ok(())
}
