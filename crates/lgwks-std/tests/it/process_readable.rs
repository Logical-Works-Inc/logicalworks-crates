//! `process::readable_within` as a test child uses it (#1285): it watches its
//! stdin, and the parent's end reads as end of file. Every wait here is a zero
//! timeout, so no case measures the clock.

use std::io::{self, Write as _};
use std::os::fd::AsFd as _;
use std::time::Duration;

use lgwks_std::process::readable_within;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn an_open_writer_with_nothing_written_is_not_readable() -> TestResult {
    let (reader, _writer) = io::pipe()?;
    assert!(!readable_within(reader.as_fd(), Duration::ZERO)?);
    Ok(())
}

#[test]
fn a_written_byte_is_readable() -> TestResult {
    let (reader, mut writer) = io::pipe()?;
    writer.write_all(b"x")?;
    assert!(readable_within(reader.as_fd(), Duration::ZERO)?);
    Ok(())
}

#[test]
fn a_closed_writer_reads_as_readable() -> TestResult {
    let (reader, writer) = io::pipe()?;
    drop(writer);
    assert!(
        readable_within(reader.as_fd(), Duration::ZERO)?,
        "the parent's end is the end of file a child reads"
    );
    Ok(())
}

#[test]
fn a_timeout_past_the_os_timespec_is_invalid_input() -> TestResult {
    let (reader, _writer) = io::pipe()?;
    let refused = readable_within(reader.as_fd(), Duration::MAX);
    assert_eq!(
        refused.err().map(|error| error.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
    Ok(())
}
