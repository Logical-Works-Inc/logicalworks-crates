//! The allocation counter every rig shares, held to what a reader of a published
//! allocation number believes: a window counts what the code inside it allocated,
//! nothing from before it or after it, and agrees with the allocator's own books.
//!
//! `bench/src/alloc_count.rs` is a module of the rigs, included by path, so this
//! file includes it the same way and installs the same global allocator. The
//! oracle is `lgwks_deps::stats_alloc::INSTRUMENTED_SYSTEM`, the allocator's own
//! totals, read outside the windows. The tests take one lock so no other test of
//! this process opens a window at the same time, and every figure is the least of
//! several runs of the same window: an allocation from a thread this file does not
//! own (the harness reporting another test) can only add to a window, never take
//! away, so the least is the work itself.

#[path = "../src/alloc_count.rs"]
mod alloc_count;

use std::hint::black_box;
use std::sync::Mutex;

use lgwks_deps::stats_alloc::INSTRUMENTED_SYSTEM;

/// What a test fails with.
type TestResult = Result<(), String>;

/// Held by a test for its whole length, so windows of two tests never overlap.
static SERIAL: Mutex<()> = Mutex::new(());

/// The two rooms of buffers the two-window test fills.
type Rooms = (Vec<Box<[u8]>>, Vec<Box<[u8]>>);

/// How many times a window is run, to see past noise from outside this file.
const ATTEMPTS: usize = 8;

/// A failure as the message a test fails with.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A seeded stream of buffer sizes in `1..=700`.
#[derive(Clone)]
struct Sizes(u64);

impl Sizes {
    /// The next size.
    fn next_size(&mut self) -> Result<usize, String> {
        self.0 = self.0.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ (self.0 >> 32) ^ 0x2545;
        let low = self.0.checked_rem(700).ok_or("an empty range")?;
        usize::try_from(low.saturating_add(1)).map_err(text)
    }
}

/// `(allocations, bytes)` as the allocator's own books count them, a realloc being
/// one allocation.
fn books() -> Result<(u64, u64), String> {
    let stats = INSTRUMENTED_SYSTEM.stats();
    let allocations =
        u64::try_from(stats.allocations.saturating_add(stats.reallocations)).map_err(text)?;
    let bytes = u64::try_from(stats.bytes_allocated).map_err(text)?;
    Ok((allocations, bytes))
}

/// The least counts any of [`ATTEMPTS`] windows read for `work`, each window
/// opened on totals just reset, with `prepare` run before it opens.
fn measure<T>(
    mut prepare: impl FnMut() -> T,
    mut work: impl FnMut(&mut T) -> Result<(), String>,
) -> Result<(u64, u64), String> {
    let mut least = (u64::MAX, u64::MAX);
    for _ in 0..ATTEMPTS {
        let mut state = prepare();
        alloc_count::reset();
        alloc_count::start();
        let outcome = work(&mut state);
        alloc_count::stop();
        outcome?;
        let (allocs, bytes) = alloc_count::snapshot();
        black_box(&state);
        least = (least.0.min(allocs), least.1.min(bytes));
    }
    alloc_count::reset();
    Ok(least)
}

/// `count` boxed buffers of the sizes `sizes` draws, pushed into `room`, which
/// the caller sized before the window; the bytes they asked for.
fn buffers(sizes: &mut Sizes, count: usize, room: &mut Vec<Box<[u8]>>) -> Result<u64, String> {
    let mut bytes = 0_u64;
    for _ in 0..count {
        let size = sizes.next_size()?;
        bytes = bytes.saturating_add(u64::try_from(size).map_err(text)?);
        room.push(vec![7_u8; size].into_boxed_slice());
    }
    Ok(bytes)
}

/// What `count` buffers drawn from a copy of `sizes` ask for in all.
fn asked(sizes: &Sizes, count: usize) -> Result<u64, String> {
    let mut copy = sizes.clone();
    let mut total = 0_u64;
    for _ in 0..count {
        total = total.saturating_add(u64::try_from(copy.next_size()?).map_err(text)?);
    }
    Ok(total)
}

