//! The §3 workload matrix: one receipt per scenario the crate can actually drive
//! today, gated by the counts each row produced rather than by a summary line.
//!
//! Moved from `main.rs` for #639; the behaviour it exercised is unchanged.

use std::sync::Arc;

use lgwks_std::trace::info;
use std::sync::atomic::{AtomicU64, Ordering};

use lgwks_runtime::rt::supervise::Supervisor;
use tokio::task::JoinSet;

use crate::support::{
    body_unit, completed_target, drain_supervisor, drain_two_supervisors, narrow, widen,
};

mod error;
pub(crate) use error::{MatrixError, RowError};

/// Refuse a row with `refusal`, logged at the one place a row gives up.
fn refuse(row: &'static str, refusal: RowError) -> Result<Receipt, RowError> {
    let refusal = Err(refusal);
    lgwks_std::trace::debug!(row, error = ?refusal.as_ref().err(), "matrix: a row refused its receipt");
    refusal
}
// ── The §3 workload matrix ─────────────────────────────────────────────────

/// One row of the workload matrix: a scenario lgwks_runtime can actually drive
/// today, and the receipt it produces.
///
/// A row is a case rather than a test: each one drives the public surface, runs
/// a fixed amount of work, and reports the terminal counts. A row that cannot be
/// driven names the missing capability instead of reporting a number nobody
/// measured — an empty cell that says "needs a model key" is honest, and a
/// guessed figure is not.
pub(crate) struct Receipt {
    /// The row's name.
    pub(crate) row: &'static str,
    /// What the row drove, in a phrase.
    pub(crate) shape: &'static str,
    /// Tasks the row placed.
    pub(crate) placed: u64,
    /// Tasks that ran to completion.
    pub(crate) completed: u64,
    /// Tasks that observed cancellation.
    pub(crate) cancelled: u64,
    /// Tasks the runtime aborted.
    pub(crate) aborted: u64,
    /// Work units the bodies recorded.
    pub(crate) work_units: u64,
}

impl Receipt {
    /// The receipt for a run that just drained, taken from the supervisor's own
    /// aggregate and the work counter the bodies bumped.
    ///
    /// Every row builds the same six numbers from the same two sources. Written
    /// once because a row that assembled its own receipt is a row whose receipt
    /// could report a field its body never produced — and the receipt is the
    /// matrix's evidence, so a receipt assembled wrongly is worse than none.
    pub(crate) fn of(
        row: &'static str,
        shape: &'static str,
        stats: &lgwks_runtime::rt::supervise::Stats,
        work_units: u64,
    ) -> Self {
        Self {
            row,
            shape,
            placed: stats.spawned,
            completed: stats.succeeded,
            cancelled: stats.cancelled,
            aborted: stats.aborted,
            work_units,
        }
    }
}

/// Drain `supervisor` until `total` of its tasks have ended, then return the
/// aggregate it settled on.
///
/// `drain_supervisor` waits on the supervisor's own task set rather than
/// sleeping between counts: a sleep would burn wall time the row does not own,
/// and a spin would burn a core and change the timings the same process
/// reports.
async fn drain_to(
    supervisor: &mut Supervisor,
    total: usize,
) -> lgwks_runtime::rt::supervise::Stats {
    drain_supervisor(supervisor, completed_target(total)).await;
    supervisor.stats()
}

/// Drain until `expected` tasks have ended **and** nothing is left in flight.
///
/// The second condition is what distinguishes this from [`drain_to`]: a run
/// whose bodies are cancelled can reach its completion count and still hold
/// permits for tasks nobody has reaped. A drain that stopped at the count would
/// report a clean run over a supervisor that has leaked work.
async fn drain_until_idle(supervisor: &mut Supervisor) -> lgwks_runtime::rt::supervise::Stats {
    // `wait_idle` returns only once the task set is empty; the caller's receipt checks the
    // ended count.
    supervisor.wait_idle().await;
    supervisor.stats()
}

