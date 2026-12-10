//! Seeded replay of the infallible version 7 rule (INV-ID-4, #851).
//!
//! One seed draws every clock reading (forward, the same millisecond, a step
//! backwards, a clock before 1970 read as zero, a reading past 48 bits) and
//! whether the OS gave entropy for each identifier. Whatever was drawn, every
//! identifier must be a version 7 value strictly greater, as a value and as
//! text, than the one before it, until the stamp is pinned at its 48-bit
//! ceiling; an identifier issued without entropy must carry the random field
//! of the one before it and nothing new. The same seed gives the same trace.

use std::collections::BTreeSet;
use std::thread;

use super::Uuid;
use super::v7::V7State;
use crate::seeded::Seeded;

/// The seeds the sweeps replay: the estate's one named table.
const SEEDS: [u64; 4] = crate::seeded::SWEEP_SEEDS;

/// Identifiers issued per seed.
const PER_SEED: usize = 16_384;

/// The mixing constant of the trace fold: the 64-bit FNV-1a prime.
const FNV_PRIME: u64 = 1_099_511_628_211;

/// The trace's starting value: the 64-bit FNV-1a offset basis.
const FNV_BASIS: u64 = 14_695_981_039_346_656_037;

/// The largest 48-bit stamp.
const MAX_MS: u64 = 0xFFFF_FFFF_FFFF;

/// The largest value of the 12-bit counter.
const COUNTER_MAX: u16 = 0x0FFF;

/// A clock reading well inside the 48-bit range: late 2023.
const BASE_MS: u64 = 1_700_000_000_000;

/// Threads that share the live process-wide generator.
const THREADS: usize = 100;

/// Identifiers each thread issues from the live generator.
const PER_THREAD: usize = 1_000;

/// The stamp of an issued value, read from its first six bytes.
fn stamp(id: Uuid) -> u64 {
    let [ts0, ts1, ts2, ts3, ts4, ts5, ..] = *id.as_bytes();
    u64::from_be_bytes([0, 0, ts0, ts1, ts2, ts3, ts4, ts5])
}

/// The 12-bit counter of an issued value.
fn counter(id: Uuid) -> u16 {
    let [_, _, _, _, _, _, high, low, ..] = *id.as_bytes();
    u16::from_be_bytes([high & 0x0f, low])
}

/// The variant byte and the random field: bytes 8 to 15.
fn random_field(id: Uuid) -> [u8; 8] {
    let [_, _, _, _, _, _, _, _, r0, r1, r2, r3, r4, r5, r6, r7] = *id.as_bytes();
    [r0, r1, r2, r3, r4, r5, r6, r7]
}

/// Ten bytes of entropy, one per stream word.
fn draw_entropy(stream: &mut Seeded) -> [u8; 10] {
    let [a0, a1, a2, a3, a4, a5, a6, a7] = stream.next_u64().to_le_bytes();
    let [b0, b1, ..] = stream.next_u64().to_le_bytes();
    [a0, a1, a2, a3, a4, a5, a6, a7, b0, b1]
}

/// The next clock reading: mostly forward, sometimes the same millisecond, a
/// step back, a clock before 1970 (read as zero), or a reading past 48 bits.
fn draw_clock(stream: &mut Seeded, now: u64) -> u64 {
    match stream.next_u64().rem_euclid(64) {
        0 => 0,
        1 => MAX_MS.saturating_add(stream.next_u64().rem_euclid(1_000).saturating_add(1)),
        2..=9 => now.saturating_sub(stream.next_u64().rem_euclid(5_000)),
        10..=31 => now,
        _ => now.saturating_add(stream.next_u64().rem_euclid(3)),
    }
}

/// One issue's inputs: the clock reading and the entropy, `None` where the OS
/// refused it.
type Draw = (u64, Option<[u8; 10]>);

