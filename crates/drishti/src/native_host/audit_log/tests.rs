//! Unit cases for the audit log's queue and connections: what only the module
//! itself can reach (the queue's bound and reserve, the reader beside a held
//! writer). The broker-level cases are `tests/native_host_audit_log.rs`.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;

use lgwks_std::id::Uuid;

use super::{AuditLog, Queue, Row, hold};
use crate::cli::drive::{broker_over, session};
use crate::native_host::broker::{AuditEvent, AuditFault, AuditFn};

/// One real broker event, captured by a sink that keeps it.
fn one_event() -> Result<AuditEvent, String> {
    let kept: Arc<Mutex<Vec<AuditEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: AuditFn = {
        let kept = Arc::clone(&kept);
        Arc::new(move |event: &AuditEvent| {
            hold(&kept).push(event.clone());
            Ok(())
        })
    };
    let who = session(&mut String::new(), "tenant-a").map_err(|error| error.to_string())?;
    let refused = broker_over(sink).register_command_bar(who);
    if let Ok(ref handle) = refused {
        lgwks_std::trace::debug!(?handle, "the closed grant store admitted the bar");
        return Err(String::from("the closed grant store must refuse the bar"));
    }
    hold(&kept)
        .pop()
        .ok_or_else(|| String::from("the sink saw no event"))
}

/// A queue already at its bound refuses the next record at once with
/// `Full`, while a writer holds the group: backpressure never waits.
#[test]
fn a_full_queue_refuses_at_once() -> Result<(), String> {
    let event = one_event()?;
    let log = AuditLog::open_in_memory(1).map_err(|error| error.to_string())?;
    {
        let mut queue: MutexGuard<'_, Queue> = hold(&log.shared.queue);
        let row = Row::of(&event).map_err(|fault| fault.to_string())?;
        queue.pending.push((0, row));
        queue.next = 1;
        queue.writing = true;
    }
    let answer = log.shared.record(&event);
    if answer != Err(AuditFault::Full) {
        return Err(format!("a full queue answered {answer:?}"));
    }
    let pending = hold(&log.shared.queue).pending.len();
    if pending != 1 {
        return Err(format!(
            "a refused record joined the queue: {pending} pending"
        ));
    }
    Ok(())
}

/// Claimed records (a forged or retired handle's) hold at most half the
/// queue, so a flood of them leaves room for verified decisions; once their
/// group leaves, claimed records are admitted again.
#[test]
fn claimed_records_never_take_the_reserved_half() -> Result<(), String> {
    let event = one_event()?;
    let verified = || Row::of(&event).map_err(|fault| fault.to_string());
    let claimed = || {
        verified().map(|row| Row {
            verified: false,
            ..row
        })
    };
    let mut queue = Queue::default();
    let answers = [
        queue.admit(claimed()?, 4).is_ok(),
        queue.admit(claimed()?, 4).is_ok(),
        queue.admit(claimed()?, 4).is_ok(),
        queue.admit(verified()?, 4).is_ok(),
        queue.admit(verified()?, 4).is_ok(),
        queue.admit(verified()?, 4).is_ok(),
    ];
    if answers != [true, true, false, true, true, false] {
        return Err(format!("admissions under a bound of 4: {answers:?}"));
    }
    let group = queue.take_group();
    if group.len() != 4 || queue.claimed != 0 {
        return Err(format!(
            "the group took {} records and left {} claimed",
            group.len(),
            queue.claimed
        ));
    }
    queue
        .admit(claimed()?, 4)
        .map(|_| ())
        .map_err(|fault| format!("a claimed record after the group: {fault}"))
}

/// A read goes through the file's reader connection, so it answers while
/// another caller holds the writer's lock (Opus review of #1243: a long read
/// stalled every decision).
#[test]
fn a_read_never_waits_on_the_writer() -> Result<(), String> {
    let unique = Uuid::new_v4().map_err(|error| format!("uuid: {error}"))?;
    let path = std::env::temp_dir().join(format!("drishti-audit-reader-{unique}.db"));
    let outcome = read_beside_a_held_writer(&path);
    for suffix in ["", "-wal", "-shm", ".open-lock"] {
        let mut file = path.clone().into_os_string();
        file.push(suffix);
        if let Err(error) = std::fs::remove_file(&file) {
            lgwks_std::trace::debug!(%error, "scratch audit file was already gone");
        }
    }
    outcome
}

/// The body of [`a_read_never_waits_on_the_writer`] over the file at `path`.
fn read_beside_a_held_writer(path: &Path) -> Result<(), String> {
    let log = AuditLog::open(path, 8).map_err(|error| format!("open: {error}"))?;
    log.shared
        .record(&one_event()?)
        .map_err(|fault| format!("record: {fault}"))?;
    let (done_tx, done_rx) = mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let answer = {
            let _held_writer = hold(&log.shared.connection);
            let reading = &log;
            scope.spawn(move || {
                if done_tx.send(reading.count()).is_err() {
                    lgwks_std::trace::debug!("the read's answer had no receiver");
                }
            });
            // A bound on a deadlock, not a race: the read never touches the
            // writer's lock, so it answers at once.
            done_rx.recv_timeout(Duration::from_secs(30))
        };
        match answer {
            Ok(Ok(1)) => Ok(()),
            other => Err(format!("a read waited on the writer: {other:?}")),
        }
    })
}

/// A group the store accepts answers every caller in it, and the queue keeps
/// no answer once each caller took its own.
#[test]
fn a_committed_group_leaves_no_answer_behind() -> Result<(), String> {
    let event = one_event()?;
    let log = AuditLog::open_in_memory(8).map_err(|error| error.to_string())?;
    for _ in 0..3 {
        log.shared
            .record(&event)
            .map_err(|fault| fault.to_string())?;
    }
    let settled = {
        let queue = hold(&log.shared.queue);
        queue.answers.is_empty() && queue.pending.is_empty() && !queue.writing
    };
    let count = log.count().map_err(|error| error.to_string())?;
    if settled && count == 3 {
        return Ok(());
    }
    Err(format!(
        "after three records: settled {settled}, {count} kept"
    ))
}
