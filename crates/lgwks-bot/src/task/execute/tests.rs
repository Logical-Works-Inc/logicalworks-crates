//! Unit tests for a host's run admission: the storeless refusal and the grant cover.

use crate::cap::Cap;
use crate::effect::RunId;
use crate::gate::GrantSet;
use crate::task::{Host, name::TaskName};

/// What this module's tests report.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A storeless host for `acme` holding `grants`.
fn host(grants: GrantSet) -> Result<Host, Box<dyn std::error::Error>> {
    Ok(Host::builder("acme")?.grants(grants).build()?)
}

/// A storeless host refuses a resume, since it has nothing to replay, and
/// lets a fresh run through whether or not it minted an identity.
#[test]
fn execute_a_storeless_host_refuses_only_a_resume() -> TestResult {
    let host = host(GrantSet::empty())?;
    let run = RunId::from_hex(&format!("1{}", "0".repeat(31)))?;
    assert!(
        host.storeless(Some(run), Some(run)).is_some(),
        "a resume with no store is refused"
    );
    assert!(
        host.storeless(None, None).is_none(),
        "a fresh run with no store and no identity proceeds"
    );
    assert!(
        host.storeless(None, Some(run)).is_none(),
        "a fresh run with no store proceeds"
    );
    Ok(())
}

/// The host's grants and the run's repair delta cover a need together;
/// either alone covers what it grants, and a need neither grants is short.
#[test]
fn execute_grants_and_the_repair_delta_cover_together() -> TestResult {
    let host = host(GrantSet::empty().grant(Cap::net()))?;
    let task = TaskName::new("probe")?;
    let empty = GrantSet::empty();
    let fs = GrantSet::empty().grant(Cap::fs());
    assert!(
        host.shortfall(&[Cap::net()], &task, &empty).is_none(),
        "the host's own grant covers its need"
    );
    assert!(
        host.shortfall(&[Cap::fs()], &task, &fs).is_none(),
        "the repair delta covers its need"
    );
    assert!(
        host.shortfall(&[Cap::net(), Cap::fs()], &task, &fs)
            .is_none(),
        "the two together cover both needs"
    );
    assert!(
        host.shortfall(&[Cap::fs()], &task, &empty).is_some(),
        "a need neither grants is short"
    );
    Ok(())
}

/// #1270: a refused mint is no identity, so `storeless` refuses the run with
/// its reason; the refusal is logged where it happens, never dropped.
#[cfg(feature = "ephemeral")]
#[test]
fn the_run_store_refusal_still_names_no_identity() -> TestResult {
    let run = RunId::from_hex(&format!("2{}", "0".repeat(31)))?;
    assert_eq!(super::minted(Err(crate::effect::MintError::Zero)), None);
    assert_eq!(super::minted(Ok(run)), Some(run));
    let store_kept = host(GrantSet::empty())?;
    assert!(
        store_kept.storeless(None, Some(run)).is_none(),
        "a minted identity lets a fresh run through"
    );
    Ok(())
}