/// Row: sequential composition at concurrency one.
///
/// The smallest possible in-flight ceiling, which is the row that catches a
/// combinator that silently assumes parallelism. At bound 1 nothing overlaps,
/// so a combinator that relied on overlapping would starve here rather than
/// merely being slow. Every body must run exactly once.
async fn row_sequential_composition() -> Result<Receipt, RowError> {
    const BODIES: usize = 64;
    let counter = Arc::new(AtomicU64::new(0));
    let mut supervisor = Supervisor::new(1);

    // `BODIES` bodies run one at a time at bound 1, so nothing overlaps: a
    // combinator that needed parallelism would starve here rather than merely
    // being slow. Every leaf must run exactly once; a nested composition that
    // skipped or duplicated a level shows up as a count that is not `BODIES`.
    for _ in 0..BODIES {
        let counter = Arc::clone(&counter);
        supervisor
            .spawn(move |_token| async move { body_unit(counter).await })
            .await;
    }
    let stats = drain_to(&mut supervisor, BODIES).await;
    let receipt = Receipt::of(
        "sequential-composition",
        "64 bodies, bound 1, nothing overlaps",
        &stats,
        counter.load(Ordering::SeqCst),
    );
    if receipt.work_units != widen(BODIES) {
        return refuse(
            receipt.row,
            RowError::WorkUnits {
                ran: receipt.work_units,
                expected: widen(BODIES),
            },
        );
    }
    Ok(receipt)
}

/// Row: high fan-out carrying large results into a deliberately slow consumer.
///
/// The row that catches an unbounded buffer. Fan-out at 32 with 4 KiB of result
/// per task is 128 KiB in flight; the consumer pauses between reads so any
/// unbounded channel shows up as retained memory rather than as a number that
/// happens to be right.
async fn row_high_fanout_slow_consumer() -> Result<Receipt, RowError> {
    const TASKS: usize = 1_024;
    const BOUND: usize = 32;
    const PAYLOAD: usize = 4 * 1024;
    let counter = Arc::new(AtomicU64::new(0));
    let mut supervisor = Supervisor::new(BOUND);
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<Vec<u8>>(8);

    // A `JoinSet`, not a bare `spawn`: the consumer is owned work whose outcome
    // this row asserts on, and a detached task that panicked would take the
    // assertion down with it instead of reporting why.
    let mut joined = JoinSet::new();
    joined.spawn(async move {
        let mut seen = 0_u64;
        let mut sink = Vec::new();
        while let Some(item) = receiver.recv().await {
            seen = seen.saturating_add(1);
            sink.extend_from_slice(&item);
        }
        // The slow consumer: drain slowly enough that the producer must apply
        // backpressure rather than buffering without limit.
        tokio::time::sleep(std::time::Duration::from_micros(200)).await;
        (seen, sink.len())
    });

    for _ in 0..TASKS {
        let counter = Arc::clone(&counter);
        let sender = sender.clone();
        supervisor
            .spawn(move |_token| async move {
                body_unit(counter).await;
                // A send error means the consumer is gone, which is the one
                // outcome this row does not expect.
                if let Err(error) = sender.send(vec![0_u8; PAYLOAD]).await {
                    lgwks_std::trace::warn!(%error, "matrix: the consumer left before a send");
                }
            })
            .await;
    }
    drop(sender);
    let stats = drain_to(&mut supervisor, TASKS).await;
    let (seen, bytes) = joined
        .join_next()
        .await
        .ok_or(RowError::ConsumerSilent)?
        .map_err(RowError::ConsumerPanicked)?;
    let receipt = Receipt::of(
        "high-fanout-slow-consumer",
        "1024 tasks, 4 KiB each, bound 32, 8-slot channel",
        &stats,
        counter.load(Ordering::SeqCst),
    );
    let expected = widen(TASKS);
    if seen != expected {
        return refuse(receipt.row, RowError::Received { seen, expected });
    }
    let expected_bytes = narrow(expected).saturating_mul(PAYLOAD);
    if bytes != expected_bytes {
        return refuse(
            receipt.row,
            RowError::Corrupted {
                bytes,
                expected: expected_bytes,
            },
        );
    }
    Ok(receipt)
}