/// The `PER_SEED` clock readings and entropy reads `seed` draws. Without
/// `ceiling_draws` a reading past 48 bits is replaced by the clock.
fn draws(seed: u64, ceiling_draws: bool) -> Vec<Draw> {
    let mut stream = Seeded::from_seed(seed);
    let mut clock = BASE_MS;
    let mut drawn_all = Vec::with_capacity(PER_SEED);
    for _ in 0..PER_SEED {
        let drawn = draw_clock(&mut stream, clock);
        let reading = if !ceiling_draws && drawn > MAX_MS {
            clock
        } else {
            drawn
        };
        if reading <= MAX_MS && reading > clock {
            clock = reading;
        }
        let entropy = (stream.next_u64().rem_euclid(3) != 0).then(|| draw_entropy(&mut stream));
        drawn_all.push((reading, entropy));
    }
    drawn_all
}

/// Folds the sixteen bytes of one identifier into the trace.
fn fold_id(trace: &mut u64, bytes: &[u8; 16]) {
    for byte in bytes {
        *trace = trace.wrapping_mul(FNV_PRIME).wrapping_add(u64::from(*byte));
    }
}

/// The trace the documented clamped rule gives for `draws`, computed with no
/// code of the generator: an independent oracle for the replay.
///
/// The rule as `V7Generator::now_v7` documents it: a refused read carries the
/// last random field with a zero counter seed; a reading at or before the last
/// stamp steps the counter, and a spent counter borrows the next millisecond;
/// a later reading takes its stamp with the seed; past 48 bits the stamp pins
/// at the largest, where the counter climbs to 4,095 and holds.
fn model_trace(draws: &[Draw]) -> u64 {
    let mut last: Option<(u64, u16)> = None;
    let mut tail = [0_u8; 8];
    let mut trace = FNV_BASIS;
    for &(now, entropy) in draws {
        let [e0, e1, r0, r1, r2, r3, r4, r5, r6, r7] = match entropy {
            Some(drawn) => drawn,
            None => {
                let [t0, t1, t2, t3, t4, t5, t6, t7] = tail;
                [0, 0, t0, t1, t2, t3, t4, t5, t6, t7]
            }
        };
        let seed = u16::from_be_bytes([e0, e1]) & 0x07FF;
        let stepped = match last {
            Some((stamp, count)) if now <= stamp => {
                if count < COUNTER_MAX {
                    Some((stamp, count.saturating_add(1)))
                } else if stamp < MAX_MS {
                    Some((stamp.saturating_add(1), seed))
                } else {
                    None
                }
            }
            _ if now > MAX_MS => None,
            _ => Some((now, seed)),
        };
        let (stamp, count) = match (stepped, last) {
            (Some(position), _) => position,
            (None, Some((MAX_MS, count))) => (MAX_MS, count.saturating_add(1).min(COUNTER_MAX)),
            (None, _) => (MAX_MS, seed),
        };
        last = Some((stamp, count));
        tail = [r0, r1, r2, r3, r4, r5, r6, r7];
        let random = u64::from_be_bytes(tail) & 0x3FFF_FFFF_FFFF_FFFF;
        let value = (u128::from(stamp) << 80)
            | (0x7_u128 << 76)
            | (u128::from(count) << 64)
            | (0b10_u128 << 62)
            | u128::from(random);
        fold_id(&mut trace, &value.to_be_bytes());
    }
    trace
}

/// Issues `PER_SEED` identifiers under `seed`'s clock and entropy and checks
/// every one against the rule; returns the trace of every issued value.
/// Without `ceiling_draws` a reading past 48 bits is replaced by the clock.
fn replay(seed: u64, ceiling_draws: bool) -> u64 {
    let mut generator = V7State::new();
    let mut trace = FNV_BASIS;
    let mut previous: Option<Uuid> = None;
    for (step, (reading, entropy)) in draws(seed, ceiling_draws).into_iter().enumerate() {
        let id = generator.issue_clamped(reading, entropy);
        assert_eq!(id.version(), Some(7), "seed {seed} step {step}");
        if let Some(before) = previous {
            let pinned = stamp(before) == MAX_MS && counter(before) == COUNTER_MAX;
            if !pinned {
                assert!(id > before, "seed {seed} step {step}: {id} after {before}");
                assert!(
                    id.to_string() > before.to_string(),
                    "seed {seed} step {step}"
                );
            }
            if entropy.is_none() {
                assert_eq!(
                    random_field(id),
                    random_field(before),
                    "seed {seed} step {step}: no entropy, no new random field"
                );
            }
        }
        fold_id(&mut trace, id.as_bytes());
        previous = Some(id);
    }
    trace
}

