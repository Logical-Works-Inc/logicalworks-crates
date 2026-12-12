//! Idle threads for the tests that need a process with many of them.
//!
//! Each thread parks on a bounded one-slot channel nobody sends on, so it stays
//! parked until the gate drops: no sleep and no clock. The count is the caller's
//! to bound; the tests here draw 1 to 512.

use std::error::Error;
use std::sync::mpsc::{RecvError, SyncSender, sync_channel};
use std::thread::JoinHandle;

/// Stack of one idle thread: small, since it only waits.
const STACK_BYTES: usize = 64 * 1024;

/// Idle threads parked until released.
#[derive(Debug)]
pub(crate) struct Parked {
    /// One gate per thread; dropping them releases the threads.
    gates: Vec<SyncSender<()>>,
    /// The threads, joined when released.
    threads: Vec<JoinHandle<()>>,
}

impl Parked {
    /// Park `count` idle threads.
    pub(crate) fn start(count: usize) -> Result<Self, Box<dyn Error>> {
        let mut gates = Vec::new();
        let mut threads = Vec::new();
        for _ in 0..count {
            let (gate, held) = sync_channel::<()>(1);
            threads.push(
                std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn(move || match held.recv() {
                        Ok(()) | Err(RecvError) => {}
                    })?,
            );
            gates.push(gate);
        }
        Ok(Self { gates, threads })
    }

    /// Release every thread and wait for each to end. Every thread is joined
    /// before a panic is reported, so one panicked thread leaves none behind.
    pub(crate) fn release(self) -> Result<(), Box<dyn Error>> {
        drop(self.gates);
        let mut panics: usize = 0;
        let mut first: Option<String> = None;
        for thread in self.threads {
            if let Err(panic) = thread.join() {
                panics = panics.saturating_add(1);
                first.get_or_insert_with(|| format!("{panic:?}"));
            }
        }
        match first {
            None => Ok(()),
            Some(panic) => {
                Err(format!("{panics} idle thread(s) panicked, the first: {panic}").into())
            }
        }
    }
}
