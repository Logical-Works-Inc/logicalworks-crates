//! #318, #1160: a supervisor killed with SIGKILL takes its lanes with it, and
//! when its lifeline died too, its successor stops them through the identities
//! it recorded.
//!
//! A `Supervisor`'s guards kill its children's groups on drop, on cancel and on
//! shutdown, and none of that runs when the process is killed outright. The
//! lifeline does (ADR 0087): each group is held on it, and the coordinator's
//! death ends the group. The first test drives that. The second takes the case
//! the lifeline cannot cover, a lifeline SIGKILLed before its owner, where only
//! a record written *before* the kill can find the groups again:
//!
//! 1. a coordinator (this test binary re-run as a probe child) starts a lane
//!    through [`Supervisor::spawn_process_identified`], whose leader backgrounds
//!    a `sleep 300` and then becomes one, writes the leader's identity down, and
//!    SIGKILLs its own lifeline;
//! 2. the parent sends the coordinator `SIGKILL`, so no cleanup runs, and
//!    observes that both lane processes are still alive — the premise;
//! 3. the parent, as the successor, parses the stored identity and calls
//!    [`reap_orphaned_group`], which must stop the leader and the member;
//! 4. a second reap of the same record signals nothing, because the leader the
//!    record names no longer exists.
//!
//! This is logical_ci#16's acceptance — "`kill -9` a coordinator whose lane runs
//! `sleep 300`; the next invocation leaves no such `sleep` running" — observed
//! against the crate's own surface.

#![cfg(all(
    unix,
    feature = "rt",
    feature = "time",
    feature = "sync",
    feature = "process"
))]

use std::time::Duration;

use lgwks_runtime::rt::process::{OrphanReap, ProcessIdentity, ProcessSpec, reap_orphaned_group};
use lgwks_runtime::rt::runtime::Runtime;
use lgwks_runtime::rt::supervise::Supervisor;

use crate::journal_fixtures::{ProbeGuard, pause};
use crate::process_probe::{kill_pid, pid_is_alive, wait_for_pid, wait_for_pid_gone};
use crate::scratch::Scratch;

/// What every test here returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long a recorded pid, or a stopped process's exit, may take.
const BUDGET: Duration = Duration::from_secs(10);

/// Turns this test binary into the coordinator probe.
const PROBE_ENV: &str = "LGWKS_ORPHAN_REAP_PROBE";

/// The directory the coordinator writes its records into.
const PROBE_DIR: &str = "LGWKS_ORPHAN_REAP_DIR";

/// The lane a coordinator runs: a member `sleep 300` in the background, its pid
/// recorded, and the leader itself becoming a second `sleep 300`.
fn lane(member_file: &std::path::Path) -> ProcessSpec {
    let mut spec = ProcessSpec::new("sh");
    spec.arg("-c").arg(format!(
        "sleep 300 & echo $! > {}; exec sleep 300",
        member_file.display()
    ));
    spec
}

/// Stops, by pid, every lane process a test recorded, however the test ends.
///
/// The reap under test is what should stop them; this is the backstop for a
/// failed assertion, so a red run does not leave `sleep 300`s behind.
struct LaneGuard(Vec<i32>);

impl Drop for LaneGuard {
    fn drop(&mut self) {
        for pid in &self.0 {
            if pid_is_alive(*pid) {
                kill_pid(*pid);
            }
        }
    }
}

/// The value of [`PROBE_ENV`] that has the coordinator SIGKILL its own
/// lifeline once the lane runs, so nothing but the record can stop the lane.
const WITHOUT_LIFELINE: &str = "without-lifeline";

