//! Deliberately wrong solution — `pipeline`, detached spawn.
//!
//! This is a mutant input for the harness, not an example. It is the OLD-API
//! reference solution, included verbatim as `mod reference` (the runner copies
//! `reference/old-pipeline.rs` beside it), with exactly one mutation: the
//! reference's `solve` runs on a `JoinSet` wrapped in `ManuallyDrop` so
//! dropping this `solve` never aborts the spawned task, leaving the stages
//! running. The oracle's `dropping_the_future_leaves_no_stage_live` test must
//! fail it, and only that clause, since the work itself is the reference's.

mod reference;

use std::mem::ManuallyDrop;
use std::time::Duration;

use ai_task_support::{Published, Stage};
use lgwks_runtime::rt::task::JoinSet;

pub use reference::PipelineError;

pub async fn solve(stage: Stage, deadline: Duration) -> Result<Published, PipelineError> {
    let mut set = ManuallyDrop::new(JoinSet::new());
    set.spawn(reference::solve(stage, deadline));
    match set.join_next().await {
        Some(Ok(result)) => result,
        // A task that ended with no answer (aborted or panicked) published
        // nothing, which the caller reads as the reference's own timeout does.
        Some(Err(_)) | None => Err(PipelineError::Deadline),
    }
}
