//! The broker's durable audit log: one SQLite file, group commit, a bounded
//! queue (ADR 0114, the D18 gap "durable audit storage, sink backpressure").
//!
//! [`AuditLog::sink`] is an [`AuditFn`] the broker is built over. A record is
//! acknowledged only after the transaction that holds it commits, on a file
//! the estate opens WAL with `synchronous = FULL` (and `fullfsync` where the
//! platform needs it). So a `kill -9` or a power cut after the answer loses
//! nothing the broker allowed.
//!
//! Callers share commits without a thread to own. The first caller that
//! finds no writer active becomes the writer. It takes every queued record,
//! its own included, into one transaction, commits, hands each caller its
//! answer, and steps down. A waiting caller whose record is still queued
//! takes over. This is the write group of LevelDB's `DBImpl::Write`: one
//! fsync serves every caller that queued behind it.
//!
//! The queue is bounded. A record past `capacity` is refused at once with
//! [`AuditFault::Full`], which the broker turns into a refused decision. That
//! refusal is the backpressure, and it never waits. A store that cannot commit
//! (locked past `BUSY_WAIT`, full disk, I/O error) answers
//! [`AuditFault::Unavailable`] to every record in that group, and no decision
//! among them stands.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use lgwks_deps::rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use lgwks_deps::sqlite::{SqliteError, migrate};
use lgwks_macros::Error;

use super::broker::{AuditEvent, AuditFault, AuditFn, Decision};

/// The most records one log queues before it answers [`AuditFault::Full`].
/// # Examples
/// ```
/// use drishti::native_host::audit_log::MAX_CAPACITY;
/// assert_eq!(MAX_CAPACITY, 65_536);
/// ```
pub const MAX_CAPACITY: usize = 65_536;

/// The most records one [`AuditLog::recent`] read returns.
/// # Examples
/// ```
/// use drishti::native_host::audit_log::MAX_RECENT;
/// assert_eq!(MAX_RECENT, 100_000);
/// ```
pub const MAX_RECENT: usize = 100_000;

/// How long a commit waits on another holder of the file's write lock before
/// the group is refused. A decision waits at most this long on the store; the
/// estate's 60-second default is for stores nobody is waiting on.
const BUSY_WAIT: Duration = Duration::from_secs(1);

/// The schema version [`MIGRATIONS`] reaches.
const SCHEMA_VERSION: u32 = 1;

/// `MIGRATIONS[i]` moves the file from version `i` to `i + 1`.
const MIGRATIONS: [&str; 1] = ["CREATE TABLE audit_events (
        id INTEGER PRIMARY KEY,
        seq INTEGER NOT NULL,
        at_ms INTEGER NOT NULL,
        tenant_id TEXT NOT NULL,
        session_id TEXT NOT NULL,
        user_sub TEXT NOT NULL,
        action TEXT NOT NULL,
        reach TEXT NOT NULL,
        allowed INTEGER NOT NULL,
        decision TEXT NOT NULL,
        verified INTEGER NOT NULL
    );
    CREATE INDEX idx_audit_tenant ON audit_events (tenant_id, id);"];

/// Why an audit log would not open or read.
/// # Examples
/// ```
/// use drishti::native_host::audit_log::AuditLogError;
/// assert_eq!(AuditLogError::Capacity(0).to_string(), "audit log capacity 0 is outside 1..=65536");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AuditLogError {
    /// The queue bound is zero or past [`MAX_CAPACITY`].
    #[error("audit log capacity {0} is outside 1..=65536")]
    Capacity(usize),
    /// The store refused the open, the schema, or a read.
    #[error("audit log store: {0}")]
    Store(String),
}

/// A store refusal as the log's error.
fn store(error: impl std::fmt::Display) -> AuditLogError {
    AuditLogError::Store(error.to_string())
}

/// Refuse a queue bound of zero or past [`MAX_CAPACITY`].
fn within_capacity(capacity: usize) -> Result<(), AuditLogError> {
    if capacity == 0 || capacity > MAX_CAPACITY {
        lgwks_std::trace::debug!(capacity, "audit log capacity refused");
        return Err(AuditLogError::Capacity(capacity));
    }
    Ok(())
}