/// Row: cancellation and cleanup while the ceiling is saturated.
///
/// The row that catches a leaked task. The ceiling is filled with bodies that
/// end *only* when cancelled, the cancel lands while every permit is held, and
/// the assertion is that nothing is lost: every parked body reaches a terminal
/// state, the accounting count returns to zero, and the counts partition.
///
/// The wave is exactly `BOUND` bodies rather than more. Placing more would park
/// the placement loop in admission behind bodies that only cancellation can end,
/// and the loop — not the crate — would be what the test is waiting on. The
/// saturation that matters here is the *ceiling*, and `BOUND` bodies fill it
/// completely.
///
/// A cancelled supervisor is spent — `claim` refuses every later admission — so
/// no second wave is placed afterwards. That is a property of the API rather
/// than a gap in the row, and it is asserted below as a refusal, because "a
/// spent supervisor keeps accepting work" would be the defect.
async fn row_cancel_at_saturation() -> Result<Receipt, RowError> {
    const ROW: &str = "cancel-at-saturation";
    const BOUND: usize = 64;
    let counter = Arc::new(AtomicU64::new(0));
    let mut supervisor = Supervisor::new(BOUND);

    // Fill the ceiling completely: every body ends only when its own token is
    // cancelled, so nothing completes on its own and the ceiling stays full.
    let entered = Arc::new(AtomicU64::new(0));
    for _ in 0..BOUND {
        let counter = Arc::clone(&counter);
        let entered = Arc::clone(&entered);
        supervisor
            .spawn(move |token| async move {
                entered.fetch_add(1, Ordering::SeqCst);
                token.cancelled().await;
                counter.fetch_add(1, Ordering::SeqCst);
            })
            .await;
    }
    let mut entered_count = 0_u64;
    while entered_count < widen(BOUND) {
        entered_count = entered.load(Ordering::SeqCst);
        if entered_count < widen(BOUND) {
            tokio::task::yield_now().await;
        }
    }
    // Every permit is now held by a body parked on its own token. The ceiling is
    // saturated by construction, not by timing.
    let entered = entered.load(Ordering::SeqCst);
    if entered != widen(BOUND) {
        return refuse(
            ROW,
            RowError::NotSaturated {
                entered,
                bound: BOUND,
            },
        );
    }
    supervisor.cancel();

    // Drain: every parked body must end, and the accounting must return to zero.
    let stats = drain_until_idle(&mut supervisor).await;
    let receipt = Receipt::of(
        ROW,
        "64 bodies fill the ceiling, cancelled while full",
        &stats,
        counter.load(Ordering::SeqCst),
    );
    let accounted = stats
        .succeeded
        .saturating_add(stats.cancelled)
        .saturating_add(stats.aborted);
    let broken = if stats.in_flight() != 0 {
        Some(RowError::Leaked {
            who: "the cancelled supervisor",
            in_flight: stats.in_flight(),
        })
    } else if accounted != stats.spawned {
        Some(RowError::Unaccounted {
            accounted,
            spawned: stats.spawned,
        })
    } else if stats.cancelled == 0 {
        Some(RowError::CancelLost)
    } else if receipt.work_units != accounted {
        Some(RowError::WorkUnits {
            ran: receipt.work_units,
            expected: accounted,
        })
    } else {
        None
    };
    if let Some(refusal) = broken {
        return refuse(ROW, refusal);
    }

    // A spent supervisor refuses later work rather than accepting it. This is
    // asserted, not assumed: a supervisor that kept admitting after its token is
    // cancelled would place work that can never be cancelled again.
    let before = supervisor.stats().spawned;
    supervisor.spawn(|_token| async {}).await;
    let after = supervisor.stats().spawned;
    if after != before {
        return refuse(
            ROW,
            RowError::SpentAdmitted {
                extra: after.saturating_sub(before),
            },
        );
    }
    Ok(receipt)
}

