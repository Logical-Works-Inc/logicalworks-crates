//! Where a ledger lives, and which directories and records a sweep trusts
//! (#1266, ADR 0090).
//!
//! A sweep acts on what a record names: it reaps groups and runs release
//! programs. So it reads nothing another user could have written: a ledger
//! directory must be a real directory and a record a file, each owned by this
//! process's effective user with no group or other write bit. A name another
//! user created first, as in a shared temp dir (CWE-377), fails that test and
//! is skipped, whatever it holds.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt as _;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Dir, Mode, OFlags};

use super::DIR_VAR;

/// The write bits for the group and for others.
const SHARED_WRITE: u32 = 0o022;

/// The read and write bits for the owner, which every record carries.
const OWNER_RW: u32 = 0o600;

/// This process's effective user, who owns every record it writes.
pub(super) fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The directories a ledger may live in, first choice first.
pub(super) fn dirs() -> Vec<PathBuf> {
    dirs_from(|name| std::env::var_os(name), euid(), std::env::temp_dir())
}

/// [`dirs`] read from `lookup` for the environment, `uid` and the system temp
/// dir `temp`: `LGWKS_LEASE_DIR` alone when set; else the user state dir, the
/// user's runtime dir, and last a per-user name under `temp`, so a process with
/// no home and an empty environment still has a ledger. Each is trusted only
/// through [`trusted`].
pub(super) fn dirs_from(
    lookup: impl Fn(&str) -> Option<OsString>,
    uid: u32,
    temp: PathBuf,
) -> Vec<PathBuf> {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    if let Some(dir) = set(DIR_VAR) {
        return vec![PathBuf::from(dir)];
    }
    let mut dirs = Vec::with_capacity(3);
    let state = set("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".local/state")));
    if let Some(state) = state {
        dirs.push(state.join("lgwks/leases"));
    }
    if let Some(runtime) = set("XDG_RUNTIME_DIR") {
        dirs.push(PathBuf::from(runtime).join("lgwks-leases"));
    }
    let mut shared = temp;
    shared.push(format!("lgwks-leases-{uid}"));
    dirs.push(shared);
    dirs
}

/// Whether `meta` names something only user `uid` can write.
pub(super) fn private(meta: &Metadata, uid: u32) -> bool {
    meta.uid() == uid && meta.mode() & SHARED_WRITE == 0
}

/// A ledger directory opened once, never through a link, and judged through
/// that descriptor. Every record is then listed, opened, checked and removed
/// relative to it, so a parent another user owns, swapped after the check,
/// moves nothing a sweep reads (#1266).
pub(super) struct Pinned(File);

impl Pinned {
    /// `dir`, pinned when it is a real directory only this user can write; a
    /// refusal that names it otherwise, a symlink included.
    pub(super) fn open(dir: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = rustix::fs::open(dir, flags, Mode::empty())
            .map_err(|errno| untrusted(dir, &io::Error::from(errno)))?;
        let pinned = File::from(fd);
        match pinned.metadata() {
            Ok(meta) if meta.is_dir() && private(&meta, euid()) => Ok(Self(pinned)),
            Ok(_) => Err(untrusted(dir, &"another user can write it")),
            Err(error) => Err(untrusted(dir, &error)),
        }
    }

    /// The names in it that end in `suffix`, sorted, at most `most`.
    pub(super) fn names(&self, suffix: &str, most: usize) -> Vec<OsString> {
        let entries = match Dir::read_from(&self.0) {
            Ok(entries) => entries,
            Err(errno) => {
                super::note(&errno, "a ledger directory read");
                return Vec::new();
            }
        };
        let mut names: Vec<OsString> = entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(OsStr::from_bytes(entry.file_name().to_bytes()).to_owned()),
                Err(errno) => {
                    super::note(&errno, "a ledger entry read");
                    None
                }
            })
            .filter(|name| name.as_bytes().ends_with(suffix.as_bytes()))
            .collect();
        names.sort();
        names.truncate(most);
        names
    }

    /// The record `name`, open for reading when it is a regular file only this
    /// user can write. A link is refused at the open, and a FIFO opens without
    /// blocking and is then refused as no file.
    pub(super) fn record(&self, name: &OsStr) -> io::Result<File> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let record = File::from(rustix::fs::openat(&self.0, name, flags, Mode::empty())?);
        match record.metadata() {
            Ok(meta) if meta.is_file() && private(&meta, euid()) => Ok(record),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ledger: a record another user can write, or no file, is left unread",
            )),
            Err(error) => Err(error),
        }
    }

    /// A new record `name`, readable and writable by this user alone. A
    /// umask that strips the owner's bits (0777) is undone, or no sweep could
    /// open the record once its owner dies; a volume with no modes (FAT)
    /// already shows them and takes no `fchmod`.
    pub(super) fn create(&self, name: &OsStr) -> io::Result<File> {
        let flags = OFlags::WRONLY
            | OFlags::APPEND
            | OFlags::CREATE
            | OFlags::EXCL
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let record = File::from(rustix::fs::openat(&self.0, name, flags, mode)?);
        if record.metadata()?.mode() & OWNER_RW != OWNER_RW {
            rustix::fs::fchmod(&record, mode)?;
        }
        Ok(record)
    }

    /// Whether the open `file` is still the one `name` names: a record
    /// rewritten meanwhile was renamed over, and the old file is not the record.
    pub(super) fn names_file(&self, file: &File, name: &OsStr) -> bool {
        let named = rustix::fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW);
        match (rustix::fs::fstat(file), named) {
            (Ok(open), Ok(named)) => open.st_ino == named.st_ino && open.st_dev == named.st_dev,
            _ => false,
        }
    }

    /// Give the locked, headed record `staged` the record name `name`, never
    /// over a record already there. A rename that refuses a taken name comes
    /// first; a volume or kernel without one (NFS) takes `link(2)` and then
    /// the unlink. A volume without hard links (FAT, exFAT) has the rename.
    pub(super) fn settle(&self, staged: &OsStr, name: &OsStr) -> io::Result<()> {
        match self.rename_new(staged, name) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                ) => {}
            settled => return settled,
        }
        self.link(staged, name)?;
        self.discard(staged);
        Ok(())
    }

    /// Remove the staged name `staged`; a failure is noted, and the next
    /// sweep takes the file once its creator lets go of it.
    pub(super) fn discard(&self, staged: &OsStr) {
        if let Err(error) = self.remove(staged) {
            super::note(&error, "a staged record's removal");
        }
    }

    /// Move the file `from` to the name `to`, refused with `AlreadyExists`
    /// when `to` is taken, so no live record is lost. `Unsupported` or
    /// `InvalidInput` where the kernel or volume has no such rename (NFS).
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    fn rename_new(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        let flags = rustix::fs::RenameFlags::NOREPLACE;
        Ok(rustix::fs::renameat_with(
            &self.0, from, &self.0, to, flags,
        )?)
    }

    /// No rename refuses a taken name on this system: `link` stands in.
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    fn rename_new(&self, _from: &OsStr, _to: &OsStr) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Give the file `from` the second name `to`, refused with `AlreadyExists`
    /// when `to` is taken: `link(2)` never replaces, so no live record is lost.
    fn link(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::linkat(
            &self.0,
            from,
            &self.0,
            to,
            AtFlags::empty(),
        )?)
    }

    /// Remove the record `name`.
    pub(super) fn remove(&self, name: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(&self.0, name, AtFlags::empty())?)
    }
}

