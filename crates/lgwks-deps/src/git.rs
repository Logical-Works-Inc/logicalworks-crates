//! The one way this crate runs `git`: pointed at one repository, with no stdin
//! and none of the environment that would redirect it to another.
//!
//! `invariants::binding` checks recorded runs against history with it, and
//! `advisories` reads the advisory database's `HEAD` with it.

use std::io;
use std::path::Path;
use std::process::{Command, Output, Stdio};

// A hook runs with some of these set, and a gate that answered about the
// wrong repository would be worse than one that refused.
use crate::redirecting_env::REDIRECTING_ENV;

/// Runs `git -C root args…` with no stdin, no optional locks, no
/// redirecting environment and the same locale on every machine.
///
/// # Errors
///
/// The [`io::Error`] when `git` cannot be started.
pub(crate) fn git(root: &Path, args: &[&str]) -> io::Result<Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        // In a UTF-8 locale `git grep -P` takes `é` for a letter, so a `\b` beside it fails.
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0");
    for name in REDIRECTING_ENV {
        command.env_remove(name);
    }
    command.output()
}
