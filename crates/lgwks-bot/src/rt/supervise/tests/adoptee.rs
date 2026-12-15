//! The drain's reap of adopted children on Linux: a pid another waiter
//! reaped is settled at once, a pid still held is reaped, and the cleanup
//! grace outlasts the drain's own longest wait.

use super::block_on;

/// An adoptee another waiter reaped first is settled on the first pass,
/// not waited on for the whole death bound.
///
/// The other waiter is the test's own `wait`, standing in for a second
/// drain's sweep: after it, `waitpid` on the pid answers `ECHILD`, which is
/// what held a drain for 400 passes and had shutdown abort it.
#[test]
fn an_adoptee_another_waiter_reaped_is_settled_on_the_first_pass()
-> Result<(), Box<dyn std::error::Error>> {
    let mut child = std::process::Command::new("sleep").arg("30").spawn()?;
    let pid = i32::try_from(child.id())?;
    child.kill()?;
    let status = child.wait()?;
    assert!(
        !status.success(),
        "the killed child is reaped as killed: {status:?}"
    );

    let settled = block_on(super::super::start::reap_adopted(vec![pid]));

    assert!(
        settled.unreaped.is_empty(),
        "a pid this process no longer holds is not owed a reap: {:?}",
        settled.unreaped
    );
    assert_eq!(
        settled.passes, 1,
        "it is settled by the pass that finds it gone, not by the bound"
    );
    Ok(())
}

/// The control: an adoptee still this process's child is reaped here, so
/// settling a pid nobody holds did not stop the reap of one somebody does.
#[test]
fn a_killed_adoptee_still_held_is_reaped_by_the_drain() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = std::process::Command::new("sleep").arg("30").spawn()?;
    let pid = i32::try_from(child.id())?;
    child.kill()?;

    let settled = block_on(super::super::start::reap_adopted(vec![pid]));

    assert!(
        settled.unreaped.is_empty(),
        "a killed child dies inside the bound and is reaped: {:?}",
        settled.unreaped
    );
    assert!(
        lgwks_std::process::adopted_descendants(&[pid])?.is_empty(),
        "the reap collected the zombie, so the pid is no longer this process's child"
    );
    Ok(())
}

/// A quiet window outlasts the longest wait one drain makes on its own
/// bounds, so a drain still inside a bound it was given is never aborted as
/// stalled (INV-BOT-156).
#[test]
fn the_cleanup_grace_outlasts_a_drains_own_longest_wait() {
    let reap = super::super::start::ADOPTION_REAP_INTERVAL
        .saturating_mul(super::super::start::ADOPTION_REAP_PASSES);
    let sweep = super::super::start::ADOPTION_REAP_INTERVAL
        .saturating_mul(super::super::start::SWEEP_CONFIRM_PASSES);
    assert!(
        super::super::PROCESS_CLEANUP_GRACE > reap.saturating_add(sweep),
        "grace {:?} must outlast the adoption reap {reap:?} plus the sweep {sweep:?}",
        super::super::PROCESS_CLEANUP_GRACE
    );
}