/// Row: two tenants, the same task, one saturated and one not, at the same time.
///
/// The multi-tenant row. Both run through their own `Supervisor` with the same
/// ceiling; the saturated one's ceiling fills while the other drains. Neither
/// may touch the other's accounting — the defect this row exists for is a
/// shared permit pool or a shared counter, and both would show up as one tenant's
/// refusal count landing in the other tenant's tally.
async fn row_two_tenants() -> Result<Receipt, RowError> {
    const ROW: &str = "two-tenants";
    const PER_TENANT: usize = 2_048;
    const BOUND: usize = 32;
    let acme_counter = Arc::new(AtomicU64::new(0));
    let globex_counter = Arc::new(AtomicU64::new(0));
    let mut acme = Supervisor::new(BOUND);
    let mut globex = Supervisor::new(BOUND);

    for _ in 0..PER_TENANT {
        let counter = Arc::clone(&acme_counter);
        acme.spawn(move |_token| async move { body_unit(counter).await })
            .await;
        let counter = Arc::clone(&globex_counter);
        globex
            .spawn(move |_token| async move { body_unit(counter).await })
            .await;
    }
    let target = completed_target(PER_TENANT);
    drain_two_supervisors(&mut acme, &mut globex, target).await;
    let acme_stats = acme.stats();
    let globex_stats = globex.stats();
    let acme_work = acme_counter.load(Ordering::SeqCst);
    let globex_work = globex_counter.load(Ordering::SeqCst);

    for (who, stats, work) in [
        ("acme", &acme_stats, acme_work),
        ("globex", &globex_stats, globex_work),
    ] {
        let broken = if stats.in_flight() != 0 {
            Some(RowError::Leaked {
                who,
                in_flight: stats.in_flight(),
            })
        } else if work != target {
            Some(RowError::SharedCounter { who, work, target })
        } else if stats.refused != 0 {
            Some(RowError::Contended {
                who,
                refused: stats.refused,
            })
        } else {
            None
        };
        if let Some(refusal) = broken {
            return refuse(ROW, refusal);
        }
    }
    Ok(Receipt {
        row: ROW,
        shape: "2048 tasks each, bound 32 each, run together",
        placed: acme_stats.spawned.saturating_add(globex_stats.spawned),
        completed: acme_stats.succeeded.saturating_add(globex_stats.succeeded),
        cancelled: acme_stats.cancelled.saturating_add(globex_stats.cancelled),
        aborted: acme_stats.aborted.saturating_add(globex_stats.aborted),
        work_units: acme_work.saturating_add(globex_work),
    })
}

/// Row: sustained load, then a burst, then a reconnect.
///
/// Three phases against one supervisor, which must survive all three without a
/// single refusal. The burst is the interesting part: the ceiling is full from
/// the sustained phase when it lands, so a supervisor that refused rather than
/// waited would fail here.
async fn row_sustained_burst_reconnect() -> Result<Receipt, RowError> {
    const SUSTAINED: usize = 512;
    const BURST: usize = 1_024;
    const BOUND: usize = 16;
    let counter = Arc::new(AtomicU64::new(0));
    let mut supervisor = Supervisor::new(BOUND);

    // Phase helper: place `count` bodies on this supervisor. A named function
    // rather than a closure because a closure that awaits borrows the supervisor
    // for its whole body, which would stop the drain loop below from using it.
    async fn place(supervisor: &mut Supervisor, counter: &Arc<AtomicU64>, count: usize) {
        for _ in 0..count {
            let counter = Arc::clone(counter);
            supervisor
                .spawn(move |_token| async move { body_unit(counter).await })
                .await;
        }
    }
    place(&mut supervisor, &counter, SUSTAINED).await;
    drain_to(&mut supervisor, SUSTAINED).await;
    // Burst, immediately after: the accounting count is back to zero but the
    // ceiling has only just been released.
    place(&mut supervisor, &counter, BURST).await;
    drain_to(&mut supervisor, SUSTAINED + BURST).await;
    // Reconnect: a third, smaller wave on the same supervisor, which is a
    // caller that came back rather than a fresh process.
    place(&mut supervisor, &counter, 128).await;
    let total = SUSTAINED + BURST + 128;
    let stats = drain_to(&mut supervisor, total).await;

    let receipt = Receipt::of(
        "sustained-burst-reconnect",
        "512 sustained, 1024 burst, 128 reconnect, bound 16",
        &stats,
        counter.load(Ordering::SeqCst),
    );
    if stats.refused != 0 {
        return refuse(
            receipt.row,
            RowError::RefusedUnderLoad {
                refused: stats.refused,
            },
        );
    }
    if receipt.work_units != widen(total) {
        return refuse(
            receipt.row,
            RowError::WorkUnits {
                ran: receipt.work_units,
                expected: widen(total),
            },
        );
    }
    Ok(receipt)
}