/// One record as the file keeps it.
struct Row {
    /// The broker's ordinal.
    seq: i64,
    /// The broker's clock, in milliseconds.
    at_ms: i64,
    /// The caller's tenant.
    tenant_id: String,
    /// The caller's session.
    session_id: String,
    /// The caller's user.
    user_sub: String,
    /// The action, as its `Debug` rendering.
    action: String,
    /// The reach, as its `Debug` rendering.
    reach: String,
    /// Whether the decision admitted the action.
    allowed: bool,
    /// The decision, as its `Debug` rendering (the denial's reason included).
    decision: String,
    /// Whether the broker resolved the caller itself, or only took a forged or
    /// retired handle's claim of tenant, session and user.
    verified: bool,
}

impl Row {
    /// The row `event` is kept as.
    fn of(event: &AuditEvent) -> Result<Self, AuditFault> {
        let wide = |value: u64| {
            i64::try_from(value).map_err(|error| AuditFault::Unavailable(error.to_string()))
        };
        let scope = event.caller().scope();
        Ok(Self {
            seq: wide(event.seq())?,
            at_ms: wide(event.at_ms())?,
            tenant_id: scope.tenant_id().to_owned(),
            session_id: scope.session_id().to_owned(),
            user_sub: event.caller().user_sub().to_owned(),
            action: format!("{:?}", event.action()),
            reach: format!("{:?}", event.reach()),
            allowed: matches!(event.decision(), Decision::Allowed),
            decision: format!("{:?}", event.decision()),
            verified: event.caller().verified(),
        })
    }
}

/// The queue every caller of one log shares.
#[derive(Default)]
struct Queue {
    /// Records waiting for the next group, by ticket.
    pending: Vec<(u64, Row)>,
    /// How many of `pending` are claimed (unverified) records.
    claimed: usize,
    /// Answers for tickets whose group committed or failed.
    answers: BTreeMap<u64, Result<(), AuditFault>>,
    /// The next ticket.
    next: u64,
    /// Whether a writer holds a group now.
    writing: bool,
}

impl Queue {
    /// Queue `row` under a bound of `capacity`, or refuse it at once with
    /// [`AuditFault::Full`]. Claimed records (a forged or retired handle's)
    /// may hold at most half the queue, rounded up, so a flood of forged
    /// handles cannot starve a verified caller's decisions.
    fn admit(&mut self, row: Row, capacity: usize) -> Result<u64, AuditFault> {
        if self.pending.len() >= capacity {
            lgwks_std::trace::warn!(capacity, "audit queue full");
            return Err(AuditFault::Full);
        }
        let claimed_bound = capacity.div_ceil(2);
        if !row.verified && self.claimed >= claimed_bound {
            lgwks_std::trace::warn!(
                claimed = self.claimed,
                claimed_bound,
                "claimed audit records hold their half of the queue"
            );
            return Err(AuditFault::Full);
        }
        if !row.verified {
            self.claimed = self.claimed.saturating_add(1);
        }
        let ticket = self.next;
        self.next = self.next.wrapping_add(1);
        self.pending.push((ticket, row));
        Ok(ticket)
    }

    /// Take every queued record for the next group.
    fn take_group(&mut self) -> Vec<(u64, Row)> {
        self.claimed = 0;
        std::mem::take(&mut self.pending)
    }
}

/// What every handle and sink of one log shares.
struct Shared {
    /// The file's one write connection, used by the writer of the moment.
    connection: Mutex<Connection>,
    /// A second, read-only connection to the same file, so a read never
    /// waits on the writer's lock (WAL lets a reader run beside a commit). An
    /// in-memory log has no second view of its database and reads through
    /// `connection`.
    reader: Option<Mutex<Connection>>,
    /// The shared queue.
    queue: Mutex<Queue>,
    /// Woken when a group settles.
    settled: Condvar,
    /// The queue bound.
    capacity: usize,
}

