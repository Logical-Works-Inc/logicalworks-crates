//! What the record tests share: a scratch directory that removes itself, and
//! the one error type a test fails with.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What a test fails with.
pub(crate) type TestResult = Result<(), String>;

/// A failure as the message a test fails with.
pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Scratch roots made by this process so far, so two tests never share one.
static MADE: AtomicU64 = AtomicU64::new(0);

/// A scratch directory under the temp root, removed on drop.
#[derive(Debug)]
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// A fresh, empty directory named for the test that asked.
    pub(crate) fn new(tag: &str) -> Result<Self, String> {
        let ordinal = MADE.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "ai-task-support-{tag}-{}-{ordinal}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).map_err(text)?;
        Ok(Self(path))
    }

    /// The directory's path.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            ai_task_support::diagnostic(format_args!(
                "could not remove {}: {error}",
                self.0.display()
            ));
        }
    }
}
