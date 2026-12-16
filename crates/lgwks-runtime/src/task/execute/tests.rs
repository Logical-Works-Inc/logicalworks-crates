//! Unit tests for a host's run admission: the storeless refusal, the grant cover,
//! and the admission wait read on the host's own clock (#1270).

use std::error::Error;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::cap::Cap;
use crate::clock::Clock;
use crate::effect::RunId;
use crate::gate::GrantSet;
use crate::rt::sync::OwnedSemaphorePermit;
use crate::script::{FlowError, Scope};
use crate::sim_stream::{RECEIPT_START, Stream, fold};
use crate::task::{Disposition, Host, name::TaskName, task};

/// What this module's tests report.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The seeds every family replays.
const SEEDS: [u64; 4] = [
    0x1270_0000_0000_0001,
    0x1270_0000_0000_0002,
    0x1270_FFFF_0000_0003,
    0xC10C_1270_0000_0004,
];

/// The longest default deadline a seed draws, in milliseconds: one advance per
/// millisecond at worst, so a trace is at most this many steps.
const MAX_DEADLINE_MS: usize = 4_000;

/// A host for `tenant` on `clock` with one permit, and that permit already
/// held, so the next run queues for admission.
fn saturated(
    tenant: &str,
    clock: &Clock,
    deadline: Duration,
) -> Result<(Host, OwnedSemaphorePermit), Box<dyn Error>> {
    let host = Host::builder(tenant)?
        .clock(clock.clone())
        .max_concurrent_tasks(NonZeroUsize::MIN)
        .default_deadline(deadline)
        .build()?;
    let held = Arc::clone(&host.inner.admission).try_acquire_owned()?;
    Ok((host, held))
}

/// One poll with a waker that wakes nothing: the clock's advance is the only
/// thing that may make a queued run ready, and the test polls after it.
fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// The millisecond count a draw below `bound` names.
fn millis(stream: &mut Stream, bound: usize) -> Result<u64, Box<dyn Error>> {
    Ok(u64::try_from(stream.below(bound)?)?)
}

/// A run that queues for a permit on a virtual clock waits on that clock: no
/// real timer decides it, and its report's elapsed time is the clock's own
/// reading. On a wall read the run is parked on the engine's timer, the clock
/// has no waiter, and the advance below moves nothing.
#[test]
fn admission_time_reads_the_host_clock() -> TestResult {
    crate::rt::runtime::block_on(async {
        let deadline = Duration::from_secs(10);
        let clock = Clock::virtual_at(Duration::from_secs(7));
        let (host, _held) = saturated("acme", &clock, deadline)?;
        let probe = task("probe", |_scope: Scope, ()| async {
            Ok::<(), FlowError>(())
        })?;
        let mut run = pin!(host.run(&probe, ()));
        assert!(poll_once(run.as_mut()).is_pending(), "no permit is free");
        assert!(
            clock.has_waiters(),
            "the admission wait is parked on the host clock"
        );
        clock.advance(deadline.saturating_sub(Duration::from_millis(1)))?;
        assert!(
            poll_once(run.as_mut()).is_pending(),
            "one millisecond of the deadline is still left"
        );
        clock.advance(Duration::from_millis(1))?;
        let Poll::Ready(report) = poll_once(run.as_mut()) else {
            return Err("the advance to the deadline left the run queued".into());
        };
        assert_eq!(report.disposition(), Disposition::DeadlineExceeded);
        assert_eq!(report.elapsed(), deadline, "elapsed is the driven counter");
        Ok(())
    })
}

/// One queued run's life, from what `seed` drew to what the host reported,
/// folded into a receipt. The oracle is the draws themselves: the run is
/// queued exactly until the advances sum to the deadline.
fn expiry_trace(seed: u64) -> Result<u64, Box<dyn Error>> {
    crate::rt::runtime::block_on(async {
        let mut stream = Stream::new(seed);
        let origin = Duration::from_millis(millis(&mut stream, 100_000)?);
        let deadline_ms = millis(&mut stream, MAX_DEADLINE_MS)?.saturating_add(1);
        let deadline = Duration::from_millis(deadline_ms);
        let clock = Clock::virtual_at(origin);
        let (host, _held) = saturated("acme", &clock, deadline)?;
        let probe = task("probe", |_scope: Scope, ()| async {
            Ok::<(), FlowError>(())
        })?;
        let mut run = pin!(host.run(&probe, ()));
        assert!(
            poll_once(run.as_mut()).is_pending(),
            "seed {seed:#x}: queued"
        );
        let mut digest = RECEIPT_START;
        let mut spent = Duration::ZERO;
        for _ in 0..=MAX_DEADLINE_MS {
            let bound = usize::try_from(deadline_ms)?.saturating_add(1);
            let step = Duration::from_millis(millis(&mut stream, bound)?.saturating_add(1));
            spent = spent.saturating_add(step);
            clock.advance(step)?;
            digest = fold(digest, &spent.as_nanos().to_le_bytes());
            match poll_once(run.as_mut()) {
                Poll::Pending => {
                    assert!(spent < deadline, "seed {seed:#x}: queued past the deadline");
                }
                Poll::Ready(report) => {
                    assert!(spent >= deadline, "seed {seed:#x}: expired early");
                    assert_eq!(report.disposition(), Disposition::DeadlineExceeded);
                    assert_eq!(report.elapsed(), spent, "seed {seed:#x}: elapsed");
                    return Ok(fold(digest, &report.elapsed().as_nanos().to_le_bytes()));
                }
            }
        }
        Err(format!("seed {seed:#x}: never expired in {MAX_DEADLINE_MS} steps").into())
    })
}