/// Lock `slot`, keeping the data of a poisoned lock.
fn hold<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl Shared {
    /// Keep `event`: queue it, then wait for its group's answer or lead the
    /// next group.
    fn record(&self, event: &AuditEvent) -> Result<(), AuditFault> {
        let row = Row::of(event)?;
        let ticket = hold(&self.queue).admit(row, self.capacity)?;
        let mut queue = hold(&self.queue);
        loop {
            if let Some(answer) = queue.answers.remove(&ticket) {
                return answer;
            }
            if !queue.writing {
                queue.writing = true;
                let group = queue.take_group();
                drop(queue);
                let answer = self.commit(&group);
                queue = hold(&self.queue);
                for entry in &group {
                    queue.answers.insert(entry.0, answer.clone());
                }
                queue.writing = false;
                self.settled.notify_all();
                continue;
            }
            queue = match self.settled.wait(queue) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    /// Write `group` through `write_group`, which opens a
    /// `TransactionBehavior::Immediate` transaction, and commit it.
    fn commit(&self, group: &[(u64, Row)]) -> Result<(), AuditFault> {
        let mut connection = hold(&self.connection);
        let written = write_group(&mut connection, group);
        if let Err(ref fault) = written {
            lgwks_std::trace::error!(%fault, records = group.len(), "an audit group did not commit");
        }
        written
    }

    /// The connection reads go through: the reader when the log has one.
    fn reading(&self) -> MutexGuard<'_, Connection> {
        match self.reader {
            Some(ref reader) => hold(reader),
            None => hold(&self.connection),
        }
    }
}

/// The transaction for [`Shared::commit`].
fn write_group(connection: &mut Connection, group: &[(u64, Row)]) -> Result<(), AuditFault> {
    let down = |error: lgwks_deps::rusqlite::Error| AuditFault::Unavailable(error.to_string());
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(down)?;
    {
        let mut insert = transaction
            .prepare_cached(
                "INSERT INTO audit_events (seq, at_ms, tenant_id, session_id, user_sub, action, \
                 reach, allowed, decision, verified) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .map_err(down)?;
        for row in group.iter().map(|entry| &entry.1) {
            insert
                .execute(params![
                    row.seq,
                    row.at_ms,
                    row.tenant_id,
                    row.session_id,
                    row.user_sub,
                    row.action,
                    row.reach,
                    row.allowed,
                    row.decision,
                    row.verified
                ])
                .map_err(down)?;
        }
    }
    transaction.commit().map_err(down)
}

/// One record read back from the log.
/// # Examples
/// ```
/// use drishti::cli::drive::{broker_over, session};
/// use drishti::native_host::audit_log::AuditLog;
/// let log = AuditLog::open_in_memory(16)?;
/// let broker = broker_over(log.sink());
/// assert!(broker.register_command_bar(session(&mut String::new(), "tenant-a")?).is_err());
/// let record = log.recent("tenant-a", 1)?.remove(0);
/// assert_eq!((record.seq(), record.at_ms(), record.allowed()), (0, 1_000, false));
/// assert_eq!(record.action(), "Register(CommandBar)");
/// assert_eq!(record.session_id(), drishti::cli::drive::SESSION_ID);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRecord {
    /// The broker's ordinal.
    seq: u64,
    /// The broker's clock, in milliseconds.
    at_ms: u64,
    /// The caller's session.
    session_id: String,
    /// The action, as its `Debug` rendering.
    action: String,
    /// Whether the decision admitted the action.
    allowed: bool,
    /// Whether the broker resolved the caller itself.
    verified: bool,
}

impl AuditRecord {
    /// Whether the broker resolved the caller itself (an authenticated session
    /// or a live registration). `false` marks a record whose tenant, session
    /// and user are only what a forged or retired handle claimed: it is kept
    /// under the tenant it names, as evidence, and is not that tenant acting.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// let who = session(&mut String::new(), "t")?;
    /// assert!(broker_over(log.sink()).register_command_bar(who).is_err());
    /// // The session is authenticated, so the denial names a verified caller.
    /// assert!(log.recent("t", 1)?.remove(0).verified());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn verified(&self) -> bool {
        self.verified
    }

    /// The broker's ordinal.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// let broker = broker_over(log.sink());
    /// for _ in 0..2 {
    ///     assert!(broker.register_command_bar(session(&mut String::new(), "t")?).is_err());
    /// }
    /// let seqs: Vec<u64> = log.recent("t", 9)?.iter().map(|record| record.seq()).collect();
    /// assert_eq!(seqs, [1, 0]); // newest first
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The broker's clock when it decided, in milliseconds.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// assert!(broker_over(log.sink()).register_command_bar(session(&mut String::new(), "t")?).is_err());
    /// // The frozen broker's clock reads 1,000 ms.
    /// assert_eq!(log.recent("t", 1)?.remove(0).at_ms(), 1_000);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn at_ms(&self) -> u64 {
        self.at_ms
    }

    /// The caller's session.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{SESSION_ID, broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// let who = session(&mut String::new(), "tenant-b")?;
    /// assert!(broker_over(log.sink()).register_command_bar(who).is_err());
    /// assert_eq!(log.recent("tenant-b", 1)?.remove(0).session_id(), SESSION_ID);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The action, as its `Debug` rendering: `Register(Widget("widget.a"))`.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// let bar = broker_over(log.sink()).register_command_bar(session(&mut String::new(), "t")?);
    /// assert!(bar.is_err());
    /// assert_eq!(log.recent("t", 1)?.remove(0).action(), "Register(CommandBar)");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Whether the decision admitted the action.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{broker_over, session};
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// // The drive broker's grant store grants nothing, so the bar is denied.
    /// let denied = broker_over(log.sink()).register_command_bar(session(&mut String::new(), "t")?);
    /// assert!(denied.is_err() && !log.recent("t", 1)?.remove(0).allowed());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn allowed(&self) -> bool {
        self.allowed
    }
}

