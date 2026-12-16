//! The allocation counter every rig in this directory shares.
//!
//! One copy, included by path from both roots, for the same reason
//! `crates/lgwks-runtime/tests/sim/seed.rs` exists once: two copies of an instrument
//! that produces published numbers is two instruments, and a reader comparing
//! two rigs would be comparing two different measurements under one name.
//!
//! # What it is for, and what it is not
//!
//! Timing alone says a tick is slow; it does not say what the tick spent its
//! time on. This counts allocations, so the hot path's allocation model is a
//! measured number rather than an inference from reading `Box::new` in a source
//! file.
//!
//! Two counters, because they answer different questions: the count is what the
//! work pays, and the bytes say whether those allocations are small handovers or
//! large buffers.
//!
//! # Windows, and what the counter costs
//!
//! The estate's allocator (`lgwks_deps::stats_alloc`) counts on every
//! allocation path for the whole process; it has no off switch, and a relaxed
//! atomic add per allocation is **not free**. Timed rounds therefore carry that
//! cost, equally for every rig. A window is a read of the allocator's totals at
//! [`start`] and at [`stop`]: the difference is what the window allocated, and
//! the windows are only opened between phases, never inside one. A realloc
//! counts once and adds the bytes it grew by, not the new size.

use std::alloc::System;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use lgwks_deps::stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};

/// The process's global allocator: `System` behind the estate's counting edge,
/// which owns the `GlobalAlloc` impl so this file holds no unsafe code.
#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Allocations counted inside closed windows since the last [`reset`].
static ALLOCS: AtomicU64 = AtomicU64::new(0);

/// Bytes allocated across those windows.
static BYTES: AtomicU64 = AtomicU64::new(0);

/// The allocator's own allocation total when the open window began.
static MARK_ALLOCS: AtomicU64 = AtomicU64::new(0);

/// The allocator's own byte total when the open window began.
static MARK_BYTES: AtomicU64 = AtomicU64::new(0);

/// Whether a window is open. Relaxed: windows open and close between
/// measurement phases only.
static OPEN: AtomicBool = AtomicBool::new(false);

/// `value` as `u64`, byte by byte: no cast, no allocation.
fn widen(value: usize) -> u64 {
    let mut total = 0_u64;
    for &byte in value.to_le_bytes().iter().rev() {
        total = (total << 8) | u64::from(byte);
    }
    total
}

/// `(allocations, bytes)` the allocator has counted since the process began.
/// A realloc is one allocation and adds the bytes it grew by.
fn lifetime() -> (u64, u64) {
    let stats = ALLOCATOR.stats();
    (
        widen(stats.allocations.saturating_add(stats.reallocations)),
        widen(stats.bytes_allocated),
    )
}

/// Open a counting window.
pub(crate) fn start() {
    let (allocs, bytes) = lifetime();
    MARK_ALLOCS.store(allocs, Ordering::Relaxed);
    MARK_BYTES.store(bytes, Ordering::Relaxed);
    OPEN.store(true, Ordering::Relaxed);
}

/// Close the open window and add what it counted to the totals.
pub(crate) fn stop() {
    if OPEN.swap(false, Ordering::Relaxed) {
        let (allocs, bytes) = lifetime();
        ALLOCS.fetch_add(
            allocs.saturating_sub(MARK_ALLOCS.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
        BYTES.fetch_add(
            bytes.saturating_sub(MARK_BYTES.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
    }
}

/// Zero both totals, so a rig can read a window of its own.
pub(crate) fn reset() {
    ALLOCS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
}

/// `(allocations, bytes)` counted in closed windows so far.
#[must_use]
pub(crate) fn snapshot() -> (u64, u64) {
    (
        ALLOCS.load(Ordering::Relaxed),
        BYTES.load(Ordering::Relaxed),
    )
}