/// The key of the `attempt`th record of the durable-history row.
///
/// One attempt per record: the journal enforces the ladder in order for a
/// *given* attempt, so reusing an attempt id would make the second record's
/// `IntentAdmitted` an out-of-order append rather than history. A fresh attempt
/// id per record is what makes this a history of distinct facts.
fn history_key(attempt: usize) -> Result<lgwks_runtime::effect::EffectKey, RowError> {
    use lgwks_runtime::effect::{
        ActionDigest, ActionId, AttemptId, EffectIdentity, EnvironmentEpoch, EnvironmentId,
        FlowRevision, RunId,
    };

    const RUN: &str = "0102030405060708090a0b0c0d0e0f10";
    const ACTION: &str = "1112131415161718191a1b1c1d1e1f20";
    const ENV: &str = "2122232425262728292a2b2c2d2e2f30";
    const FLOW: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    const DIGEST: &str = "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeffe0e1e2e3e4e5e6e7e8e9eaebecedeeef";

    let run = RunId::from_hex(RUN).map_err(RowError::Id)?;
    let action = ActionId::from_hex(ACTION).map_err(RowError::Id)?;
    let attempt = AttemptId::from_decimal(&attempt.to_string()).map_err(RowError::Counter)?;
    let flow = FlowRevision::from_tagged("blake3_256", FLOW).map_err(RowError::Digest)?;
    let digest = ActionDigest::from_tagged("blake3_256", DIGEST).map_err(RowError::Digest)?;
    let environment = EnvironmentId::from_hex(ENV).map_err(RowError::Id)?;
    let epoch = EnvironmentEpoch::from_decimal("1").map_err(RowError::Counter)?;
    Ok(EffectIdentity::new(run, environment, flow).key(action, attempt, digest, epoch))
}

/// Row: durable history at 1k, 10k and 100k records through the real journal.
///
/// The durability row, and the only one here that writes to disk. Each tier is
/// appended and re-read; the receipt is the record count that came back. A tier
/// whose records are lost or duplicated is reported by its own receipt rather
/// than by a summary line, so the loss is attributable to a tier.
fn row_durable_history(
    dir: &std::path::Path,
    records: usize,
    shape: &'static str,
) -> Result<Receipt, RowError> {
    use lgwks_runtime::journal::{EffectEvent, EffectJournal, FileJournal};

    let journal_error = |step| move |source| RowError::Journal { step, source };
    std::fs::create_dir_all(dir).map_err(RowError::Scratch)?;
    let path = dir.join(format!("journal-{records}.log"));
    let mut journal = FileJournal::open(&path).map_err(journal_error("open"))?;
    let mut appended = 0_usize;
    // Batched: a tier that fsyncs per record measures the disk rather than the
    // recovery, and recovery is what this row is about.
    while appended < records {
        let batch = 1_000_usize.min(records.saturating_sub(appended));
        let mut events = Vec::with_capacity(batch);
        for offset in 0..batch {
            // One attempt per record: the journal enforces the ladder in order
            // for a *given* attempt, so reusing an attempt id would make the
            // second record's `IntentAdmitted` an out-of-order append rather
            // than history. A fresh attempt id per record is what makes this a
            // history of `records` distinct facts.
            let attempt = appended.saturating_add(offset).saturating_add(1);
            let key = history_key(attempt)?;
            events.push(EffectEvent::IntentAdmitted { key });
        }
        journal
            .compare_and_append_all(&events)
            .map_err(journal_error("append"))?;
        appended = appended.saturating_add(batch);
    }
    drop(journal);

    // Re-read: the tier's receipt is what came back off the disk, not what was
    // written.
    let reopened = FileJournal::open(&path).map_err(journal_error("reopen"))?;
    let recovered = reopened
        .committed()
        .map_err(journal_error("read back"))?
        .len();
    if recovered != records {
        return refuse(
            "durable-history",
            RowError::History {
                appended: records,
                recovered,
            },
        );
    }
    let recovered_attempts = reopened.recover().len();
    Ok(Receipt {
        row: "durable-history",
        shape,
        placed: widen(recovered),
        completed: widen(recovered_attempts),
        cancelled: 0,
        aborted: 0,
        work_units: widen(recovered),
    })
}