/// A window around seeded work, with allocations on both sides of it: the counter
/// holds exactly the work inside, the allocator's books hold all three, a second
/// window adds to the first, a stray stop adds nothing, and a reset reads zero.
#[test]
fn sim_a_window_holds_exactly_what_was_allocated_inside_it() -> TestResult {
    let _only = SERIAL.lock().map_err(text)?;
    let mut sizes = Sizes(0xA110_C001);
    for round in 0..40_usize {
        let before = sizes.next_size()?.min(40);
        let inside = sizes.next_size()?.min(60);
        let after = sizes.next_size()?.min(40);
        let inside_sizes = sizes.clone();
        let inside_bytes = asked(&inside_sizes, inside)?;
        let inside_count = u64::try_from(inside).map_err(text)?;

        alloc_count::reset();
        assert_eq!(alloc_count::snapshot(), (0, 0), "round {round}: a reset left counts");
        let counted = measure(
            || Vec::with_capacity(inside),
            |room: &mut Vec<Box<[u8]>>| buffers(&mut inside_sizes.clone(), inside, room).map(drop),
        )?;
        assert_eq!(
            counted,
            (inside_count, inside_bytes),
            "round {round}: the window did not hold exactly its own {inside} buffers"
        );

        // The same work with work on both sides: the allocator's books see all of
        // it, the window sees only its middle, and both are at least the work.
        let mut room_before: Vec<Box<[u8]>> = Vec::with_capacity(before);
        let mut room_inside: Vec<Box<[u8]>> = Vec::with_capacity(inside);
        let mut room_after: Vec<Box<[u8]>> = Vec::with_capacity(after);
        alloc_count::reset();
        let outer_start = books()?;
        let bytes_before = buffers(&mut sizes, before, &mut room_before)?;
        alloc_count::start();
        let bytes_inside = buffers(&mut sizes, inside, &mut room_inside)?;
        alloc_count::stop();
        let bytes_after = buffers(&mut sizes, after, &mut room_after)?;
        let outer_end = books()?;
        black_box((&room_before, &room_inside, &room_after));
        let (window_allocs, window_bytes) = alloc_count::snapshot();
        let all_count =
            u64::try_from(before.saturating_add(inside).saturating_add(after)).map_err(text)?;
        let all_bytes = bytes_before.saturating_add(bytes_inside).saturating_add(bytes_after);
        let (outer_allocs, outer_bytes) = (
            outer_end.0.saturating_sub(outer_start.0),
            outer_end.1.saturating_sub(outer_start.1),
        );
        assert!(
            window_allocs >= inside_count && window_bytes >= bytes_inside,
            "round {round}: the window lost allocations: {window_allocs} and {window_bytes}"
        );
        assert!(
            outer_allocs >= all_count && outer_bytes >= all_bytes,
            "round {round}: the allocator's books are short of the work done"
        );
        assert!(
            window_allocs <= outer_allocs.saturating_sub(
                u64::try_from(before.saturating_add(after)).map_err(text)?
            ) && window_bytes <= outer_bytes.saturating_sub(bytes_before.saturating_add(bytes_after)),
            "round {round}: the window counted work done outside it: {window_allocs} of {outer_allocs}"
        );
    }
    alloc_count::reset();
    assert_eq!(alloc_count::snapshot(), (0, 0), "the last reset left counts");
    Ok(())
}

/// Two windows add, and closing a window that is not open adds nothing: the
/// second window's work lands on top of the first's, and stray stops change
/// neither total.
#[test]
fn sim_a_second_window_adds_to_the_first_and_a_stray_stop_adds_nothing() -> TestResult {
    let _only = SERIAL.lock().map_err(text)?;
    let mut sizes = Sizes(0xA110_C003);
    for round in 0..12_usize {
        let first = sizes.next_size()?.min(30);
        let second = sizes.next_size()?.min(30);
        let first_sizes = sizes.clone();
        for _ in 0..first {
            sizes.next_size()?;
        }
        let second_sizes = sizes.clone();
        let want = (
            u64::try_from(first.saturating_add(second)).map_err(text)?,
            asked(&first_sizes, first)?.saturating_add(asked(&second_sizes, second)?),
        );
        let counted = measure(
            || (Vec::with_capacity(first), Vec::with_capacity(second)),
            |rooms: &mut Rooms| {
                // `measure` opened the first window; close it, then add a second.
                buffers(&mut first_sizes.clone(), first, &mut rooms.0)?;
                alloc_count::stop();
                alloc_count::start();
                buffers(&mut second_sizes.clone(), second, &mut rooms.1)?;
                alloc_count::stop();
                alloc_count::stop();
                alloc_count::stop();
                Ok(())
            },
        )?;
        assert_eq!(
            counted, want,
            "round {round}: two windows of {first} and {second} buffers, and stray stops"
        );
    }
    Ok(())
}

