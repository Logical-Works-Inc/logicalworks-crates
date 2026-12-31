//! Seats that rest, and takes that wait only so long. The oracle is the submitter
//! (one answer for each job) and a plain queue for the mailbox.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lgwks_std::seeded::Seeded;

use super::{Apart, LAST_TRIES, Reports, Seat, replace_dead};
use crate::cell::Mailbox;
use crate::cell::host::sim_supervisor::{Act, Bench, Counter, SimFailed, broke};
use crate::cell::mailbox::Taken;

/// `value` in the width asked for.
fn sized<T: TryFrom<u64>>(value: u64) -> Result<T, SimFailed> {
    match T::try_from(value) {
        Ok(sized) => Ok(sized),
        Err(_too_wide) => broke("a drawn number does not fit"),
    }
}

/// The seat of worker `worker` at the desk of `bench`, dropped as a thread leaves it:
/// `refused` is zero for a worker that died, else the refusals in a row.
fn leave(bench: Option<&Bench>, worker: usize, refused: u32, reports: &Reports<Counter>) {
    drop(Seat {
        worker,
        desk: bench.map(Bench::desk),
        spent: None,
        refused,
        reports: Arc::clone(reports),
    });
}

/// Catches a supervisor that sits out a refused desk's pause before it replaces another
/// desk's dead worker, whether the death is queued already or arrives during the pause.
/// The pause here outlasts any test, so only the end of the supervisor's queue ends it.
#[test]
fn sim_a_resting_seat_holds_up_no_dead_neighbour() -> Result<(), SimFailed> {
    for late in [false, true] {
        let (refused, dead) = (Bench::new(), Bench::new());
        let resting = refused.post("resting", Act::Bump)?;
        let orphaned = dead.post("orphaned", Act::Bump)?;
        refused.mailbox.close();
        dead.mailbox.close();
        let reports = Arc::new(Mailbox::new(2));
        leave(Some(&refused), 0, 9, &reports);
        if !late {
            leave(Some(&dead), 1, 0, &reports);
        }
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let endless = |_refused| Duration::MAX;
                replace_dead(&reports, vec![None, None], endless)
            });
            if late {
                leave(Some(&dead), 1, 0, &reports);
            }
            let heard = orphaned.wait_blocking()?.status();
            let early = resting.is_settled();
            reports.close();
            if heard != 200 || early {
                return broke("the dead worker was not replaced, or the pause was cut short");
            }
            if resting.wait_blocking()?.status() != 503 {
                return broke("a seat that rested to the end left its queue unanswered");
            }
            Ok(())
        })?;
        let crashes = |bench: &Bench| bench.core.panicked.load(Ordering::Relaxed);
        if (crashes(&refused), crashes(&dead)) != (0, 1) {
            return broke("a refusal was counted as a crash, or a crash was not");
        }
    }
    Ok(())
}

/// Catches a seat lost or served twice when dead, refused and finished seats of open and
/// closed hosts are all in the supervisor's queue at once: it must end, every job hears
/// one answer, and no desk is left holding its host.
#[test]
fn sim_every_seat_in_a_mixed_storm_answers_its_queue() -> Result<(), SimFailed> {
    for seed in 0..24_u64 {
        let mut stream = Seeded::from_seed(seed);
        let count = sized::<usize>(stream.below(12)? + 1)?;
        let reports = Arc::new(Mailbox::new(count));
        let mut desks = Vec::new();
        for worker in 0..count {
            let bench = Bench::new();
            let finished = stream.below(5)? == 0;
            let refused = match stream.below(5)? {
                4 => LAST_TRIES,
                few => sized(few)?,
            };
            let closed = stream.below(3)? == 0;
            let mut jobs = Vec::new();
            if !finished {
                for _ in 0..=stream.below(6)? {
                    jobs.push(bench.post("t", Act::Bump)?);
                }
            }
            bench.core.closed.store(closed, Ordering::Release);
            bench.mailbox.close();
            leave((!finished).then_some(&bench), worker, refused, &reports);
            let status = if closed && refused == LAST_TRIES {
                503
            } else {
                200
            };
            let crashes = u64::from(!finished && refused == 0);
            desks.push((bench, jobs, status, crashes));
        }
        let threads = (0..count).map(|_| None).collect();
        let short = |_refused| Duration::from_millis(1);
        if !replace_dead(&reports, threads, short).unfreed.is_empty() {
            return broke("a payload came from a seat that had none");
        }
        for (bench, jobs, status, crashes) in desks {
            for job in jobs {
                if !job.is_settled() || job.wait_blocking()?.status() != status {
                    return broke("a job was left unanswered, or got the wrong status");
                }
            }
            if bench.core.panicked.load(Ordering::Relaxed) != crashes
                || Arc::strong_count(&bench.core) != 1
            {
                return broke("a crash was miscounted, or a desk was left behind");
            }
        }
    }
    Ok(())
}

