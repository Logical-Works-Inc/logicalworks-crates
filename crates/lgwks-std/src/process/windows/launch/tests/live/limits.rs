//! Whether each limit of a job bites, asked of the kernel by a program that takes
//! what it can get. The same questions are asked for a plain start here, and by
//! `sandbox::tests::live::confined::limits` for a start in a sandbox, whose process
//! is put in its job after it was made.
//!
//! Each has its control: the same part with no limit gets all it asks for. Each
//! says what it found on the error stream, one line that begins with `LIMIT`.

use std::hint::black_box;
use std::process::ExitStatus;

use super::*;
use crate::process::JobLimits;

/// The variable that names the part.
pub(in crate::process::windows) const PART: &str = "LGWKS_LIMIT_PART";
/// One mebibyte.
const MIB: usize = 1 << 20;
/// How many mebibytes a part commits at a time.
const BLOCK: usize = 16;
/// How many such blocks a part asks for: 384 MiB.
const BLOCKS: usize = 24;
/// How many processes a part tries to start.
const OTHERS: usize = 8;

/// What a test here fails with.
type Failure = Box<dyn std::error::Error>;

/// A start of the program that plays the part it is told, under these limits.
pub(in crate::process::windows) type Start<'place> =
    &'place dyn Fn(&str, JobLimits) -> Result<JobChild, Failure>;

/// The arguments that make this test binary play a part of this module.
pub(in crate::process::windows) fn arguments() -> [String; 2] {
    let me = module_path!().trim_start_matches("lgwks_std::");
    [
        "--exact".to_owned(),
        format!("{me}::plays_the_limited_part_it_is_given"),
    ]
}

/// This program once more, to play `part`.
fn another(part: &str) -> io::Result<std::process::Child> {
    std::process::Command::new(std::env::current_exe()?)
        .args(arguments())
        .env(PART, part)
        .stdin(std::process::Stdio::null())
        .spawn()
}

/// Commit block after block until one is refused, or all are held.
fn commit() -> Vec<Vec<u8>> {
    // With its room made first, nothing here needs memory after a refusal.
    let mut held = Vec::with_capacity(BLOCKS);
    for _ in 0..BLOCKS {
        let mut block = Vec::new();
        if block.try_reserve_exact(BLOCK.saturating_mul(MIB)).is_err() {
            break;
        }
        block.push(1);
        held.push(black_box(block));
    }
    held
}

/// Start processes that rest until one is refused, or all run. Then end them.
fn start_others() -> io::Result<()> {
    let mut others = Vec::new();
    let mut refusal = None;
    while refusal.is_none() && others.len() < OTHERS {
        match another("rests") {
            Ok(child) => others.push(child),
            Err(error) => refusal = Some(error),
        }
    }
    let count = others.len();
    for mut other in others {
        other.kill()?;
        other.wait()?;
    }
    say(count)?;
    say(format!("{refusal:?}"))
}

/// The other half of each test: nothing to do unless the environment names a part.
#[test]
fn plays_the_limited_part_it_is_given() -> Outcome {
    match std::env::var(PART).unwrap_or_default().as_str() {
        "" => {}
        "rests" => rest(REST),
        "commits" => say(black_box(commit()).len())?,
        "commits, and so does its child" => {
            let held = commit();
            say(held.len())?;
            another("commits")?.wait()?;
            drop(black_box(held));
        }
        "starts others" => start_others()?,
        other => {
            let seconds = other.strip_prefix("works for ").ok_or("no such part")?;
            let limit = Duration::from_secs(seconds.parse()?);
            let started = Instant::now();
            say("works")?;
            while started.elapsed() < limit {
                black_box((0..1_000_u32).fold(0_u32, |sum, one| sum ^ black_box(one)));
            }
            say("done")?;
        }
    }
    Ok(())
}

/// All that `child` said, and how it ended.
fn told(mut child: JobChild) -> Result<(Vec<String>, ExitStatus), Failure> {
    let mut output = lines_of(&mut child)?;
    let mut lines = Vec::new();
    while let Some(line) = heard(&mut output)? {
        lines.push(line);
    }
    Ok((lines, child.wait()?))
}

/// The numbers that `part` said under `limits`; it has to end well.
fn numbers(start: Start<'_>, part: &str, limits: JobLimits) -> Result<Vec<usize>, Failure> {
    let (lines, status) = told(start(part, limits)?)?;
    let found = lines.iter().filter_map(|line| line.parse().ok()).collect();
    if status.success() {
        Ok(found)
    } else {
        Err(format!("{part} ended with {status} and said {lines:?}").into())
    }
}

/// Say what was found of `limit`, whichever way it is.
fn report(limit: &str, place: &str, free: &str, limited: &str) -> io::Result<()> {
    writeln!(
        io::stderr(),
        "LIMIT {limit}, {place}: without {free}; with {limited}"
    )
}

/// `megabytes` as a limit of memory.
fn memory(megabytes: usize) -> Result<Option<u64>, Failure> {
    Ok(Some(u64::try_from(megabytes.saturating_mul(MIB))?))
}