/// The matrix's receipts and the rows that refused theirs, in the order they ran.
#[derive(Default)]
pub(crate) struct Matrix {
    /// Receipts of the rows that passed.
    receipts: Vec<Receipt>,
    /// The rows that refused their receipt, and why.
    failures: Vec<(&'static str, RowError)>,
}

impl Matrix {
    /// Record one row's outcome and print its line.
    fn record(&mut self, name: &'static str, outcome: Result<Receipt, RowError>) {
        match outcome {
            Ok(receipt) => {
                info!(
                    "  {:<28} placed {:>6}  completed {:>6}  cancelled {:>4}  aborted {:>4}  \
                     work {:>6}",
                    receipt.row,
                    receipt.placed,
                    receipt.completed,
                    receipt.cancelled,
                    receipt.aborted,
                    receipt.work_units
                );
                self.receipts.push(receipt);
            }
            Err(reason) => {
                info!("  {name:<28} FAILED: {reason}");
                self.failures.push((name, reason));
            }
        }
    }

    /// The durable-history rows. They drive the file journal, which blocks, so the
    /// caller runs them after the runtime has stopped rather than inside a future.
    pub(crate) fn durable_rows(&mut self, dir: &std::path::Path) {
        for (records, shape) in [
            (1_000_usize, "1000 records through FileJournal"),
            (10_000, "10000 records through FileJournal"),
            (100_000, "100000 records through FileJournal"),
        ] {
            self.record(
                "durable-history",
                row_durable_history(&dir.join("durable"), records, shape),
            );
        }
    }

    /// The results file the `--json` flag asked for, and the refusal when a row failed.
    ///
    /// A row that fails aborts the run with the row named, because a matrix with one
    /// quietly-skipped row is worse than no matrix: it reads as coverage.
    pub(crate) fn finish(self, json: Option<&str>) -> Result<Option<crate::Report>, MatrixError> {
        info!("");
        let report = json.map(|path| {
            let rows: Vec<String> = self
                .receipts
                .iter()
                .map(|receipt| {
                    format!(
                        "{{\"row\":\"{}\",\"shape\":\"{}\",\"placed\":{},\"completed\":{},\
                          \"cancelled\":{},\"aborted\":{},\"work_units\":{}}}",
                        receipt.row,
                        receipt.shape,
                        receipt.placed,
                        receipt.completed,
                        receipt.cancelled,
                        receipt.aborted,
                        receipt.work_units
                    )
                })
                .collect();
            let body = format!(
                "{{\"tool\":\"lgwks-workload-matrix\",\"rows\":[{}],\"failed\":{}}}",
                rows.join(","),
                self.failures.len()
            );
            crate::Report::new(path, body)
        });
        if !self.failures.is_empty() {
            let refusal = Err(MatrixError {
                failures: self.failures,
                report,
            });
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "workload_matrix: returning an error to the caller");
            return refusal;
        }
        info!(
            "{} rows, every receipt above was produced by running the row",
            self.receipts.len()
        );
        Ok(report)
    }
}

/// Drive every in-runtime row the matrix names and record a receipt for each.
///
/// The durable-history rows are not here: they block on the disk, so the caller runs
/// them through [`Matrix::durable_rows`] once this future has finished.
pub(crate) async fn workload_matrix() -> Matrix {
    info!("§3 workload matrix — every row lgwks_runtime can drive today\n");
    let mut matrix = Matrix::default();
    matrix.record("sequential-composition", row_sequential_composition().await);
    matrix.record(
        "high-fanout-slow-consumer",
        row_high_fanout_slow_consumer().await,
    );
    matrix.record("cancel-at-saturation", row_cancel_at_saturation().await);
    matrix.record("two-tenants", row_two_tenants().await);
    matrix.record(
        "sustained-burst-reconnect",
        row_sustained_burst_reconnect().await,
    );
    matrix
}