/// The broker's durable audit log. Cloning shares the file and the queue.
/// # Examples
/// ```
/// use drishti::native_host::audit_log::AuditLog;
/// let log = AuditLog::open_in_memory(1_024)?;
/// assert_eq!(log.clone().count()?, 0);
/// # Ok::<(), drishti::native_host::audit_log::AuditLogError>(())
/// ```
#[derive(Clone)]
pub struct AuditLog {
    /// The file, the queue and the bound.
    shared: Arc<Shared>,
}

impl std::fmt::Debug for AuditLog {
    /// The connection and the queue do not print.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuditLog")
            .field("capacity", &self.shared.capacity)
            .finish_non_exhaustive()
    }
}

impl AuditLog {
    /// Open (or create) the log at `path` with a queue of `capacity` records.
    ///
    /// # Errors
    ///
    /// [`AuditLogError::Capacity`] for a bound of zero or past
    /// [`MAX_CAPACITY`]; [`AuditLogError::Store`] when the file cannot open,
    /// take WAL, or reach the schema (a newer schema is refused).
    /// # Examples
    /// ```
    /// use drishti::native_host::audit_log::{AuditLog, AuditLogError};
    /// let path = std::env::temp_dir().join("drishti-audit-never-opened.db");
    /// assert_eq!(AuditLog::open(&path, 0).err(), Some(AuditLogError::Capacity(0)));
    /// ```
    pub fn open(path: &Path, capacity: usize) -> Result<Self, AuditLogError> {
        within_capacity(capacity)?;
        let connection = lgwks_deps::sqlite::open(path).map_err(store)?;
        connection.busy_timeout(BUSY_WAIT).map_err(store)?;
        connection
            .pragma_update(None, "fullfsync", true)
            .map_err(store)?;
        // The writer created the file, so the reader opens it; it reads the
        // schema at query time, after `over` has migrated it.
        let reader =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(store)?;
        reader.busy_timeout(BUSY_WAIT).map_err(store)?;
        Self::over(connection, Some(reader), capacity)
    }

    /// Open a log that lives in memory, for hosts that keep no file and for
    /// examples. It shares commits and refuses past `capacity` like a file.
    ///
    /// # Errors
    ///
    /// [`AuditLogError::Capacity`] or [`AuditLogError::Store`], as for
    /// [`AuditLog::open`].
    /// # Examples
    /// ```
    /// use drishti::native_host::audit_log::AuditLog;
    /// assert_eq!(AuditLog::open_in_memory(4)?.count()?, 0);
    /// # Ok::<(), drishti::native_host::audit_log::AuditLogError>(())
    /// ```
    pub fn open_in_memory(capacity: usize) -> Result<Self, AuditLogError> {
        within_capacity(capacity)?;
        Self::over(Connection::open_in_memory().map_err(store)?, None, capacity)
    }