#[test]
fn every_seed_issues_strictly_increasing_ids_whatever_the_clock_and_entropy_do() {
    for seed in SEEDS {
        replay(seed, false);
    }
}

#[test]
fn readings_past_forty_eight_bits_pin_the_stamp_and_never_refuse() {
    for seed in SEEDS {
        replay(seed, true);
    }
}

#[test]
fn the_same_seed_replays_to_the_same_trace_and_seeds_diverge() {
    let [first, second, ..] = SEEDS;
    for seed in SEEDS {
        assert_eq!(
            replay(seed, true),
            model_trace(&draws(seed, true)),
            "seed {seed}: the generator's trace is the documented rule's"
        );
    }
    assert_ne!(replay(first, true), replay(second, true));
}

#[test]
fn a_first_id_without_entropy_is_the_clock_with_a_zero_counter_and_field() {
    let mut generator = V7State::new();
    let id = generator.issue_clamped(BASE_MS, None);
    assert_eq!((stamp(id), counter(id)), (BASE_MS, 0));
    assert_eq!(random_field(id), [0x80, 0, 0, 0, 0, 0, 0, 0]);
    let next = generator.issue_clamped(BASE_MS, None);
    assert_eq!((stamp(next), counter(next)), (BASE_MS, 1));
    assert!(next > id);
}

#[test]
fn at_the_ceiling_the_counter_climbs_to_its_maximum_and_holds() {
    let mut generator = V7State::new();
    let mut seen = Vec::new();
    for _ in 0..usize::from(COUNTER_MAX).saturating_add(64) {
        seen.push(generator.issue_clamped(MAX_MS.saturating_add(1), Some([0; 10])));
    }
    let counters: Vec<u16> = seen.iter().map(|id| counter(*id)).collect();
    assert!(seen.iter().all(|id| stamp(*id) == MAX_MS));
    assert_eq!(counters.first(), Some(&0));
    assert!(
        counters
            .windows(2)
            .all(|pair| matches!(pair, [earlier, later] if later >= earlier))
    );
    assert_eq!(counters.last(), Some(&COUNTER_MAX));
}

#[test]
fn a_hundred_threads_on_the_live_generator_never_repeat_and_each_sees_order() {
    // One caller-owned generator, shared by every thread (ADR 0119): the order
    // is the generator's, so the threads that need one order share one.
    let generator = super::V7Generator::new();
    let generator = &generator;
    let per_thread: Vec<Option<Vec<Uuid>>> = thread::scope(|scope| {
        // Every thread is spawned before the first is joined, so all of them
        // contend for the generator at once.
        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            handles.push(scope.spawn(move || {
                (0..PER_THREAD)
                    .map(|_| generator.now_v7())
                    .collect::<Vec<Uuid>>()
            }));
        }
        let mut joined = Vec::with_capacity(THREADS);
        for handle in handles {
            joined.push(handle.join().ok());
        }
        joined
    });
    assert!(
        per_thread.iter().all(Option::is_some),
        "a thread issuing ids panicked"
    );
    let mut all = BTreeSet::new();
    for mine in per_thread.into_iter().flatten() {
        assert!(
            mine.windows(2)
                .all(|pair| matches!(pair, [earlier, later] if later > earlier)),
            "a thread saw its own ids out of order"
        );
        all.extend(mine);
    }
    assert_eq!(
        all.len(),
        THREADS.saturating_mul(PER_THREAD),
        "an id repeated"
    );
}
