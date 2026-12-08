//! The durable audit log under the broker (the D18 gap; ADR 0114).
//!
//! Each case drives the real broker over a real `AuditLog` file. The cases
//! cover a reopen after a write, a store another connection holds locked, a
//! `kill -9` of a writer process, and concurrent callers sharing group commits.
//! The `kill -9` case re-runs this test binary as the writer: with
//! `DRISHTI_AUDIT_CHILD` set, `child_writer` registers widgets until killed and
//! prints each acknowledgement.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use drishti::canvas_protocol::{Capability, SessionInvariant};
use drishti::native_host::audit_log::{
    AuditLog, AuditLogError, AuditRecord, MAX_CAPACITY, MAX_RECENT,
};
use drishti::native_host::broker::{
    AuditFault, Broker, BrokerError, ClockFn, GrantFn, GrantVerificationResult, IdFn,
    RegisteredHandle, VerifyGrantFn,
};
use drishti::native_host::protocol::{WidgetDescriptor, WidgetSurface};
use lgwks_deps::rusqlite::Connection;
use lgwks_std::id::Uuid;

/// What a case reports when a precondition did not hold.
type Outcome = Result<(), Box<dyn std::error::Error>>;

/// The environment variable that turns `child_writer` into the writer.
const CHILD: &str = "DRISHTI_AUDIT_CHILD";

/// The pending-record bound every case opens its log with.
const CAPACITY: usize = 1_024;

/// A scratch file path that dies with the test.
struct Scratch(PathBuf);

impl Scratch {
    /// A fresh path under the system temporary directory, named by a random
    /// v4 id so two runs never share a file.
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let unique = Uuid::new_v4()?;
        let file = format!("drishti-audit-{name}-{unique}.db");
        Ok(Self(std::env::temp_dir().join(file)))
    }

    /// The path.
    fn path(&self) -> &Path {
        &self.0
    }

    /// Remove the file, its WAL companions and the estate open's lock file;
    /// a missing one is already gone.
    fn clear(&self) {
        for suffix in ["", "-wal", "-shm", ".open-lock"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            if let Err(error) = std::fs::remove_file(&path) {
                lgwks_std::trace::debug!(%error, "scratch audit file was already gone");
            }
        }
    }
}

impl Drop for Scratch {
    /// The file dies with the test.
    fn drop(&mut self) {
        self.clear();
    }
}

/// A broker over `log`, with a fixed clock, counting ids and every grant held.
fn broker_over(log: &AuditLog) -> Broker {
    let ids = Arc::new(AtomicU64::new(0));
    let clock: ClockFn = Arc::new(|| 1_000);
    let new_id: IdFn = Arc::new(move || {
        let next = ids.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        Uuid::from(u128::from(next).to_le_bytes())
    });
    let verify: VerifyGrantFn = Arc::new(|_| GrantVerificationResult::Valid);
    let grants: GrantFn = Arc::new(|_, _| true);
    Broker::new(clock, new_id, verify, grants, log.sink())
}

/// The session every case acts in.
fn session() -> Result<SessionInvariant, Box<dyn std::error::Error>> {
    let mut digest = String::new();
    Ok(drishti::cli::drive::session(&mut digest, "tenant-a")?)
}

/// A widget named `id` that emits.
fn widget(id: &str) -> WidgetDescriptor {
    let capabilities = vec![Capability::SignalEmit];
    let surface = WidgetSurface::Native;
    WidgetDescriptor::new(
        "k".into(),
        id.into(),
        "1".into(),
        surface,
        vec![],
        vec![],
        capabilities,
    )
}

/// Register widget `id` in the case session.
fn register(broker: &Broker, id: &str) -> Result<RegisteredHandle, Box<dyn std::error::Error>> {
    Ok(broker.register(widget(id), session()?)?)
}