    /// Bring `connection` to the schema and share it, and `reader` when the
    /// file has one, under a `capacity` queue.
    fn over(
        connection: Connection,
        reader: Option<Connection>,
        capacity: usize,
    ) -> Result<Self, AuditLogError> {
        migrate(&connection, SCHEMA_VERSION, &MIGRATIONS).map_err(|error| match error {
            SqliteError::Downgrade { found, wanted } => AuditLogError::Store(format!(
                "audit schema version {found} is newer than this build's {wanted}"
            )),
            other @ (SqliteError::Engine { .. } | _) => store(other),
        })?;
        Ok(Self {
            shared: Arc::new(Shared {
                connection: Mutex::new(connection),
                reader: reader.map(Mutex::new),
                queue: Mutex::new(Queue::default()),
                settled: Condvar::new(),
                capacity,
            }),
        })
    }

    /// The sink a broker is built over: each call keeps one event, durably,
    /// before it answers.
    /// # Examples
    /// ```
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(16)?;
    /// let broker = drishti::cli::drive::broker_over(log.sink());
    /// let who = drishti::cli::drive::session(&mut String::new(), "tenant-a")?;
    /// assert!(broker.register_command_bar(who).is_err()); // denied, and recorded
    /// assert_eq!(log.count()?, 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn sink(&self) -> AuditFn {
        let shared = Arc::clone(&self.shared);
        Arc::new(move |event: &AuditEvent| shared.record(event))
    }

    /// How many records the file holds.
    ///
    /// # Errors
    ///
    /// [`AuditLogError::Store`] when the read fails.
    /// # Examples
    /// ```
    /// use drishti::native_host::audit_log::AuditLog;
    /// assert_eq!(AuditLog::open_in_memory(4)?.count()?, 0);
    /// # Ok::<(), drishti::native_host::audit_log::AuditLogError>(())
    /// ```
    pub fn count(&self) -> Result<u64, AuditLogError> {
        let connection = self.shared.reading();
        let rows: i64 = connection
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .map_err(store)?;
        u64::try_from(rows).map_err(store)
    }

    /// The newest `limit` records (at most [`MAX_RECENT`]) of `tenant_id`,
    /// newest first.
    ///
    /// # Errors
    ///
    /// [`AuditLogError::Store`] when the read fails or a stored ordinal is
    /// negative.
    /// # Examples
    /// ```
    /// use drishti::native_host::audit_log::AuditLog;
    /// let log = AuditLog::open_in_memory(4)?;
    /// assert!(log.recent("tenant-a", 10)?.is_empty());
    /// # Ok::<(), drishti::native_host::audit_log::AuditLogError>(())
    /// ```
    pub fn recent(&self, tenant_id: &str, limit: usize) -> Result<Vec<AuditRecord>, AuditLogError> {
        let limit = i64::try_from(limit.min(MAX_RECENT)).map_err(store)?;
        let connection = self.shared.reading();
        let mut select = connection
            .prepare_cached(
                "SELECT seq, at_ms, session_id, action, allowed, verified FROM audit_events \
                 WHERE tenant_id = ?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(store)?;
        let rows = select
            .query_map(params![tenant_id, limit], |row| {
                let seq = row.get::<_, i64>(0)?;
                let at_ms = row.get::<_, i64>(1)?;
                let session_id = row.get::<_, String>(2)?;
                let action = row.get::<_, String>(3)?;
                let allowed = row.get::<_, bool>(4)?;
                let verified = row.get::<_, bool>(5)?;
                Ok((seq, at_ms, session_id, action, allowed, verified))
            })
            .map_err(store)?;
        let mut found = Vec::new();
        for row in rows {
            let (seq, at_ms, session_id, action, allowed, verified) = row.map_err(store)?;
            found.push(AuditRecord {
                seq: u64::try_from(seq).map_err(store)?,
                at_ms: u64::try_from(at_ms).map_err(store)?,
                session_id,
                action,
                allowed,
                verified,
            });
        }
        Ok(found)
    }
}

/// Unit cases that reach the queue and the connections.
#[cfg(test)]
mod tests;
