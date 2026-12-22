//! Cargo for the trials, one process at a time.
//!
//! Two cargo processes sharing one target directory are not a measurement, so
//! every build and every oracle run holds an exclusive lock on one file in the
//! work root. The lock is on the open file, so it excludes another thread of
//! this process as well as another process.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

use super::children::{Children, Launch, TIMED_OUT, forget_launched_crate, inherited_env};
use super::grade::peak_rss_bytes;
use super::{BenchError, fail};

/// The most `PATH` entries a tool lookup reads.
const PATH_ENTRIES: usize = 128;

/// The first file named `tool` in the first [`PATH_ENTRIES`] entries of `path`. An empty
/// entry is skipped: it would name the working directory, not a directory on `PATH`.
fn on_path(tool: &str, path: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    std::env::split_paths(path?)
        .take(PATH_ENTRIES)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(tool))
        .find(|candidate| candidate.is_file())
}

/// Whether `timer` runs a command under [`TIME_FLAG`]. GNU `time` refuses `-l`, so a
/// macOS host with it first on `PATH` would leave every oracle unrun; it runs untimed.
fn takes_flag(timer: &Path) -> bool {
    let probe = std::process::Command::new(timer)
        .args([TIME_FLAG, "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match probe {
        Ok(status) => status.success(),
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the time tool could not start");
            false
        }
    }
}

/// The lock file's name in the work root.
const GATE_FILE: &str = ".cargo-gate.lock";

/// The bare name on `PATH` of the tool that reports the oracle's peak resident
/// set. A host without it still grades, and reports no peak.
const TIME_TOOL: &str = "time";

/// The tool's flag for that report: BSD and macOS `time -l` prints bytes, GNU
/// `time -v` prints kilobytes, and GNU `time` refuses `-l` outright, which would
/// leave the oracle unrun on every Linux host that has it.
const TIME_FLAG: &str = if cfg!(target_vendor = "apple") {
    "-l"
} else {
    "-v"
};

/// The result of one `cargo build`.
pub(super) struct Built {
    /// Whether it succeeded.
    pub(super) ok: bool,
    /// Everything it printed.
    pub(super) log: String,
    /// How long it took, in milliseconds.
    pub(super) wall_ms: f64,
}

/// The result of one oracle run.
pub(super) struct Tested {
    /// Everything it printed.
    pub(super) output: String,
    /// How long it took, in milliseconds.
    pub(super) wall_ms: f64,
    /// The peak resident set of the run, when the host reports one.
    pub(super) peak_rss: Option<u64>,
    /// Whether the oracle was still running at its bound.
    pub(super) timed_out: bool,
}

/// Cargo under one run's work root.
pub(super) struct Cargo<'run> {
    /// The work root; its `target` is the one every trial builds into.
    work: &'run Path,
    /// The children the run owns.
    children: &'run Children,
    /// The environment every cargo process sees.
    env: BTreeMap<String, String>,
    /// How long one build may take.
    build_bound: Duration,
    /// How long one oracle run may take.
    oracle_bound: Duration,
}