/// The widget ids the log holds an admitted registration for.
fn admitted_widgets(log: &AuditLog) -> Result<Vec<String>, AuditLogError> {
    let records = log.recent("tenant-a", 100_000)?;
    Ok(records
        .iter()
        .filter(|record| record.allowed())
        .filter_map(|record| record.action().strip_prefix("Register(Widget(\""))
        .filter_map(|rest| rest.strip_suffix("\"))"))
        .map(String::from)
        .collect())
}

/// What the broker answered is what a reopened file holds: admissions and
/// denials alike, in the tenant's scope, with the broker's ordinals.
#[test]
fn audit_log_keeps_every_decision_the_broker_answered() -> Outcome {
    let scratch = Scratch::new("keeps")?;
    {
        let log = AuditLog::open(scratch.path(), CAPACITY)?;
        let broker = broker_over(&log);
        register(&broker, "widget.a")?;
        let duplicate = broker.register(widget("widget.a"), session()?);
        let expected = BrokerError::DuplicateSourceId("widget.a".into());
        assert_eq!(duplicate.err(), Some(expected));
        assert_eq!(log.count()?, 2);
    }
    let reopened = AuditLog::open(scratch.path(), CAPACITY)?;
    let records = reopened.recent("tenant-a", 10)?;
    let shape: Vec<(u64, bool)> = records
        .iter()
        .map(|record| (record.seq(), record.allowed()))
        .collect();
    assert_eq!(
        shape,
        [(1, false), (0, true)],
        "newest first, the denial included"
    );
    assert!(
        reopened.recent("tenant-b", 10)?.is_empty(),
        "another tenant reads nothing"
    );
    Ok(())
}

/// A store another connection holds locked cannot take the record, so the
/// decision is refused and no widget remains; once the lock goes, the same id
/// registers, and the file holds only the decision that was recorded.
#[test]
fn a_locked_audit_store_refuses_the_decision_and_keeps_nothing() -> Outcome {
    let scratch = Scratch::new("locked")?;
    let log = AuditLog::open(scratch.path(), CAPACITY)?;
    let broker = broker_over(&log);
    let holder = Connection::open(scratch.path())?;
    holder.execute_batch("BEGIN EXCLUSIVE")?;
    let refused = broker.register(widget("widget.a"), session()?);
    assert!(
        matches!(
            refused,
            Err(BrokerError::Unaudited(AuditFault::Unavailable(_)))
        ),
        "a locked store must refuse the decision: {refused:?}"
    );
    holder.execute_batch("ROLLBACK")?;
    register(&broker, "widget.a")?;
    assert_eq!(admitted_widgets(&log)?, ["widget.a"]);
    assert_eq!(log.count()?, 1);
    Ok(())
}

/// The bounds a caller sizes against hold at their edges: a queue one past
/// `MAX_CAPACITY` (and an empty one) is refused before any file is touched,
/// and a read asking for more than `MAX_RECENT` rows is clamped, not refused.
#[test]
fn audit_log_bounds_hold_at_their_edges() -> Outcome {
    let past = AuditLog::open_in_memory(MAX_CAPACITY + 1).map(|_| ());
    assert!(
        matches!(past, Err(AuditLogError::Capacity(bound)) if bound == MAX_CAPACITY + 1),
        "a queue past the bound must be refused: {past:?}"
    );
    let empty = AuditLog::open_in_memory(0).map(|_| ());
    assert!(
        matches!(empty, Err(AuditLogError::Capacity(0))),
        "an empty queue must be refused: {empty:?}"
    );
    let log = AuditLog::open_in_memory(MAX_CAPACITY)?;
    register(&broker_over(&log), "widget.edge")?;
    let all = log.recent("tenant-a", usize::MAX)?;
    assert!(all.len() <= MAX_RECENT && all.len() == 1);
    assert!(all.iter().all(AuditRecord::allowed));
    Ok(())
}

