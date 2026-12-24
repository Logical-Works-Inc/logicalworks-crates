//! Publishing a finished part file under its final name, never replacing one
//! (#1171, INV-FS-PUBLISH-1).
//!
//! A hard link fails when its name is taken and never replaces, where a rename
//! replaces silently. So a publish links the part under the final name, syncs
//! the held directory, then unlinks the part. A crash before the link leaves the
//! part alone; after it, the target is whole and the part a second name for the
//! same bytes, which a restarted writer removes.

use std::io;

use super::{Dir, platform};

/// The steps of a publish, in order; a simulation injects a fault before one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Get what syncs the directory. First, so a directory this process may read
    /// and not sync refuses before anything is linked.
    OpenSync,
    /// Link the part under the final name, refusing a name that is set.
    Link,
    /// Sync the directory, for what [`Dir::sync`] promises on this system.
    SyncDirectory,
    /// Remove the part's own name.
    Unlink,
}

impl Dir {
    /// Publish the finished file `part` under `name` in this directory,
    /// refusing if `name` is already set, so a published file is never
    /// replaced.
    ///
    /// The caller writes and syncs `part` first (for example through
    /// [`Dir::create_new`] and `File::sync_all`). The publish links it under
    /// `name`, which never replaces, syncs this directory as [`Dir::sync`]
    /// does, then unlinks `part`. If the process dies between the link and the
    /// unlink, `name` is whole and `part` is a second name for it; removing a
    /// part whose target exists is the sweep.
    ///
    /// ```
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write as _;
    /// use lgwks_std::fs::capability::Dir;
    ///
    /// let tmp = tempfile::tempdir()?;
    /// let dir = Dir::open(tmp.path())?;
    /// let mut part = dir.create_new("report.json.part")?;
    /// part.write_all(b"{}")?;
    /// part.sync_all()?;
    /// dir.publish_new("report.json.part", "report.json")?;
    ///
    /// let mut again = dir.create_new("report.json.part")?;
    /// again.write_all(b"[]")?;
    /// let refused = dir.publish_new("report.json.part", "report.json");
    /// assert_eq!(refused.err().map(|error| error.kind()), Some(std::io::ErrorKind::AlreadyExists));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// `InvalidInput` when either name is not one plain component;
    /// `AlreadyExists` when `name` is set, which is then untouched; the OS
    /// error of the link, the directory sync or the unlink otherwise. A volume
    /// without hard links (FAT) refuses the link, on Windows as `Unsupported`,
    /// and nothing is published.
    ///
    /// An error of the sync or the unlink comes after the link: `name` is then
    /// published and whole, and `part` still names the same file. A second call
    /// answers `AlreadyExists`; [`Dir::remove_file`] of `part` finishes the first.
    pub fn publish_new(&self, part: &str, name: &str) -> io::Result<()> {
        self.publish_new_with(part, name, |_step| Ok(()))
    }

    /// [`Self::publish_new`], asking `before` ahead of each step: the seam a
    /// simulation faults to stand for a crash there.
    pub(super) fn publish_new_with(
        &self,
        part: &str,
        name: &str,
        mut before: impl FnMut(Step) -> io::Result<()>,
    ) -> io::Result<()> {
        let flusher = step(&mut before, Step::OpenSync, || {
            platform::Flusher::try_from(&self.held)
        })?;
        step(&mut before, Step::Link, || {
            platform::link(&self.held, part, name)
        })?;
        step(&mut before, Step::SyncDirectory, || flusher.flush())?;
        step(&mut before, Step::Unlink, || {
            platform::remove_file(&self.held, part)
        })
    }
}

/// `act`, once `before` has let the step `at` begin: the two are one expression,
/// so no step is taken in another place than where it is told.
fn step<T>(
    before: &mut impl FnMut(Step) -> io::Result<()>,
    at: Step,
    act: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    before(at)?;
    act()
}
