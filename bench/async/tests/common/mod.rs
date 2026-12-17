//! What the command-line tests of `lgwks-bench-async` share: a scratch working
//! directory that removes itself, a run of the built binary, and its stderr with
//! the terminal colours taken out.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// A failure as the message a test fails with.
pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Scratch directories made so far by this process.
static MADE: AtomicU64 = AtomicU64::new(0);

/// A scratch directory that is removed when it goes out of scope.
pub(crate) struct Cwd(PathBuf);

impl Cwd {
    /// Make a fresh, empty directory under the system temp root.
    pub(crate) fn fresh(tag: &str) -> Result<Self, String> {
        let ordinal = MADE.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("sim-cli-{tag}-{}-{ordinal}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(text)?;
        Ok(Self(path))
    }

    /// The directory's path.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Where a file of this name would be inside the directory.
    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The names of everything inside, sorted.
    pub(crate) fn names(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.0).map_err(text)? {
            names.push(
                entry
                    .map_err(text)?
                    .file_name()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        names.sort();
        Ok(names)
    }
}

impl Drop for Cwd {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            lgwks_std::trace::warn!("could not remove {}: {error}", self.0.display());
        }
    }
}

/// The text of a file, or the empty text when nothing was written there.
pub(crate) fn slurp(path: &Path) -> Result<String, String> {
    if path.exists() {
        std::fs::read_to_string(path).map_err(text)
    } else {
        Ok(String::new())
    }
}

/// What one run left behind.
pub(crate) struct Run {
    /// The exit code, or `None` when a signal ended the process.
    pub(crate) code: Option<i32>,
    /// Everything on stdout.
    pub(crate) stdout: Vec<u8>,
    /// Everything on stderr, with the terminal colour codes removed.
    pub(crate) stderr: String,
}

impl Run {
    /// The last line the process wrote to stderr.
    pub(crate) fn last_line(&self) -> &str {
        match self.stderr.lines().last() {
            Some(line) => line.trim_end(),
            None => "",
        }
    }

    /// The text of every log line after its timestamp, level and target.
    pub(crate) fn messages(&self) -> Vec<String> {
        self.stderr
            .lines()
            .map(|line| match line.split_once(": ") {
                Some((_, rest)) => rest.trim().to_owned(),
                None => line.trim().to_owned(),
            })
            .collect()
    }
}

/// `raw` with every `ESC [ ... letter` colour sequence removed.
fn plain(raw: &[u8]) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for ch in String::from_utf8_lossy(raw).chars() {
        if skipping {
            skipping = !ch.is_ascii_alphabetic();
        } else if ch == '\u{1b}' {
            skipping = true;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Run the binary in `dir` with `args`, and wait for it.
pub(crate) fn run(dir: &Cwd, args: &[OsString]) -> Result<Run, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_lgwks-bench-async"))
        .args(args)
        .current_dir(dir.path())
        .env_remove("LGWKS_LOG")
        .env_remove("RUST_LOG")
        .output()
        .map_err(text)?;
    Ok(Run {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: plain(&output.stderr),
    })
}

/// Arguments from plain strings.
pub(crate) fn argv(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}
