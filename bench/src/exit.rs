//! How a bench binary ends: its refusal on standard error, then its exit code.
//!
//! Shared by the tick rig and, through `#[path]`, the async rig.

use std::process::ExitCode;

/// The exit code `result` earns. A refusal is written as `Error: {error:?}`, the
/// line `main` returning `Err` writes, but fallibly: std's own path prints
/// through `eprintln!`, which panics when standard error is a closed pipe or a
/// full disk (`sim_a_full_disk_behind_standard_error_changes_no_exit_code`).
pub(crate) fn exit_code<E: std::fmt::Debug>(result: Result<(), E>) -> ExitCode {
    use std::io::Write as _;
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    let mut err = std::io::stderr().lock();
    if let Err(unsaid) = writeln!(err, "Error: {error:?}").and_then(|()| err.flush()) {
        lgwks_std::trace::warn!(%unsaid, "standard error is closed; the exit code carries the refusal");
    }
    ExitCode::FAILURE
}
