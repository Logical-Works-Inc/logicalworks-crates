//! Whether a descriptor turns readable before a deadline (#1285).
//!
//! A test child that must notice its parent's end watches its stdin: the parent
//! holds the write end, so when the parent ends, by any path, the kernel closes
//! that end and the child reads end of file. This is that wait with no async
//! runtime and no thread: one `poll(2)` with a timeout. Whether a pid still
//! names a process is [`super::process_exists`], and whether it still runs is
//! [`super::running_processes`].

use std::io;
#[cfg(unix)]
use std::os::fd::BorrowedFd;
use std::time::Duration;

#[cfg(unix)]
use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// Whether `fd` turns readable within `timeout`: data waits, or the writer
/// closed its end, or the descriptor hung up or failed.
///
/// End of file counts as readable, because the read that follows returns 0, and
/// that read is how a child learns its parent ended. A hang-up or an error
/// condition counts too: the read that follows reports it. `false` means the
/// timeout passed with nothing to read. A zero `timeout` asks without waiting.
///
/// # Errors
///
/// - [`io::ErrorKind::InvalidInput`]: `timeout` is wider than the OS's
///   `timespec`, or `fd` is not an open descriptor (`POLLNVAL`).
/// - [`io::ErrorKind::Interrupted`]: a signal ended the wait first. The caller
///   decides whether to wait again.
/// - Any other refusal of `poll(2)`, as its OS error.
///
/// # Examples
///
/// A child that waits on its stdin learns its parent ended when the write end
/// closes:
///
/// ```
/// use std::os::fd::AsFd as _;
/// use std::time::Duration;
///
/// let (reader, writer) = std::io::pipe()?;
/// assert!(!lgwks_std::process::readable_within(reader.as_fd(), Duration::ZERO)?);
/// drop(writer);
/// assert!(lgwks_std::process::readable_within(reader.as_fd(), Duration::ZERO)?);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(unix)]
pub fn readable_within(fd: BorrowedFd<'_>, timeout: Duration) -> io::Result<bool> {
    let limit = Timespec::try_from(timeout).map_err(|wide| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("lgwks_std::process::readable_within: timeout {timeout:?} is too wide: {wide}"),
        )
    })?;
    let mut watched = [PollFd::from_borrowed_fd(fd, PollFlags::IN)];
    let ready = poll(&mut watched, Some(&limit)).map_err(super::errno_to_io)?;
    if ready == 0 {
        return Ok(false);
    }
    let [ref entry] = watched;
    answer(entry.revents())
}

/// What a descriptor that `poll(2)` answered with `seen` means: readable on
/// data, end of stream or an error a read reports, and a refusal when the
/// descriptor is not open.
#[cfg(unix)]
fn answer(seen: PollFlags) -> io::Result<bool> {
    if seen.contains(PollFlags::NVAL) {
        let refusal = io::Error::new(
            io::ErrorKind::InvalidInput,
            "lgwks_std::process::readable_within: the descriptor is not open",
        );
        #[cfg(feature = "trace")]
        crate::trace::debug!(%refusal, "readable_within: returning an error to the caller");
        return Err(refusal);
    }
    Ok(seen.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR))
}

#[cfg(all(test, unix))]
mod tests {
    use std::io;

    use rustix::event::PollFlags;

    use super::answer;

    /// `poll(2)` answers NVAL for a descriptor that is not open, which a safe
    /// `BorrowedFd` cannot name, so the answer is checked on the flags alone.
    #[test]
    fn a_descriptor_poll_calls_not_open_is_refused() {
        assert!(matches!(
            answer(PollFlags::NVAL | PollFlags::IN),
            Err(ref error) if error.kind() == io::ErrorKind::InvalidInput
        ));
        assert!(matches!(answer(PollFlags::HUP), Ok(true)));
        assert!(matches!(answer(PollFlags::ERR), Ok(true)));
        assert!(matches!(answer(PollFlags::empty()), Ok(false)));
    }
}
