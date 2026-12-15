//! Where a ledger lives, and which directories and records a sweep trusts
//! (#1266, ADR 0090).
//!
//! A sweep acts on what a record names: it reaps groups and runs release
//! programs. So it reads nothing another user could have written: a ledger
//! directory must be a real directory and a record a file, each owned by this
//! process's effective user with no group or other write bit. A name another
//! user created first, as in a shared temp dir (CWE-377), fails that test and
//! is skipped, whatever it holds.

use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use super::DIR_VAR;

/// The write bits for the group and for others.
const SHARED_WRITE: u32 = 0o022;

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

/// `Ok` when `dir` is a real directory only this user can write; a refusal
/// that names it otherwise, a symlink included.
pub(super) fn trusted(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.is_dir() && private(&meta, euid()) {
        return Ok(());
    }
    let refusal = io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "ledger: {} is not a directory only this user can write, so nothing in it is trusted",
            dir.display()
        ),
    );
    #[cfg(feature = "trace")]
    crate::trace::debug!(%refusal, "ledger: an untrusted directory is skipped");
    Err(refusal)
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
