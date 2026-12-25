//! Whether the limits of a job hold for a sandboxed process, which is put in its job
//! after it was made. The questions, their controls and what each prints are those
//! of `launch::tests::live::limits`.

use super::super::super::super::super::launch::tests::live::limits::{
    PART, active_processes_bites, arguments, job_memory_bites, process_memory_bites,
    process_user_time_bites,
};
use super::*;
use crate::process::JobLimits;

/// What the reports call this place.
const HERE: &str = "in a sandbox";

/// One of the questions.
type Question = fn(&str, &dyn Fn(&str, JobLimits) -> Result<JobChild, Failure>) -> Outcome;

/// Ask `question` of starts in one sandbox.
fn ask(question: Question) -> Outcome {
    let folder = tempfile::tempdir()?;
    let place = Place::new(&folder)?;
    let sandbox = Sandbox::new(&place.policy())?;
    question(HERE, &|part, limits| {
        let mut plain = place.dressed(place.program(), "");
        plain.args(arguments()).env(PART, part);
        let child = crate_command(&plain)
            .job_limits(limits)
            .spawn_in_sandbox(&sandbox)?;
        Ok(child)
    })
}

#[test]
fn a_sandboxed_process_commits_no_more_than_its_limit() -> Outcome {
    ask(process_memory_bites)
}

#[test]
fn the_job_of_a_sandbox_commits_no_more_than_its_limit() -> Outcome {
    ask(job_memory_bites)
}

#[test]
fn the_job_of_a_sandbox_holds_no_more_processes_than_its_limit() -> Outcome {
    ask(active_processes_bites)
}

#[test]
fn a_sandboxed_process_works_no_longer_than_its_limit() -> Outcome {
    ask(process_user_time_bites)
}
