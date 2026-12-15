//! One captured standard stream of a supervised child, as the domains report it.

#[cfg(feature = "process")]
use crate::rt::process::CapturedStream;

/// The text retained from one standard stream, with its ceiling accounting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StreamCapture {
    /// The retained head of the stream, lossily decoded, at most the capture ceiling.
    text: String,
    /// Whether the child wrote more than the retained ceiling.
    truncated: bool,
    /// Every byte the child wrote to this stream, retained or not.
    total_bytes: u64,
}

/// The six read-only accessors a report with a `stdout` and a `stderr`
/// [`StreamCapture`] field answers, one definition for every domain that reports a run.
macro_rules! stream_accessors {
    () => {
        /// The retained stdout, lossily decoded, at most the capture ceiling.
        #[must_use]
        pub fn stdout(&self) -> &str {
            self.stdout.text()
        }

        /// The retained stderr, lossily decoded, at most the capture ceiling.
        #[must_use]
        pub fn stderr(&self) -> &str {
            self.stderr.text()
        }

        /// Whether stdout held more than the retained ceiling.
        #[must_use]
        pub const fn stdout_truncated(&self) -> bool {
            self.stdout.truncated()
        }

        /// Whether stderr held more than the retained ceiling.
        #[must_use]
        pub const fn stderr_truncated(&self) -> bool {
            self.stderr.truncated()
        }

        /// Every byte the child wrote to stdout, retained or not.
        #[must_use]
        pub const fn stdout_total_bytes(&self) -> u64 {
            self.stdout.total_bytes()
        }

        /// Every byte the child wrote to stderr, retained or not.
        #[must_use]
        pub const fn stderr_total_bytes(&self) -> u64 {
            self.stderr.total_bytes()
        }
    };
}

pub(crate) use stream_accessors;

impl StreamCapture {
    /// The stream `stream` captured, decoded lossily.
    #[cfg(feature = "process")]
    pub(crate) fn of(stream: &CapturedStream) -> Self {
        Self {
            text: stream.lossy_text(),
            truncated: stream.truncated(),
            total_bytes: stream.total_bytes(),
        }
    }

    /// The retained text.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Whether the stream held more than the retained ceiling.
    pub(crate) const fn truncated(&self) -> bool {
        self.truncated
    }

    /// Every byte the child wrote, retained or not.
    pub(crate) const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
}