/// The refusal for a ledger directory `dir` that is not trusted, for `cause`.
fn untrusted(dir: &Path, cause: &dyn std::fmt::Display) -> io::Error {
    let refusal = io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "ledger: {} is not a directory only this user can write, so nothing in it is trusted: {cause}",
            dir.display()
        ),
    );
    #[cfg(feature = "trace")]
    crate::trace::debug!(%refusal, "ledger: an untrusted directory is skipped");
    refusal
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::dirs_from;

    /// [`dirs_from`] over the named variables only.
    fn with(vars: &[(&str, &str)]) -> Vec<PathBuf> {
        let owned: Vec<(String, OsString)> = vars
            .iter()
            .map(|&(name, value)| (name.to_owned(), OsString::from(value)))
            .collect();
        dirs_from(
            |name| {
                owned
                    .iter()
                    .find(|pair| pair.0 == name)
                    .map(|pair| pair.1.clone())
            },
            501,
            PathBuf::from("/t"),
        )
    }

    #[test]
    fn the_lease_dir_variable_is_the_only_choice() {
        assert_eq!(
            with(&[("LGWKS_LEASE_DIR", "/l"), ("HOME", "/h")]),
            [PathBuf::from("/l")]
        );
    }

    #[test]
    fn an_empty_environment_still_has_the_per_user_temp_name() {
        assert_eq!(with(&[]), [PathBuf::from("/t/lgwks-leases-501")]);
    }

    #[test]
    fn home_then_runtime_then_temp() {
        assert_eq!(
            with(&[("HOME", "/h"), ("XDG_RUNTIME_DIR", "/r")]),
            [
                PathBuf::from("/h/.local/state/lgwks/leases"),
                PathBuf::from("/r/lgwks-leases"),
                PathBuf::from("/t/lgwks-leases-501"),
            ]
        );
    }

    #[test]
    fn the_state_variable_wins_over_home_and_empty_values_are_unset() {
        assert_eq!(
            with(&[
                ("XDG_STATE_HOME", "/s"),
                ("HOME", "/h"),
                ("XDG_RUNTIME_DIR", "")
            ]),
            [
                PathBuf::from("/s/lgwks/leases"),
                PathBuf::from("/t/lgwks-leases-501"),
            ]
        );
    }
}