/// The same seed on a virtual clock gives the same expiry trace, and the
/// reported times are the draws and not a wall reading, so two seeds differ.
#[test]
fn sim_admission_expiry_replays_per_seed() -> TestResult {
    let mut receipts = Vec::new();
    for seed in SEEDS {
        let first = expiry_trace(seed)?;
        let second = expiry_trace(seed)?;
        assert_eq!(first, second, "seed {seed:#x} replays");
        receipts.push(first);
    }
    receipts.sort_unstable();
    receipts.dedup();
    assert_eq!(receipts.len(), SEEDS.len(), "distinct seeds diverge");
    Ok(())
}

/// A permit that frees before the deadline admits the queued run, with no
/// advance past it: the wait recovers instead of expiring.
#[test]
fn sim_admission_wait_recovers_when_a_permit_frees() -> TestResult {
    crate::rt::runtime::block_on(async {
        for seed in SEEDS {
            let mut stream = Stream::new(seed);
            let deadline_ms = millis(&mut stream, MAX_DEADLINE_MS)?.saturating_add(2);
            let early_ms = millis(&mut stream, usize::try_from(deadline_ms)?.saturating_sub(1))?;
            let clock = Clock::virtual_at(Duration::ZERO);
            let (host, held) = saturated("acme", &clock, Duration::from_millis(deadline_ms))?;
            let probe = task("probe", |_scope: Scope, ()| async {
                Ok::<(), FlowError>(())
            })?;
            let mut run = pin!(host.run(&probe, ()));
            assert!(
                poll_once(run.as_mut()).is_pending(),
                "seed {seed:#x}: queued"
            );
            clock.advance(Duration::from_millis(early_ms))?;
            drop(held);
            let Poll::Ready(report) = poll_once(run.as_mut()) else {
                return Err(format!("seed {seed:#x}: the freed permit did not admit").into());
            };
            assert_eq!(
                report.disposition(),
                Disposition::Succeeded,
                "seed {seed:#x}"
            );
            assert_eq!(report.elapsed(), Duration::from_millis(early_ms));
        }
        Ok(())
    })
}

/// Two tenants share one virtual clock and keep their own permits: the one
/// whose permit is held expires at the deadline, the other is admitted at once.
#[test]
fn sim_two_tenants_share_a_clock_not_a_permit() -> TestResult {
    crate::rt::runtime::block_on(async {
        let deadline = Duration::from_secs(3);
        let clock = Clock::virtual_at(Duration::ZERO);
        let (acme, _held) = saturated("acme", &clock, deadline)?;
        let globex = Host::builder("globex")?
            .clock(clock.clone())
            .max_concurrent_tasks(NonZeroUsize::MIN)
            .default_deadline(deadline)
            .build()?;
        let probe = task("probe", |_scope: Scope, ()| async {
            Ok::<(), FlowError>(())
        })?;
        let mut queued = pin!(acme.run(&probe, ()));
        assert!(
            poll_once(queued.as_mut()).is_pending(),
            "acme's permit is held"
        );
        let mut free = pin!(globex.run(&probe, ()));
        let Poll::Ready(admitted) = poll_once(free.as_mut()) else {
            return Err("globex's own permit was free and the run stayed queued".into());
        };
        assert_eq!(admitted.disposition(), Disposition::Succeeded);
        assert_eq!(admitted.tenant().as_str(), "globex");
        clock.advance(deadline)?;
        let Poll::Ready(expired) = poll_once(queued.as_mut()) else {
            return Err("acme's run outlived its deadline".into());
        };
        assert_eq!(expired.disposition(), Disposition::DeadlineExceeded);
        assert_eq!(expired.tenant().as_str(), "acme");
        Ok(())
    })
}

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
