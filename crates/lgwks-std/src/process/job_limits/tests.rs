//! Each limit as Windows reads it, and the ones that are refused.

use super::*;

/// What a test returns.
type Outcome = Result<(), Box<dyn std::error::Error>>;

#[test]
fn no_limit_is_no_flag() -> Outcome {
    let none = JobLimits::default();
    assert!(none.is_empty(), "nothing is set");
    assert_eq!(none.encoded()?, Encoded::default(), "nor told");
    Ok(())
}

/// Each limit alone sets its own flag and its own field, and all four set all.
#[test]
fn each_limit_sets_its_own_flag_and_field() -> Outcome {
    let whole = JobLimits {
        job_memory: Some(1 << 30),
        process_memory: Some(PAGE),
        active_processes: Some(u32::MAX),
        process_user_time: Some(Duration::from_secs(1)),
    };
    let none = JobLimits::default();
    let told = Encoded::default();
    for (limits, expected) in [
        (
            JobLimits {
                job_memory: whole.job_memory,
                ..none
            },
            Encoded {
                flags: 0x200,
                job_memory: 1 << 30,
                ..told
            },
        ),
        (
            JobLimits {
                process_memory: whole.process_memory,
                ..none
            },
            Encoded {
                flags: 0x100,
                process_memory: 4096,
                ..told
            },
        ),
        (
            JobLimits {
                active_processes: whole.active_processes,
                ..none
            },
            Encoded {
                flags: 0x8,
                active_processes: u32::MAX,
                ..told
            },
        ),
        (
            JobLimits {
                process_user_time: whole.process_user_time,
                ..none
            },
            Encoded {
                flags: 0x2,
                process_user_time: 10_000_000,
                ..told
            },
        ),
        (
            whole,
            Encoded {
                flags: 0x30A,
                job_memory: 1 << 30,
                process_memory: 4096,
                active_processes: u32::MAX,
                process_user_time: 10_000_000,
            },
        ),
    ] {
        assert!(!limits.is_empty(), "{limits:?}");
        assert_eq!(limits.encoded()?, expected, "{limits:?}");
    }
    Ok(())
}

/// A time never becomes none, nor shorter than it was asked for.
#[test]
fn a_time_is_rounded_up_to_what_windows_counts() -> Outcome {
    for (nanoseconds, ticks) in [(1, 1), (100, 1), (101, 2), (999_999_999, 10_000_000)] {
        let limits = JobLimits {
            process_user_time: Some(Duration::from_nanos(nanoseconds)),
            ..JobLimits::default()
        };
        assert_eq!(limits.encoded()?.process_user_time, ticks, "{nanoseconds}");
    }
    Ok(())
}

/// Zero, less than a page, and what the field cannot hold: each is refused beside
/// limits that are good, so none is dropped in silence.
#[test]
fn a_limit_that_cannot_be_told_is_refused() {
    let good = JobLimits {
        job_memory: Some(1 << 30),
        process_memory: Some(1 << 30),
        active_processes: Some(8),
        process_user_time: Some(Duration::from_secs(1)),
    };
    // i64::MAX units of 100 ns, and the next nanosecond.
    let longest = Duration::new(922_337_203_685, 477_580_700);
    let refused = |limits: JobLimits, why: &str| {
        let told = limits.encoded();
        assert!(
            told.is_err_and(|said| said.contains(why)),
            "{limits:?}: {told:?}"
        );
    };
    for bytes in [0, 1, 4095] {
        let limit = Some(bytes);
        refused(
            JobLimits {
                job_memory: limit,
                ..good
            },
            "one page",
        );
        refused(
            JobLimits {
                process_memory: limit,
                ..good
            },
            "one page",
        );
    }
    refused(
        JobLimits {
            active_processes: Some(0),
            ..good
        },
        "no process",
    );
    for (time, why) in [
        (Duration::ZERO, "no time"),
        (Duration::MAX, "longer"),
        (longest.saturating_add(Duration::from_nanos(1)), "longer"),
    ] {
        refused(
            JobLimits {
                process_user_time: Some(time),
                ..good
            },
            why,
        );
    }
    let told = JobLimits {
        process_user_time: Some(longest),
        ..good
    }
    .encoded();
    assert_eq!(
        told.map(|told| told.process_user_time),
        Ok(i64::MAX),
        "the longest there is"
    );
    #[cfg(target_pointer_width = "32")]
    refused(
        JobLimits {
            job_memory: Some(1 << 32),
            ..good
        },
        "wider",
    );
}