/// A command line from string slices.
fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// `milliseconds` since `started`.
fn milliseconds(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

impl<'run> Cargo<'run> {
    /// Cargo building into `work/target`, under the bounds given.
    pub(super) fn new(
        work: &'run Path,
        children: &'run Children,
        build_bound: Duration,
        oracle_bound: Duration,
    ) -> Self {
        let mut env = inherited_env();
        forget_launched_crate(&mut env);
        // A trial is graded on its own code, not on the host's warning policy:
        // under CI's `CARGO_BUILD_WARNINGS=deny` every trial read
        // `compiled=false`, references that build clean included. Cargo's default
        // is pinned here, and the environment outranks any config file.
        env.insert("CARGO_BUILD_WARNINGS".to_owned(), "warn".to_owned());
        env.insert(
            "CARGO_TARGET_DIR".to_owned(),
            work.join("target").display().to_string(),
        );
        Self {
            work,
            children,
            env,
            build_bound,
            oracle_bound,
        }
    }

    /// The exclusive lock, held until the returned file is dropped.
    pub(super) fn gate(&self) -> Result<File, BenchError> {
        let path = self.work.join(GATE_FILE);
        let file = match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => file,
            Err(cause) => return fail(BenchError::Io { path, cause }, "gate"),
        };
        match file.lock() {
            Ok(()) => Ok(file),
            Err(cause) => fail(BenchError::Io { path, cause }, "gate"),
        }
    }

    /// `cargo build --locked --offline` in `trial`.
    pub(super) fn build(&self, trial: &Path) -> Result<Built, BenchError> {
        let _gate = self.gate()?;
        let log_path = trial.join("build.log");
        let log = match File::create(&log_path) {
            Ok(file) => file,
            Err(cause) => {
                return fail(
                    BenchError::Io {
                        path: log_path,
                        cause,
                    },
                    "build",
                );
            }
        };
        let command = argv(&["cargo", "build", "--locked", "--offline"]);
        let started = Instant::now();
        let code = self.children.run(
            &Launch {
                argv: &command,
                root: trial,
                env: &self.env,
                stdin: None,
                bound: self.build_bound,
            },
            Some(&log),
        );
        let wall_ms = milliseconds(started);
        let bytes = match fs::read(&log_path) {
            Ok(bytes) => bytes,
            Err(cause) => {
                return fail(
                    BenchError::Io {
                        path: log_path,
                        cause,
                    },
                    "build",
                );
            }
        };
        Ok(Built {
            ok: code == 0,
            log: String::from_utf8_lossy(&bytes).into_owned(),
            wall_ms,
        })
    }

    /// The oracle in `trial`, in two phases: `cargo test --locked --offline
    /// --no-run` compiles it under the build bound, then `cargo test --locked
    /// --offline -- --test-threads=1` runs it under the oracle bound, timed.
    ///
    /// The oracle bound covers the oracle's own run, never its compile: a bound
    /// that covered both measured the host's load (a cold compile at load 70 cut
    /// oracles off in CI runs 38985141189 and 39006985065), so a test of the stop
    /// had to measure the host first and wait out a bound of up to 90 s. The
    /// wall time, peak resident set and timeout are the run phase's. A compile
    /// that fails or times out is reported as the oracle's output with no run,
    /// so its clauses read as not run.
    pub(super) fn test(&self, trial: &Path) -> Result<Tested, BenchError> {
        let _gate = self.gate()?;
        let compiled = self.children.capture(&Launch {
            argv: &argv(&["cargo", "test", "--locked", "--offline", "--no-run"]),
            root: trial,
            env: &self.env,
            stdin: None,
            bound: self.build_bound,
        });
        if compiled.code != 0 {
            return Ok(Tested {
                output: format!("{}{}", compiled.stdout, compiled.stderr),
                wall_ms: 0.0,
                peak_rss: None,
                timed_out: compiled.code == TIMED_OUT,
            });
        }
        let timer = on_path(TIME_TOOL, std::env::var_os("PATH").as_deref())
            .filter(|timer| takes_flag(timer))
            .and_then(|timer| timer.to_str().map(str::to_owned));
        let mut command = match timer.as_deref() {
            Some(timer) => argv(&[timer, TIME_FLAG, "cargo"]),
            None => argv(&["cargo"]),
        };
        command.extend(argv(&[
            "test",
            "--locked",
            "--offline",
            "--",
            "--test-threads=1",
        ]));
        let started = Instant::now();
        let captured = self.children.capture(&Launch {
            argv: &command,
            root: trial,
            env: &self.env,
            stdin: None,
            bound: self.oracle_bound,
        });
        let wall_ms = milliseconds(started);
        let peak_rss = if timer.is_some() {
            peak_rss_bytes(&captured.stderr)
        } else {
            None
        };
        Ok(Tested {
            output: format!("{}{}", captured.stdout, captured.stderr),
            wall_ms,
            peak_rss,
            timed_out: captured.code == TIMED_OUT,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{TIME_TOOL, on_path};

    /// The timed oracle runs only when `time` is found: through `PATH`, never as a
    /// file in the working directory (risk review b77a11bb, finding 2).
    #[test]
    fn the_time_tool_is_found_through_path_and_nowhere_else() -> Result<(), std::io::Error> {
        let dir = std::env::temp_dir().join(format!("lwc-on-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(TIME_TOOL), b"")?;
        let found = on_path(TIME_TOOL, Some(dir.as_os_str())) == Some(dir.join(TIME_TOOL));
        let absent = on_path("lwc-no-such-tool", Some(dir.as_os_str())).is_none();
        let unset = on_path(TIME_TOOL, None).is_none();
        let empty_entry = on_path(TIME_TOOL, Some(std::ffi::OsStr::new(""))).is_none();
        std::fs::remove_dir_all(&dir)?;
        assert!(found, "a time on PATH is found");
        assert!(absent, "a tool on no PATH entry is not found");
        assert!(unset, "no PATH finds nothing");
        assert!(empty_entry, "an empty entry names no directory");
        Ok(())
    }
}

#[cfg(test)]
mod flag_probe {
    use std::path::Path;

    use super::takes_flag;

    /// A timer that refuses the flag runs the oracle untimed instead of not at all (risk
    /// review 9a3bb579): `true` stands in for a timer that takes it, `false` for GNU
    /// `time` refusing `-l`, and a missing tool for one that cannot start.
    #[test]
    fn a_timer_that_refuses_the_flag_is_not_used() {
        assert!(
            takes_flag(Path::new("true")),
            "a timer that takes the flag is used"
        );
        assert!(
            !takes_flag(Path::new("false")),
            "a timer that refuses it is not"
        );
        assert!(
            !takes_flag(Path::new("lwc-no-such-timer")),
            "a missing timer is not"
        );
    }
}