/// The writer half of the `kill -9` case. Without `DRISHTI_AUDIT_CHILD` it
/// does nothing; with it, it registers widgets until it is killed, prints
/// `acked <n>` after each registration the broker answered, then unregisters
/// it so the tenant's widget bound never fills.
#[test]
fn child_writer() -> Outcome {
    let Some(path) = std::env::var_os(CHILD) else {
        return Ok(());
    };
    let log = AuditLog::open(Path::new(&path), CAPACITY)?;
    let broker = broker_over(&log);
    let mut out = std::io::stdout().lock();
    for index in 0..1_000_000_u64 {
        let handle = register(&broker, &format!("widget.{index}"))?;
        writeln!(out, "acked {index}")?;
        out.flush()?;
        broker.unregister(&handle);
    }
    Ok(())
}

/// A writer killed with SIGKILL loses no decision it acknowledged: every
/// `acked` line the parent read names a widget the reopened file admitted.
/// Three kill points: after the first record, mid-run, and after hundreds.
#[test]
fn audit_log_keeps_every_acknowledged_decision_across_kill_9() -> Outcome {
    let scratch = Scratch::new("kill")?;
    for target in [1_usize, 37, 400] {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "child_writer", "--nocapture", "--test-threads=1"])
            .env(CHILD, scratch.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or("the writer has no stdout")?;
        let mut acked = Vec::new();
        for line in BufReader::new(stdout).lines() {
            if let Some(index) = line?.strip_prefix("acked ") {
                acked.push(format!("widget.{index}"));
            }
            if acked.len() >= target {
                break;
            }
        }
        child.kill()?;
        let status = child.wait()?;
        assert!(!status.success(), "the writer must die by the signal");
        assert!(
            acked.len() >= target,
            "the writer stopped before {target} acks"
        );
        let held = admitted_widgets(&AuditLog::open(scratch.path(), CAPACITY)?)?;
        let lost: Vec<&String> = acked.iter().filter(|id| !held.contains(id)).collect();
        assert!(
            lost.is_empty(),
            "acknowledged then lost to kill -9: {lost:?}"
        );
        scratch.clear();
    }
    Ok(())
}

/// Sixteen callers share group commits: every registration and revocation is
/// answered and held once, and the per-registration latency percentiles are
/// written as measured. Each caller revokes what it registered, so the
/// tenant's widget bound never fills.
#[test]
fn audit_log_group_commit_answers_concurrent_decisions() -> Outcome {
    const CALLERS: u64 = 16;
    const EACH: u64 = 250;
    let scratch = Scratch::new("group")?;
    let log = AuditLog::open(scratch.path(), CAPACITY)?;
    let broker = Arc::new(broker_over(&log));
    let started = Instant::now();
    let mut latencies = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..CALLERS)
            .map(|caller| {
                let broker = Arc::clone(&broker);
                scope.spawn(move || -> Result<Vec<u128>, String> {
                    let mut taken = Vec::new();
                    for index in 0..EACH {
                        let at = Instant::now();
                        let name = format!("widget.{caller}.{index}");
                        let handle = register(&broker, &name).map_err(|error| error.to_string())?;
                        taken.push(at.elapsed().as_micros());
                        broker.unregister(&handle);
                    }
                    Ok(taken)
                })
            })
            .collect();
        let mut all = Vec::new();
        for worker in workers {
            match worker.join() {
                Ok(taken) => all.extend(taken?),
                Err(payload) => return Err(format!("a caller panicked: {payload:?}")),
            }
        }
        Ok(all)
    })?;
    let wall = started.elapsed();
    assert_eq!(
        log.count()?,
        2 * CALLERS * EACH,
        "one record per register and per revoke"
    );
    assert_eq!(
        admitted_widgets(&log)?.len(),
        usize::try_from(CALLERS * EACH)?
    );
    latencies.sort_unstable();
    let at = |percent: usize| {
        let rank = latencies.len().saturating_mul(percent).checked_div(100)?;
        latencies.get(rank).copied()
    };
    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "audit group commit: {} records in {wall:?}; registration p50 {:?} us, p95 {:?} us, \
         p99 {:?} us",
        2 * CALLERS * EACH,
        at(50),
        at(95),
        at(99)
    )?;
    Ok(())
}