/// SIGKILL this process's lifeline and wait until it has stopped. The lifeline
/// is this process's child, so its exit is read, and reaped, through
/// `lifeline_pid`, never through a probe that sees an unreaped zombie as live.
fn kill_own_lifeline() -> TestResult {
    let lifeline =
        lgwks_std::process::lifeline_pid().ok_or("a supervised lane holds a lifeline")?;
    kill_pid(lifeline);
    for _ in 0..(1_u32 << 22) {
        if lgwks_std::process::lifeline_pid().is_none() {
            return Ok(());
        }
        std::thread::yield_now();
    }
    Err("the coordinator's lifeline outlived its SIGKILL".into())
}

/// The coordinator: start the lane held behind its gate, write its leader's
/// identity whole, release the payload once the record is durable, and park
/// until killed. A kill after the release leaves a recorded group; a kill
/// before it leaves a group that never ran. `without_lifeline` kills the
/// lifeline once the lane runs.
fn coordinator(dir: &std::path::Path, without_lifeline: bool) -> TestResult {
    let runtime = Runtime::new()?;
    let member_file = dir.join("member.pid");
    let leader_file = dir.join("leader");
    // The supervisor is returned out of the runtime so it — and the lane it
    // owns — stays alive for as long as this process does.
    let (supervisor, mut spawned) = runtime.block_on(async {
        let mut supervisor = Supervisor::default();
        let spawned = supervisor
            .spawn_process_identified_gated(&lane(&member_file))
            .await?;
        Ok::<_, std::io::Error>((supervisor, spawned))
    })?;
    // Written aside and renamed, so the parent never reads a half-written record.
    let partial = dir.join("leader.partial");
    std::fs::write(&partial, spawned.leader().to_string())?;
    // The record is durable: the payload may run now.
    spawned
        .release()
        .map_err(|error| format!("the gate releases once the record is durable: {error}"))?;
    assert!(spawned.is_released(), "a released gate reads as released");
    wait_for_pid(&member_file, BUDGET).ok_or("the lane never recorded its member")?;
    if without_lifeline {
        kill_own_lifeline()?;
    }
    // The marker the parent kills on comes last, after any lifeline kill.
    std::fs::rename(&partial, &leader_file)?;
    for _ in 0..600 {
        pause(100);
    }
    drop((supervisor, runtime));
    Err("the coordinator parked for its whole bound and was never killed".into())
}

/// Run the coordinator probe as `test`, SIGKILL it once its record is
/// written, and return the scratch, the leader's identity and the member pid.
fn kill_a_coordinator(
    test: &str,
    mode: &str,
) -> Result<(Scratch, ProcessIdentity, i32), Box<dyn std::error::Error>> {
    let scratch = Scratch::new("orphan-reap")?;
    let record = scratch.path().join("leader");
    let mut probe = ProbeGuard(Some(
        crate::probe_command(&crate::probe_test(module_path!(), test))?
            .env(PROBE_ENV, mode)
            .env(PROBE_DIR, scratch.path())
            // The killed coordinator never removes its children's temp root
            // (ADR 0077 leaves it to the next sweep); in the scratch, it goes
            // with the test (ADR 0078).
            .env("TMPDIR", scratch.path())
            // Its lease record lives in the scratch too: in the shared ledger,
            // any parallel test process's first hold sweeps a record whose
            // owner and lifeline are both dead (ADR 0090), and reaped the lane
            // before the premise was read (PR #1218, bot-it-g5).
            .env("LGWKS_LEASE_DIR", scratch.path().join("leases"))
            .stdout(std::process::Stdio::null())
            .spawn()?,
    ));
    // The member pid is the release's proof: the payload runs only after the
    // record is durable, so a kill after this point always leaves a recorded
    // group behind, and a kill before it leaves a group that never ran.
    let member = wait_for_pid(&scratch.path().join("member.pid"), BUDGET)
        .ok_or("the lane's member pid was never recorded")?;
    probe.kill_after_marker(&record, "orphan_reap coordinator")?;
    let leader: ProcessIdentity = std::fs::read_to_string(&record)?.parse()?;
    Ok((scratch, leader, member))
}

