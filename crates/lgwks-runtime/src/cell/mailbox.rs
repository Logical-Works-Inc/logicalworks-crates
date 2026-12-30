//! A bounded mailbox: submitters push, one worker takes batches or a pool of
//! threads takes one job each.
//!
//! Blocking submitters wait for room on the room bell, the worker waits for
//! work on the work bell, and closing rings both, so no waiter parks past the
//! shutdown. The bound is declared at construction and never grows; only what
//! [`Mailbox::push_over`] adds may pass it. No holder runs user code under the
//! lock, so a poisoned lock names a bug in this file and is reported as one,
//! never recovered.
//!
//! Beside the queue is the owed lane, which the bound does not count and which is
//! never full: what a worker owes its own tenants, which it could not wait to queue.
//! It is bounded by who may push there, which [`Mailbox::push_owed`] states.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::CellError;

/// A bounded queue between submitters and one worker.
#[derive(Debug)]
pub(crate) struct Mailbox<J> {
    /// The queued jobs and the closed flag, behind one lock.
    inner: Mutex<Inner<J>>,
    /// Rung when a job is popped: room for a blocked submitter.
    room: Condvar,
    /// Rung when a job is pushed or the mailbox closes: work for the worker.
    work: Condvar,
    /// Jobs the mailbox holds before it refuses.
    bound: usize,
    /// Whether the owed lane holds anything, written under the lock, so a worker
    /// with an empty lane takes no lock to learn it.
    owing: AtomicBool,
    /// Whether an answer waits for room, written under the lock, so a worker nobody
    /// waits on takes no lock between the messages of a batch.
    ///
    /// An answer writes this and then reads `serving`; a worker writes `serving` and
    /// then reads this. Both use one total order (`SeqCst`), so at least one sees the
    /// other, and no answer sleeps beside a place it did not see.
    awaited: AtomicBool,
    /// Jobs of the batch the worker took last that it has not ended. They count
    /// against the bound with the queue. Only the worker writes it.
    serving: AtomicUsize,
}

/// What a mailbox holds.
#[derive(Debug)]
struct Inner<J> {
    /// Queued jobs, in arrival order.
    queue: VecDeque<J>,
    /// Whether the host is shut down: no submitter is admitted, the worker
    /// drains what is queued and then exits.
    closed: bool,
    /// How many takers are parked on the work bell, so a push rings it only when
    /// someone is listening.
    parked: usize,
    /// Pushes refused as full since a counting take last read them.
    full: u64,
    /// Jobs owed whatever the queue holds, in arrival order.
    owed: VecDeque<J>,
    /// The answers waiting for room, oldest first, by the number each drew. Each
    /// outranks a new submission, or a flood of those would take every place that
    /// frees. The threads that feed answers bound it.
    waiting: VecDeque<u64>,
    /// The number the next answer draws.
    drawn: u64,
}

/// Why a push did not queue. The job travels back so the caller decides what
/// its submitter hears.
#[derive(Debug)]
pub(crate) enum PushRefused<J> {
    /// The mailbox is closed.
    Closed(J),
    /// The mailbox is full.
    Full(J),
    /// The mailbox lock is poisoned.
    Poisoned(J),
}

/// What a wait for one job came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Taken<J> {
    /// The oldest job, and how many pushes the full mailbox refused since the last take.
    Job(J, u64),
    /// No job came in time.
    Late,
    /// The mailbox is closed and drained.
    Drained,
}