/// Catches a desk that frees what a payload's drop raised, or a close that loses a payload,
/// frees one twice, or lets one that never ends keep it or a neighbour. A payload is a
/// number here: how many more its drop raises, one from the other.
#[test]
fn sim_a_chain_of_payloads_keeps_no_desk_and_no_close() -> Result<(), SimFailed> {
    for seed in 0..512_u64 {
        let mut stream = Seeded::from_seed(seed);
        let exhausted = stream.below(4)? == 0;
        let mut apart = Apart {
            aside: Vec::new(),
            unfreed: Vec::new(),
        };
        let (mut ended, mut endless) = (0_usize, 0_usize);
        let count = sized::<usize>(stream.below(40)? + 1)?;
        for _ in 0..count {
            let links = match stream.below(5)? {
                0 => u64::MAX,
                1 => u64::from(LAST_TRIES) - 1,
                few => few - 2,
            };
            endless += usize::from(links == u64::MAX);
            // The handler's own payload, freed by the desk's next thread.
            if apart.next(Some(links), &mut 0, true, true) != Some(links) {
                return broke("a desk did not free what its last panic carried");
            }
            let raised = links.checked_sub(1);
            ended += usize::from(raised.is_none());
            if apart.next(raised, &mut 1, true, true).is_some() {
                return broke("a desk was kept from serving by a chain");
            }
        }
        let (mut spent, mut tries, mut ran, mut starts) = (None, 0_u32, true, 0_usize);
        while let Some(links) = apart.next(spent, &mut tries, false, ran) {
            tries += 1;
            starts += 1;
            ran = !exhausted;
            spent = if exhausted {
                Some(links)
            } else {
                links.checked_sub(1)
            };
            ended += usize::from(spent.is_none());
        }
        let left = apart.aside.len() + apart.unfreed.len();
        if ended + left != count || (!exhausted && left != endless) {
            return broke("a payload was lost, or one that ends was given up");
        }
        if starts > sized::<usize>(u64::from(LAST_TRIES))? * if exhausted { 1 } else { count } {
            return broke("a close tried for longer than its bound");
        }
    }
    Ok(())
}

/// Catches a taker with a patience, however vast, that sleeps through a push, an answer
/// or the close. A wake it missed under the endless patience hangs the test.
#[test]
fn sim_a_patient_take_is_woken_by_whatever_arrives() -> Result<(), SimFailed> {
    let patience = [Duration::from_secs(60), Duration::MAX];
    for round in 0..300_u32 {
        let pick = usize::from(round % 2 == 0);
        let patience = patience.get(pick).copied();
        let mailbox = Mailbox::new(1);
        let (heard, wanted) = std::thread::scope(|scope| {
            let taker = scope.spawn(|| mailbox.take_within(patience));
            for _ in 0..round % 7 {
                std::thread::yield_now();
            }
            let wanted = match round % 3 {
                0 => mailbox.try_push(round).map(|()| Taken::Job(round, 0)),
                1 => mailbox
                    .push_within(round, Duration::ZERO)
                    .map(|()| Taken::Job(round, 0)),
                _ => {
                    mailbox.close();
                    Ok(Taken::Drained)
                }
            };
            (taker.join(), wanted)
        });
        let (Ok(heard), Ok(wanted)) = (heard, wanted) else {
            return broke("the taker panicked, or an empty mailbox refused a job");
        };
        if heard? != wanted {
            return broke("the parked taker missed what arrived");
        }
    }
    Ok(())
}

/// Catches a timed take that loses, reorders or repeats a job, forgets the refusals it
/// owes the taker, or calls a closed mailbox drained while jobs are still in it.
#[test]
fn sim_timed_takes_match_a_plain_queue() -> Result<(), SimFailed> {
    for seed in 0..256_u64 {
        let mut stream = Seeded::from_seed(seed);
        let bound = stream.below(4)? + 1;
        let mailbox = Mailbox::new(sized(bound)?);
        let (mut queue, mut full, mut closed) = (VecDeque::new(), 0_u64, false);
        for step in 0..200_u64 {
            match stream.below(16)? {
                0 => {
                    mailbox.close();
                    closed = true;
                }
                1..=8 => {
                    let held = queue.len();
                    let room = !closed && held < sized(bound)?;
                    full += u64::from(!closed && !room);
                    if room {
                        queue.push_back(step);
                    }
                    if mailbox.try_push(step).is_ok() != room {
                        return broke("a push was taken past the bound, or refused within it");
                    }
                }
                choice => {
                    let patience = Duration::from_nanos(u64::from(choice == 9));
                    let wanted = match queue.pop_front() {
                        Some(job) => Taken::Job(job, std::mem::take(&mut full)),
                        None if closed => Taken::Drained,
                        None => Taken::Late,
                    };
                    if mailbox.take_within(Some(patience))? != wanted {
                        return broke("a timed take disagrees with the queue");
                    }
                }
            }
        }
    }
    Ok(())
}