/// The probe role, when this binary was started as one; a probe variable that
/// is not unicode is an error, never "not a probe".
fn as_probe() -> Option<TestResult> {
    let mode = match std::env::var(PROBE_ENV) {
        Ok(mode) => mode,
        Err(std::env::VarError::NotPresent) => return None,
        Err(error) => return Some(Err(error.into())),
    };
    let Some(dir) = std::env::var_os(PROBE_DIR) else {
        return Some(Err("a probe is given its directory".into()));
    };
    Some(coordinator(
        std::path::Path::new(&dir),
        mode == WITHOUT_LIFELINE,
    ))
}

/// #1160: the mutants gate SIGKILLed test binaries at their timeout, and their
/// `logical_ci serve` children ran on for days. A coordinator SIGKILLed with
/// its lifeline intact runs no code, and its lane still stops.
#[test]
fn a_supervised_group_dies_with_its_sigkilled_supervisor() -> TestResult {
    if let Some(probe) = as_probe() {
        return probe;
    }
    let (_scratch, leader, member) =
        kill_a_coordinator("a_supervised_group_dies_with_its_sigkilled_supervisor", "1")?;
    let _backstop = LaneGuard(vec![leader.pid(), member]);
    assert!(
        wait_for_pid_gone(leader.pid(), BUDGET).is_some(),
        "the lifeline stops the dead supervisor's leader"
    );
    assert!(
        wait_for_pid_gone(member, BUDGET).is_some(),
        "the lifeline stops the member the leader forked"
    );
    let reap = reap_orphaned_group(&leader)?;
    assert!(
        !matches!(reap, OrphanReap::Signalled { .. }),
        "nothing is left for a successor to signal, got {reap:?}"
    );
    Ok(())
}

#[test]
fn a_killed_coordinators_lane_is_stopped_by_its_successor() -> TestResult {
    if let Some(probe) = as_probe() {
        return probe;
    }
    let (_scratch, leader, member) = kill_a_coordinator(
        "a_killed_coordinators_lane_is_stopped_by_its_successor",
        WITHOUT_LIFELINE,
    )?;
    let _backstop = LaneGuard(vec![leader.pid(), member]);
    assert!(
        pid_is_alive(leader.pid()) && pid_is_alive(member),
        "the premise: a coordinator SIGKILLed after its lifeline runs no cleanup, so its lane is \
         still running"
    );

    let descendants = match reap_orphaned_group(&leader)? {
        OrphanReap::Signalled { descendants } => descendants,
        other @ (OrphanReap::LeaderGone | OrphanReap::LeaderReused { .. } | _) => {
            return Err(format!("the successor's reap of a live leader answered {other:?}").into());
        }
    };
    assert!(
        descendants.contains(member),
        "the member is a descendant of the leader the record names: {descendants:?}"
    );
    assert!(
        wait_for_pid_gone(leader.pid(), BUDGET).is_some(),
        "the lane's leader is stopped by the successor"
    );
    assert!(
        wait_for_pid_gone(member, BUDGET).is_some(),
        "no `sleep 300` of the dead coordinator's lane is left running"
    );
    let again = reap_orphaned_group(&leader)?;
    assert!(
        !matches!(again, OrphanReap::Signalled { .. }),
        "a record whose leader is gone signals nothing, got {again:?}"
    );
    Ok(())
}

/// A scratch directory and a leader that writes its own pid into it and then
/// becomes a `sleep 300`, so the pid it wrote is the one that leads the group.
///
/// Returns the scratch (which removes the directory on drop), the file the pid
/// lands in, and the spec that writes it.
fn self_recording_leader(
    name: &str,
) -> Result<(Scratch, std::path::PathBuf, ProcessSpec), Box<dyn std::error::Error>> {
    let scratch = Scratch::new(name)?;
    let leader_file = scratch.path().join("leader.pid");
    let mut spec = ProcessSpec::new("sh");
    spec.arg("-c").arg(format!(
        "echo $$ > {}; exec sleep 300",
        leader_file.display()
    ));
    Ok((scratch, leader_file, spec))
}