/// The arithmetic of the allocator paths a rig meets: a plain allocation is one
/// and its size, a zeroed one the same, a growing realloc is one more and the
/// bytes it grew by, a shrinking realloc is one more and no bytes, and an empty
/// window reads zero.
#[test]
fn sim_realloc_counts_once_and_adds_the_growth_not_the_new_size() -> TestResult {
    let _only = SERIAL.lock().map_err(text)?;
    assert_eq!(measure(|| (), |&mut ()| Ok(()))?, (0, 0), "an empty window read something");
    assert_eq!(
        measure(
            || (),
            |&mut ()| {
                let zeroed = black_box(vec![0_u8; 4096]);
                black_box(&zeroed);
                Ok(())
            }
        )?,
        (1, 4096),
        "a zeroed allocation is one allocation of its size"
    );
    assert_eq!(
        measure(
            || (),
            |&mut ()| {
                let mut growing: Vec<u8> = Vec::with_capacity(16);
                growing.reserve_exact(1000);
                black_box(&growing);
                Ok(())
            }
        )?,
        (2, 1000),
        "16 bytes then a grow to 1000 is two allocations and 1000 bytes in all"
    );
    assert_eq!(
        measure(
            || Vec::<u8>::with_capacity(1000),
            |growing| {
                growing.shrink_to(8);
                Ok(())
            }
        )?,
        (1, 0),
        "a shrink is one realloc and grew nothing"
    );
    Ok(())
}

/// A tick that fans work out to threads is measured whole: the workers' own
/// allocations are in the window, and a window opened again later does not carry
/// the first one's counts.
#[test]
fn sim_worker_threads_inside_a_window_are_counted_and_a_reopened_one_is_not_stale() -> TestResult {
    let _only = SERIAL.lock().map_err(text)?;
    let seeds = [0xA110_C100_u64, 0xA110_C101, 0xA110_C102, 0xA110_C103];
    let each = 25_usize;
    let mut wanted_bytes = 0_u64;
    for seed in seeds {
        wanted_bytes = wanted_bytes.saturating_add(asked(&Sizes(seed), each)?);
    }
    let (allocs, bytes) = measure(
        || seeds.iter().map(|_| Vec::with_capacity(each)).collect::<Vec<Vec<Box<[u8]>>>>(),
        |rooms| {
            let results: Vec<Result<u64, String>> = std::thread::scope(|scope| {
                let handles: Vec<_> = rooms
                    .iter_mut()
                    .zip(seeds)
                    .map(|(room, seed)| scope.spawn(move || buffers(&mut Sizes(seed), each, room)))
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle
                            .join()
                            .map_err(|payload| format!("a worker panicked: {payload:?}"))?
                    })
                    .collect()
            });
            results.into_iter().try_for_each(|result| result.map(drop))
        },
    )?;
    let wanted = u64::try_from(seeds.len().saturating_mul(each)).map_err(text)?;
    assert!(
        allocs >= wanted && bytes >= wanted_bytes,
        "the window missed its workers: {allocs} allocations and {bytes} bytes for at least {wanted} and {wanted_bytes}"
    );

    // Opening a window again starts from the allocator's totals of that moment:
    // the first window's work is not counted a second time.
    let later = Sizes(0xA110_C200);
    let counted = measure(
        || Vec::with_capacity(3),
        |room: &mut Vec<Box<[u8]>>| buffers(&mut later.clone(), 3, room).map(drop),
    )?;
    assert_eq!(counted, (3, asked(&later, 3)?), "the reopened window carried the first window's counts");
    Ok(())
}
