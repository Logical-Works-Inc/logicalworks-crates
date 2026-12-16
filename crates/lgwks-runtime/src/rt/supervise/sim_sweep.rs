#![cfg(test)]
//! The adoption sweep in a process with many idle threads (#1253).
//!
//! `start_holding` runs [`sweep_adopted`] on every start, and the sweep reads
//! the thread-group leader's child list only. A real orphan must still be found
//! and collected whatever number of idle runtime threads the process holds, and
//! the orphan is the case a per-thread read was for: the middle process is the
//! child of one thread, and its orphan lands on the leader. Each seed draws the
//! thread count, 1 to 256, and runs the whole path: the subreaper adopts, the
//! sweep's list names the orphan, and the sweep collects it.

use super::start::{sweep_adopted, unclaimed_children};
use lgwks_std::process::{Command, enable_child_subreaper, kill_process};
use lgwks_std::seeded::Seeded;
use std::error::Error;
use std::sync::mpsc::{RecvError, sync_channel};

/// What a sim reports when a precondition did not hold.
type SimResult = Result<(), Box<dyn Error>>;

/// The most idle threads a seed draws.
const MAX_IDLE_THREADS: u64 = 256;

/// Sweeps one orphan may take before it is called uncollected: a count, since
/// the orphan dies on the kernel's schedule and the sim reads no clock.
const SWEEP_BUDGET: u32 = 1 << 20;

/// Seeds replayed.
const SEEDS: [u64; 4] = [
    0x1253_0000_0000_0001,
    0x1253_0000_0000_0002,
    0x1253_0000_FFFF_FFFF,
    0x1253_BEEF_CAFE_0001,
];

#[test]
/// Bug caught: a leader-first sweep that never sees what the threads' lists
/// held. With 1 to 256 idle threads the orphan of a middle process is in the
/// sweep's candidate list, and the sweep collects it before the budget ends.
fn sim_sweep_reaps_adoptee_among_idle_threads() -> SimResult {
    enable_child_subreaper()?;
    for seed in SEEDS {
        let mut draw = Seeded::from_seed(seed);
        let idle = usize::try_from(draw.below(MAX_IDLE_THREADS)?.saturating_add(1))?;
        let mut gates = Vec::new();
        let mut parked = Vec::new();
        for _ in 0..idle {
            let (gate, held) = sync_channel::<()>(1);
            parked.push(
                std::thread::Builder::new()
                    .stack_size(64 * 1024)
                    .spawn(move || match held.recv() {
                        Ok(()) | Err(RecvError) => {}
                    })?,
            );
            gates.push(gate);
        }
        // The sleeper outlives the middle shell, so it is adopted, never
        // reaped by the shell: a bash `sh` reaps a background job that ends
        // before the shell does, and `sleep 0` can end inside that window on a
        // loaded host. It is named first, then killed, so the sweep collects a
        // zombie that was adopted.
        let middle = Command::new("sh")
            .arg("-c")
            .arg("sleep 30 >/dev/null 2>&1 & echo $!")
            .output()?;
        let orphan: i32 = String::from_utf8(middle.stdout)?.trim().parse()?;
        let named = unclaimed_children().contains(&orphan);
        kill_process(orphan)?;
        let mut collected = 0_usize;
        let mut sweeps = 0_u32;
        while sweeps < SWEEP_BUDGET && unclaimed_children().contains(&orphan) {
            sweeps = sweeps.saturating_add(1);
            collected = collected.saturating_add(sweep_adopted());
        }
        let gone = !unclaimed_children().contains(&orphan);
        drop(gates);
        for thread in parked {
            match thread.join() {
                Ok(()) => {}
                Err(panic) => return Err(format!("an idle thread panicked: {panic:?}").into()),
            }
        }
        assert!(
            named,
            "seed {seed:#x}: orphan {orphan} was never named with {idle} idle threads"
        );
        assert!(
            gone && collected >= 1,
            "seed {seed:#x}: orphan {orphan} was not collected in {sweeps} sweeps with {idle} idle threads"
        );
    }
    Ok(())
}