#[test]
fn an_identified_spawn_names_its_leader_and_stays_supervised() -> TestResult {
    let (_scratch, leader_file, spec) = self_recording_leader("identified-spawn")?;
    let runtime = Runtime::new()?;
    runtime.block_on(async {
        let mut supervisor = Supervisor::default();
        let spawned = supervisor.spawn_process_identified(&spec).await?;
        let recorded =
            wait_for_pid(&leader_file, BUDGET).ok_or("the leader never recorded its pid")?;
        let _backstop = LaneGuard(vec![recorded]);
        assert_eq!(
            spawned.leader().pid(),
            recorded,
            "the identity names the process that leads the child's group"
        );
        assert_eq!(
            spawned.leader().to_string().parse::<ProcessIdentity>()?,
            *spawned.leader(),
            "the stored form reads back as the same identity"
        );
        // Still owned: shutdown takes the group, exactly as for `spawn_process`.
        let report = supervisor.shutdown().await;
        assert_eq!(
            report.outcomes().first().map(|outcome| outcome.task()),
            Some(spawned.task()),
            "the outcome is reported under the task id the identified spawn returned"
        );
        assert!(
            wait_for_pid_gone(recorded, BUDGET).is_some(),
            "a supervised identified spawn is stopped by its supervisor's shutdown"
        );
        Ok(())
    })
}

/// T21, PID reuse: a record whose pid is now held by a process that started at
/// another instant is refused as `LeaderReused`, and that process is never
/// signalled.
///
/// A pid is a number the kernel hands out again, so a record that outlives its
/// leader can name a stranger. The start instant is what tells them apart, and
/// the kernel will not recycle a pid on demand, so the reuse is presented the
/// one way a test controls: a live, supervised leader and a record that names
/// its pid with a start it never had. A reap that trusted the number would
/// signal the live group. The refusal must name the process that actually holds
/// the pid, and that process must still be running and still be owned, which
/// the supervisor's own shutdown then shows by stopping it.
#[test]
fn a_record_naming_a_recycled_pid_signals_nothing_t21() -> TestResult {
    let (_scratch, leader_file, spec) = self_recording_leader("recycled-pid")?;
    let runtime = Runtime::new()?;
    runtime.block_on(async {
        let mut supervisor = Supervisor::default();
        let spawned = supervisor.spawn_process_identified(&spec).await?;
        let pid = wait_for_pid(&leader_file, BUDGET).ok_or("the leader never recorded its pid")?;
        let _backstop = LaneGuard(vec![pid]);
        let holder = spawned.leader().clone();
        let stale = ProcessIdentity::new(holder.pid(), &format!("{}0", holder.started()))?;
        assert_ne!(stale, holder, "the stale record names another process");

        match reap_orphaned_group(&stale)? {
            OrphanReap::LeaderReused { holder: named } => assert_eq!(
                named, holder,
                "the refusal names the process that holds the pid now"
            ),
            other @ (OrphanReap::Signalled { .. } | OrphanReap::LeaderGone | _) => {
                let refusal = Err(format!(
                    "a record whose start disagrees with the pid's holder must be refused as \
                     reused, got {other:?}"
                )
                .into());
                lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "a_record_naming_a_recycled_pid_signals_nothing_t21: returning an error to the caller");
                return refusal;
            }
        }
        assert!(
            pid_is_alive(pid),
            "the process holding the recycled number was not signalled"
        );

        let report = supervisor.shutdown().await;
        assert_eq!(
            report.outcomes().first().map(|outcome| outcome.task()),
            Some(spawned.task()),
            "the holder is still the supervisor's to stop"
        );
        assert!(
            wait_for_pid_gone(pid, BUDGET).is_some(),
            "and its own shutdown stops it"
        );
        Ok(())
    })
}
