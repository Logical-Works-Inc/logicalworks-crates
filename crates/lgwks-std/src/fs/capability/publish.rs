//! Publishing a finished part file under its final name, never replacing one
//! (#1171, INV-FS-PUBLISH-1).
//!
//! `link(2)` fails with `EEXIST` and never replaces, where `rename(2)` replaces
//! silently. So a publish links the part under the final name, syncs the held
//! directory so the name survives a power loss, then unlinks the part. A crash
//! before the link leaves the part alone; after it, the target is whole and the
//! part a second name for the same bytes, which a restarted writer removes.

use std::io;
use std::os::fd::AsFd as _;

use super::Dir;
use super::raw::{errno_to_io, single_component};

/// The steps of a publish, in order; a simulation injects a fault before one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Link the part under the final name, refusing a name that is set.
    Link,
    /// Sync the directory, so the new name survives a power loss.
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
    /// `name` with `linkat(2)`, which never replaces, syncs this directory,
    /// then unlinks `part`. If the process dies between the link and the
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
    /// error of the link, the directory sync or the unlink otherwise.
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
        let target = single_component(name)?;
        let source = single_component(part)?;
        let fd = self.fd.as_fd();
        before(Step::Link)?;
        rustix::fs::linkat(fd, &source, fd, &target, rustix::fs::AtFlags::empty())
            .map_err(errno_to_io)?;
        before(Step::SyncDirectory)?;
        sync_held_directory(fd)?;
        before(Step::Unlink)?;
        rustix::fs::unlinkat(fd, &source, rustix::fs::AtFlags::empty()).map_err(errno_to_io)
    }
}

/// Make the names in the held directory durable: `F_FULLFSYNC` on Apple, where
/// plain `fsync` leaves the drive cache unflushed (the flush `File::sync_all`
/// makes there), and `fsync(2)` elsewhere.
fn sync_held_directory(fd: std::os::fd::BorrowedFd<'_>) -> io::Result<()> {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos"
    ))]
    let synced = rustix::fs::fcntl_fullfsync(fd);
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos"
    )))]
    let synced = rustix::fs::fsync(fd);
    synced.map_err(errno_to_io)
}