/// 128 MiB for each process: fewer than eight of its blocks, some of them.
pub(in crate::process::windows) fn process_memory_bites(place: &str, start: Start<'_>) -> Outcome {
    let limits = JobLimits {
        process_memory: memory(128)?,
        ..JobLimits::default()
    };
    let free = numbers(start, "commits", JobLimits::default())?;
    let limited = numbers(start, "commits", limits)?;
    report(
        "process_memory",
        place,
        &format!("{free:?} blocks"),
        &format!("{limited:?} blocks"),
    )?;
    assert_eq!(free, [BLOCKS], "{place}: the control gets all it asks for");
    let one = limited.first().ok_or("nothing was said")?;
    assert!(
        (1..8).contains(one),
        "{place}: the limit does not bite: {limited:?} blocks of 16 MiB in 128 MiB"
    );
    Ok(())
}

/// 512 MiB for the job: the first process gets its 384 MiB, and its child, which
/// asks for as much, is stopped by what the two use together.
pub(in crate::process::windows) fn job_memory_bites(place: &str, start: Start<'_>) -> Outcome {
    let part = "commits, and so does its child";
    let limits = JobLimits {
        job_memory: memory(512)?,
        ..JobLimits::default()
    };
    let free = numbers(start, part, JobLimits::default())?;
    let limited = numbers(start, part, limits)?;
    report(
        "job_memory",
        place,
        &format!("{free:?} blocks"),
        &format!("{limited:?} blocks"),
    )?;
    assert_eq!(
        free,
        [BLOCKS, BLOCKS],
        "{place}: the control gets all it asks for"
    );
    assert!(
        matches!(limited[..], [BLOCKS, second] if second < 8),
        "{place}: the limit does not bite: {limited:?} blocks of 16 MiB in 512 MiB"
    );
    Ok(())
}

/// Five processes: the one that starts the others, and at most four of them. Three
/// says that Windows counts the console's host as well.
pub(in crate::process::windows) fn active_processes_bites(
    place: &str,
    start: Start<'_>,
) -> Outcome {
    let limits = JobLimits {
        active_processes: Some(5),
        ..JobLimits::default()
    };
    let free = numbers(start, "starts others", JobLimits::default())?;
    let (limited, status) = told(start("starts others", limits)?)?;
    report(
        "active_processes",
        place,
        &format!("{free:?} others started"),
        &format!("{limited:?}, {status}"),
    )?;
    assert_eq!(free, [OTHERS], "{place}: the control starts them all");
    let one: usize = limited.first().ok_or("nothing was said")?.parse()?;
    assert!(
        (1..5).contains(&one),
        "{place}: the limit does not bite: {one} others in a job of five"
    );
    assert!(status.success(), "{place}: a refused start ends nobody");
    Ok(())
}

/// One second of work: the control works for three and ends well, and the limited
/// one would work for forty and is ended first.
pub(in crate::process::windows) fn process_user_time_bites(
    place: &str,
    start: Start<'_>,
) -> Outcome {
    let limits = JobLimits {
        process_user_time: Some(Duration::from_secs(1)),
        ..JobLimits::default()
    };
    let (free, ended_well) = told(start("works for 3", JobLimits::default())?)?;
    let started = Instant::now();
    let (limited, status) = told(start("works for 40", limits)?)?;
    let after = started.elapsed();
    report(
        "process_user_time",
        place,
        &format!("{free:?}, {ended_well}"),
        &format!("{limited:?}, {status} after {after:?}"),
    )?;
    assert_eq!(free, ["works", "done"], "{place}: the control works on");
    assert!(ended_well.success(), "{place}: and ends well: {ended_well}");
    assert_eq!(
        limited,
        ["works"],
        "{place}: the limit does not bite: it worked for {after:?}"
    );
    assert!(!status.success(), "{place}: Windows ended it: {status}");
    Ok(())
}

/// A plain start, in its job from its creation.
fn in_a_job(part: &str, limits: JobLimits) -> Result<JobChild, Failure> {
    let child = Command::new(std::env::current_exe()?)
        .args(arguments())
        .env(PART, part)
        .job_limits(limits)
        .spawn_in_job()?;
    Ok(child)
}

/// What the reports call this place.
const HERE: &str = "in a job";

#[test]
fn a_process_commits_no_more_than_its_limit() -> Outcome {
    process_memory_bites(HERE, &in_a_job)
}

#[test]
fn a_job_commits_no_more_than_its_limit() -> Outcome {
    job_memory_bites(HERE, &in_a_job)
}

#[test]
fn a_job_holds_no_more_processes_than_its_limit() -> Outcome {
    active_processes_bites(HERE, &in_a_job)
}

#[test]
fn a_process_works_no_longer_than_its_limit() -> Outcome {
    process_user_time_bites(HERE, &in_a_job)
}

/// With every limit set, a job still ends what is in it when it is dropped.
#[test]
fn a_job_with_limits_still_kills_on_close() -> Outcome {
    let limits = JobLimits {
        job_memory: memory(1024)?,
        process_memory: memory(512)?,
        active_processes: Some(8),
        process_user_time: Some(Duration::from_secs(50)),
    };
    let child = in_a_job("rests", limits)?;
    let id = child.id();
    assert!(windows::running(&windows::NATIVE, id)?, "it runs");
    drop(child);
    assert!(
        soon(|| Ok(!windows::running(&windows::NATIVE, id)?))?,
        "it outlived its job"
    );
    Ok(())
}