impl<J> Mailbox<J> {
    /// A mailbox holding at most `bound` jobs, and at least one.
    pub(crate) fn new(bound: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                closed: false,
                parked: 0,
                full: 0,
                owed: VecDeque::new(),
                waiting: VecDeque::new(),
                drawn: 0,
            }),
            room: Condvar::new(),
            work: Condvar::new(),
            bound: bound.max(1),
            owing: AtomicBool::new(false),
            awaited: AtomicBool::new(false),
            serving: AtomicUsize::new(0),
        }
    }

    /// The jobs admitted and not ended: what the bound counts.
    fn held(&self, inner: &Inner<J>) -> usize {
        let serving = self.serving.load(Ordering::SeqCst);
        inner.queue.len().saturating_add(serving)
    }

    /// Lock the mailbox, or `None` when a holder panicked under it.
    fn lock(&self) -> Option<MutexGuard<'_, Inner<J>>> {
        match self.inner.lock() {
            Ok(guard) => Some(guard),
            Err(_) => {
                lgwks_std::trace::warn!("cell: the mailbox lock is poisoned");
                None
            }
        }
    }

    /// Queue `job` without waiting, refusing a full or closed mailbox.
    ///
    /// # Errors
    ///
    /// [`PushRefused`] carrying the job back.
    pub(crate) fn try_push(&self, job: J) -> Result<(), PushRefused<J>> {
        let (mut inner, job) = self.open(job)?;
        let held = self.held(&inner);
        if held.saturating_add(inner.waiting.len()) >= self.bound {
            inner.full = inner.full.saturating_add(1);
            lgwks_std::trace::debug!(held, bound = self.bound, "cell: a push met a full mailbox");
            return Err(PushRefused::Full(job));
        }
        inner.queue.push_back(job);
        self.ring(inner);
        Ok(())
    }

    /// Lock the mailbox for a push of `job`, unless it is closed or poisoned.
    fn open(&self, job: J) -> Result<(MutexGuard<'_, Inner<J>>, J), PushRefused<J>> {
        let Some(inner) = self.lock() else {
            return Err(PushRefused::Poisoned(job));
        };
        if inner.closed {
            lgwks_std::trace::debug!(bound = self.bound, "cell: a push met a closed mailbox");
            return Err(PushRefused::Closed(job));
        }
        Ok((inner, job))
    }

    /// Unlock the mailbox after a push, and wake one taker when any is parked.
    fn ring(&self, inner: MutexGuard<'_, Inner<J>>) {
        let parked = inner.parked > 0;
        drop(inner);
        if parked {
            self.work.notify_one();
        }
    }

    /// Queue `job`, waiting at most `patience` for room, behind the answers that came
    /// before it and ahead of every new submission.
    ///
    /// # Errors
    ///
    /// [`PushRefused`] carrying the job back.
    pub(super) fn push_within(&self, job: J, patience: Duration) -> Result<(), PushRefused<J>> {
        let Some(mut inner) = self.lock() else {
            lgwks_std::trace::debug!(bound = self.bound, "cell: an answer met a poisoned mailbox");
            return Err(PushRefused::Poisoned(job));
        };
        let began = Instant::now();
        let mine = inner.drawn;
        inner.drawn = inner.drawn.wrapping_add(1);
        inner.waiting.push_back(mine);
        self.awaited.store(true, Ordering::SeqCst);
        loop {
            if inner.closed {
                self.wait_ends(&mut inner, mine);
                lgwks_std::trace::debug!(
                    bound = self.bound,
                    "cell: an answer met a closed mailbox"
                );
                return Err(PushRefused::Closed(job));
            }
            if inner.waiting.front() == Some(&mine) && self.held(&inner) < self.bound {
                self.wait_ends(&mut inner, mine);
                inner.queue.push_back(job);
                drop(inner);
                self.work.notify_one();
                return Ok(());
            }
            let left = patience.saturating_sub(began.elapsed());
            if left.is_zero() {
                self.wait_ends(&mut inner, mine);
                inner.full = inner.full.saturating_add(1);
                lgwks_std::trace::debug!(bound = self.bound, "cell: no room came for an answer");
                return Err(PushRefused::Full(job));
            }
            inner = match self.room.wait_timeout(inner, left) {
                Ok((woke, _timed_out)) => woke,
                Err(_) => {
                    lgwks_std::trace::warn!(
                        bound = self.bound,
                        "cell: the mailbox broke under a waiting answer"
                    );
                    return Err(PushRefused::Poisoned(job));
                }
            };
        }
    }

    /// The answer that drew `mine` waits no more. The next in line looks again, since
    /// it may have slept through a bell while it was not the first.
    fn wait_ends(&self, inner: &mut Inner<J>, mine: u64) {
        inner.waiting.retain(|drawn| *drawn != mine);
        let more = !inner.waiting.is_empty();
        self.awaited.store(more, Ordering::SeqCst);
        if more {
            self.room.notify_all();
        }
    }

    /// Give back the places of the batch in service but for the `left` jobs not yet
    /// served. A worker calls it after each job, or a long batch would keep an answer
    /// out however fast the worker goes. It takes the lock only when an answer waits.
    pub(super) fn make_room(&self, left: usize) {
        self.serving.fetch_min(left, Ordering::SeqCst);
        if !self.awaited.load(Ordering::SeqCst) {
            return;
        }
        // Taken and let go, so the bell cannot fall between an answer's look and its
        // sleep.
        if let Some(inner) = self.lock() {
            drop(inner);
            self.room.notify_all();
        }
    }

    /// Queue `job` whatever the queue holds, behind all that is there. It counts
    /// against the bound, so nothing else is queued until the queue is below it.
    ///
    /// It is for the refusal a pool sends for a lost answer or a command it did not run,
    /// which must reach its tenant in that answer's place. Each brings the permit of its effect, kept until the
    /// worker takes it, so the pools' ceilings bound how many there are.
    ///
    /// # Errors
    ///
    /// [`PushRefused::Closed`] or [`PushRefused::Poisoned`], carrying the job back.
    pub(super) fn push_over(&self, job: J) -> Result<(), PushRefused<J>> {
        self.push_unbounded(job, |inner, job| inner.queue.push_back(job))
    }

    /// Queue `job` on the owed lane, which is never full.
    ///
    /// Its bound is its caller's: a worker stops at [`MAX_OWED`](super::MAX_OWED) for
    /// one tenant.
    ///
    /// # Errors
    ///
    /// [`PushRefused::Closed`] or [`PushRefused::Poisoned`], carrying the job back.
    pub(super) fn push_owed(&self, job: J) -> Result<(), PushRefused<J>> {
        self.push_unbounded(job, |inner, job| {
            inner.owed.push_back(job);
            self.owing.store(true, Ordering::Release);
        })
    }

    /// `put` `job` where the bound does not refuse it, unless the mailbox is closed.
    fn push_unbounded(
        &self,
        job: J,
        put: impl FnOnce(&mut Inner<J>, J),
    ) -> Result<(), PushRefused<J>> {
        let (mut inner, job) = self.open(job)?;
        put(&mut inner, job);
        self.ring(inner);
        Ok(())
    }

    /// Take the oldest job of the owed lane, if there is one.
    pub(super) fn take_owed(&self) -> Option<J> {
        if !self.owing.load(Ordering::Acquire) {
            return None;
        }
        let mut inner = self.lock()?;
        let job = inner.owed.pop_front();
        self.owing.store(!inner.owed.is_empty(), Ordering::Release);
        job
    }

    /// Whether an answer waits for room, for a sim that must act once one does.
    #[cfg(test)]
    pub(super) fn is_awaited(&self) -> bool {
        self.lock().is_some_and(|inner| !inner.waiting.is_empty())
    }

    /// Whether the owed lane holds anything, for a sim of what goes there.
    #[cfg(test)]
    pub(super) fn is_owing(&self) -> bool {
        self.owing.load(Ordering::Acquire)
    }

    /// Whether the mailbox is closed, for a sim that must act once it is.
    #[cfg(test)]
    pub(super) fn is_closed(&self) -> bool {
        self.lock().is_some_and(|inner| inner.closed)
    }

    /// Queue `job`, waiting for room, refusing only a closed mailbox.
    /// Simulation-gated: the only caller is the waiting submit.
    ///
    /// # Errors
    ///
    /// [`CellError::Closed`] when the host shut down while the submitter
    /// waited, [`CellError::Poisoned`] on a poisoned lock.
    #[cfg(test)]
    pub(super) fn push_blocking(&self, job: J) -> Result<(), CellError> {
        let Some(mut inner) = self.lock() else {
            lgwks_std::trace::debug!(
                bound = self.bound,
                "cell: a waiting push met a poisoned mailbox"
            );
            return Err(CellError::Poisoned { what: "mailbox" });
        };
        loop {
            if inner.closed {
                lgwks_std::trace::debug!(
                    bound = self.bound,
                    "cell: a waiting push met a closed mailbox"
                );
                return Err(CellError::Closed);
            }
            if self.held(&inner) < self.bound {
                inner.queue.push_back(job);
                drop(inner);
                self.work.notify_one();
                return Ok(());
            }
            inner = match self.room.wait(inner) {
                Ok(woke) => woke,
                Err(_) => {
                    lgwks_std::trace::warn!(
                        bound = self.bound,
                        "cell: the mailbox broke under a waiting push"
                    );
                    return Err(CellError::Poisoned { what: "mailbox" });
                }
            };
        }
    }

    /// Move every queued job into `batch`, which the worker hands back empty
    /// once it has served the last one, waiting while there are none; `false`
    /// once the closed mailbox has drained. `true` with an empty batch says that
    /// only the owed lane holds work. One lock per batch rather than
    /// per job; the bound counts the batch in service with the queue, so at
    /// most `bound` jobs are ever admitted and unanswered.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] on a poisoned lock.
    pub(super) fn take_batch(&self, batch: &mut VecDeque<J>) -> Result<bool, CellError> {
        let Some(mut inner) = self.lock() else {
            lgwks_std::trace::warn!(bound = self.bound, "cell: a worker met a poisoned mailbox");
            return Err(CellError::Poisoned { what: "mailbox" });
        };
        self.serving.store(0, Ordering::SeqCst);
        self.room.notify_all();
        loop {
            if !inner.queue.is_empty() {
                core::mem::swap(&mut inner.queue, batch);
                self.serving.store(batch.len(), Ordering::SeqCst);
                return Ok(true);
            }
            if !inner.owed.is_empty() {
                return Ok(true);
            }
            if inner.closed {
                return Ok(false);
            }
            inner = self.park(inner, None)?;
        }
    }

    /// Take the oldest job, waiting while there are none; `None` once the closed
    /// mailbox has drained. For a pool of takers, each serving one job at a time,
    /// so the bound counts only what is queued.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] on a poisoned lock.
    pub(crate) fn take_one(&self) -> Result<Option<J>, CellError> {
        Ok(self.take_one_counted()?.map(|(job, _full)| job))
    }

    /// [`Mailbox::take_one`], with how many pushes the full mailbox refused since
    /// the last take, read under the same lock. A refusal is seen by a full
    /// mailbox, so a later take always follows it and none goes unreported.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] on a poisoned lock.
    pub(crate) fn take_one_counted(&self) -> Result<Option<(J, u64)>, CellError> {
        Ok(match self.take_within(None)? {
            Taken::Job(job, full) => Some((job, full)),
            Taken::Late | Taken::Drained => None,
        })
    }

    /// Take the oldest job, waiting at most `patience` while there are none, or as
    /// long as it takes with `None`. A job already queued is taken whatever the patience.
    ///
    /// # Errors
    ///
    /// [`CellError::Poisoned`] on a poisoned lock.
    pub(super) fn take_within(&self, patience: Option<Duration>) -> Result<Taken<J>, CellError> {
        let ends = patience.and_then(|patience| Instant::now().checked_add(patience));
        let Some(mut inner) = self.lock() else {
            lgwks_std::trace::warn!(bound = self.bound, "cell: a taker met a poisoned mailbox");
            return Err(CellError::Poisoned { what: "mailbox" });
        };
        loop {
            if let Some(job) = inner.queue.pop_front() {
                return Ok(Taken::Job(job, core::mem::take(&mut inner.full)));
            }
            if inner.closed {
                return Ok(Taken::Drained);
            }
            let left = ends.map(|ends| ends.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return Ok(Taken::Late);
            }
            inner = self.park(inner, left)?;
        }
    }

    /// Wait on the work bell, at most `left` when that is given, counted as parked while
    /// waiting. A taker rechecks the queue under the lock on waking, so a ring it missed
    /// cannot strand a job.
    fn park<'lock>(
        &self,
        mut inner: MutexGuard<'lock, Inner<J>>,
        left: Option<Duration>,
    ) -> Result<MutexGuard<'lock, Inner<J>>, CellError> {
        inner.parked = inner.parked.saturating_add(1);
        let broke = |error: &dyn std::fmt::Display| {
            lgwks_std::trace::warn!(%error, "cell: the mailbox broke under a parked taker");
            CellError::Poisoned { what: "mailbox" }
        };
        let mut woke = match left {
            Some(left) => {
                let woke = self.work.wait_timeout(inner, left);
                woke.map_err(|error| broke(&error))?.0
            }
            None => self.work.wait(inner).map_err(|error| broke(&error))?,
        };
        woke.parked = woke.parked.saturating_sub(1);
        Ok(woke)
    }

    /// Refuse every later submitter and wake every waiter; queued jobs still
    /// drain.
    pub(crate) fn close(&self) {
        if let Some(mut inner) = self.lock() {
            inner.closed = true;
        }
        self.room.notify_all();
        self.work.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long an answer may wait here. One that passes never waits so long.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// Catches a timed take that leaves a queued job, that never gives up, or that waits
    /// on a closed mailbox.
    #[test]
    fn a_timed_take_prefers_a_job_then_gives_up_then_sees_the_close() -> Result<(), CellError> {
        let mailbox = Mailbox::new(1);
        assert!(mailbox.try_push(7).is_ok(), "there is room");
        assert!(mailbox.try_push(8).is_err(), "it is full");
        assert_eq!(mailbox.take_within(Some(Duration::ZERO))?, Taken::Job(7, 1));
        for patience in [Duration::ZERO, Duration::from_millis(1)] {
            assert_eq!(mailbox.take_within(Some(patience))?, Taken::Late);
        }
        mailbox.close();
        for patience in [Some(Duration::ZERO), Some(PATIENCE), None] {
            assert_eq!(mailbox.take_within(patience)?, Taken::Drained);
        }
        Ok(())
    }

    /// Catches a flood of submissions taking each place that frees, while an answer
    /// that came first waits out its patience.
    #[test]
    fn a_waiting_answer_is_queued_before_any_newer_submission() -> Result<(), CellError> {
        for _ in 0..200 {
            let mailbox = Mailbox::new(1);
            assert!(mailbox.try_push("first").is_ok());
            let flooding = AtomicBool::new(true);
            let mut batch = VecDeque::new();
            let next = std::thread::scope(|scope| -> Result<Option<&str>, CellError> {
                scope.spawn(|| assert!(mailbox.push_within("answer", PATIENCE).is_ok()));
                while !mailbox.is_awaited() {
                    std::thread::yield_now();
                }
                scope.spawn(|| {
                    while flooding.load(Ordering::Acquire) {
                        if mailbox.try_push("flood").is_ok() {
                            return;
                        }
                    }
                });
                mailbox.take_batch(&mut batch)?;
                batch.clear();
                mailbox.take_batch(&mut batch)?;
                flooding.store(false, Ordering::Release);
                Ok(batch.pop_front())
            })?;
            assert_eq!(next, Some("answer"));
        }
        Ok(())
    }

    /// Catches a batch that keeps the places of the jobs it has served, one that gives
    /// back more than those, and a lost answer's refusal heard out of its place.
    #[test]
    fn a_batch_makes_room_as_it_goes_and_a_lost_answer_keeps_its_place() -> Result<(), CellError> {
        let mailbox = Mailbox::new(3);
        for job in [0, 1, 2] {
            assert!(mailbox.try_push(job).is_ok());
        }
        let mut batch = VecDeque::new();
        assert!(mailbox.take_batch(&mut batch)?);
        batch.clear();
        std::thread::scope(|scope| {
            let waits = scope.spawn(|| mailbox.push_within(3, PATIENCE));
            while !mailbox.is_awaited() {
                std::thread::yield_now();
            }
            mailbox.make_room(2);
            assert!(matches!(waits.join(), Ok(Ok(()))));
        });
        assert!(
            matches!(mailbox.try_push(4), Err(PushRefused::Full(4))),
            "one job served is one place"
        );
        for lost in [5, 6] {
            assert!(mailbox.push_over(lost).is_ok(), "past the bound");
        }
        assert!(mailbox.take_batch(&mut batch)?);
        assert_eq!(batch, [3, 5, 6]);
        Ok(())
    }

    /// Catches room that a batch has made and an answer cannot see, because nobody
    /// waited when it was made: the answer is lost beside free places.
    #[test]
    fn room_a_batch_made_before_an_answer_came_is_seen() -> Result<(), CellError> {
        let mailbox = Mailbox::new(3);
        for job in [0, 1, 2] {
            assert!(mailbox.try_push(job).is_ok());
        }
        let mut batch = VecDeque::new();
        assert!(mailbox.take_batch(&mut batch)?);
        assert!(mailbox.push_within(3, Duration::ZERO).is_err(), "all held");
        mailbox.make_room(1);
        for job in [4, 5] {
            assert!(mailbox.push_within(job, Duration::ZERO).is_ok());
        }
        assert!(mailbox.push_within(6, Duration::ZERO).is_err(), "no more");
        Ok(())
    }

    /// Catches an answer that takes the place an older one has waited for.
    #[test]
    fn answers_get_room_in_the_order_they_came() -> Result<(), CellError> {
        for _ in 0..200 {
            let mailbox = Mailbox::new(1);
            assert!(mailbox.try_push("first").is_ok());
            let mut batch = VecDeque::new();
            assert!(mailbox.take_batch(&mut batch)?);
            std::thread::scope(|scope| {
                let waits = scope.spawn(|| mailbox.push_within("older", PATIENCE));
                while !mailbox.is_awaited() {
                    std::thread::yield_now();
                }
                mailbox.make_room(0);
                assert!(mailbox.push_within("newer", Duration::ZERO).is_err());
                assert!(matches!(waits.join(), Ok(Ok(()))));
            });
        }
        Ok(())
    }

    /// Catches a refusal refused for want of room, one queued on a closed mailbox,
    /// where its handler could go on for ever, and an answer that outwaits a close.
    #[test]
    fn the_owed_lane_is_never_full_and_closes_with_the_mailbox() -> Result<(), CellError> {
        let mailbox = Mailbox::new(1);
        assert!(mailbox.try_push(0).is_ok());
        assert!(matches!(
            mailbox.push_within(1, Duration::ZERO),
            Err(PushRefused::Full(1))
        ));
        for owed in 2..100 {
            assert!(mailbox.push_owed(owed).is_ok());
        }
        std::thread::scope(|scope| {
            let waits = scope.spawn(|| mailbox.push_within(100, PATIENCE));
            while !mailbox.is_awaited() {
                std::thread::yield_now();
            }
            mailbox.close();
            assert!(matches!(waits.join(), Ok(Err(PushRefused::Closed(100)))));
        });
        assert!(matches!(
            mailbox.push_owed(101),
            Err(PushRefused::Closed(101))
        ));
        let mut batch = VecDeque::new();
        assert!(mailbox.take_batch(&mut batch)?);
        assert_eq!(batch, [0]);
        batch.clear();
        assert!(mailbox.take_batch(&mut batch)?, "the lane still holds work");
        let owed: Vec<i32> = std::iter::from_fn(|| mailbox.take_owed()).collect();
        assert_eq!(owed, (2..100).collect::<Vec<_>>());
        assert!(!mailbox.take_batch(&mut batch)?, "closed and drained");
        Ok(())
    }
}
