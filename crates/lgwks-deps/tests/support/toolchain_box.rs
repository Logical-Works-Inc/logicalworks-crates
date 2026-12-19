//! The scratch a step of the `hosted-rust` action or of a workflow runs in under
//! bash, and the draws of a toolchain name, shared by the three journeys that hold
//! `rust-toolchain.toml` to be the one place the nightly is named (#1282).
//!
//! A [`Scratch`] is a directory with a `bin/` first on the `PATH`. Fakes put there
//! log every call they get as `name[arg][arg]`, so a journey reads what the step
//! asked of `rustup` and `docker` and never what the step's text says.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::sim::Rng;

/// What a journey returns.
pub(crate) type TestResult = Result<(), Box<dyn Error>>;

/// The action that resolves and installs the toolchain.
pub(crate) const ACTION: &str = ".github/actions/hosted-rust/action.yml";

/// The repository root.
pub(crate) fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A file of the repository, as text.
pub(crate) fn read(rel: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// A dated nightly's name, from the seed. The day stays in `1..=14` so
/// [`another`] always has a different date to move to.
pub(crate) fn nightly(rng: &mut Rng) -> String {
    let year = rng.between(2026, 2028);
    let month = rng.between(1, 12);
    let day = rng.between(1, 14);
    format!("nightly-{year:04}-{month:02}-{day:02}")
}

/// A release's name, from the seed.
pub(crate) fn release(rng: &mut Rng) -> String {
    let minor = rng.between(90, 120);
    let patch = rng.between(0, 9);
    format!("1.{minor}.{patch}")
}

/// Another nightly: the same month with its day a fortnight away, on when the
/// day is 14 or less and back otherwise, so any real day maps to another real
/// day in `1..=28`, the repository's own pin included.
pub(crate) fn another(name: &str) -> Result<String, Box<dyn Error>> {
    let count = name.chars().count();
    let head: String = name.chars().take(count.saturating_sub(2)).collect();
    let tail: String = name.chars().skip(count.saturating_sub(2)).collect();
    let day: u32 = tail.parse()?;
    let moved = if day <= 14 {
        day.saturating_add(14)
    } else {
        day.saturating_sub(14)
    };
    Ok(format!("{head}{moved:02}"))
}

/// A `rust-toolchain.toml` that names `channel` in one of the shapes a person or
/// a Windows checkout leaves it in: `shape` `1` is CRLF, `2` has no spaces around
/// `=`, `3` a note after the value, `4` no final newline, `5` a commented older
/// date above the key, any other the plain file.
pub(crate) fn toolchain_toml(shape: u32, channel: &str) -> String {
    let lf = match shape {
        2 => format!("# the one source\n[toolchain]\nchannel=\"{channel}\"\n"),
        3 => format!(
            "[toolchain]\nchannel = \"{channel}\" # bump with care\ncomponents = [\"clippy\"]\n"
        ),
        4 => format!("[toolchain]\nchannel = \"{channel}\""),
        5 => format!(
            "[toolchain]\ncomponents = [\"clippy\"]\n# channel = \"nightly-2020-01-01\"\nchannel = \"{channel}\"\n"
        ),
        _ => format!(
            "[toolchain]\nchannel = \"{channel}\"\ncomponents = [\"clippy\", \"rustfmt\"]\n"
        ),
    };
    if shape == 1 {
        lf.replace('\n', "\r\n")
    } else {
        lf
    }
}

/// What one bash run left behind.
pub(crate) struct Ran {
    /// The exit code.
    pub(crate) code: Option<i32>,
    /// Standard output.
    pub(crate) stdout: String,
    /// Standard error.
    pub(crate) stderr: String,
    /// What the run appended to `GITHUB_OUTPUT`.
    pub(crate) output: String,
    /// What the run appended to `GITHUB_ENV`.
    pub(crate) env_file: String,
    /// Every call a fake made: the program and its arguments, in order.
    pub(crate) calls: Vec<Call>,
}

/// One call a fake got.
#[derive(Debug)]
pub(crate) struct Call {
    /// The program the fake stands for.
    pub(crate) name: String,
    /// Its arguments, each one element.
    pub(crate) args: Vec<String>,
}

impl Ran {
    /// The first argument of every call to `tool`, in order.
    pub(crate) fn verbs(&self, tool: &str) -> Vec<String> {
        self.calls
            .iter()
            .filter(|call| call.name == tool)
            .filter_map(|call| call.args.first().cloned())
            .collect()
    }

    /// The calls to `tool` whose arguments begin with `head`.
    pub(crate) fn with_head(&self, tool: &str, head: &[&str]) -> Vec<&Vec<String>> {
        self.calls
            .iter()
            .filter(|call| {
                call.name == tool
                    && call.args.len() >= head.len()
                    && call.args.iter().zip(head).all(|(have, want)| have == want)
            })
            .map(|call| &call.args)
            .collect()
    }

    /// The toolchains `rustup toolchain uninstall` was asked for, sorted.
    pub(crate) fn uninstalled(&self) -> Vec<String> {
        let mut gone: Vec<String> = self
            .with_head("rustup", &["toolchain", "uninstall"])
            .iter()
            .filter_map(|args| args.get(2).cloned())
            .collect();
        gone.sort_unstable();
        gone
    }
}

/// One call line of a fake: `name[arg][arg]`.
fn parse_call(line: &str) -> Call {
    match line.split_once('[') {
        Some((name, rest)) => {
            let inner = match rest.strip_suffix(']') {
                Some(cut) => cut,
                None => rest,
            };
            Call {
                name: name.to_owned(),
                args: inner.split("][").map(str::to_owned).collect(),
            }
        }
        None => Call {
            name: line.to_owned(),
            args: Vec::new(),
        },
    }
}

/// A scratch root with a `bin/` of fakes first on the `PATH`.
pub(crate) struct Scratch {
    /// The root, the working directory of every run.
    root: PathBuf,
}

impl Scratch {
    /// A fresh root named for the case, with the two tools a macOS host lacks.
    pub(crate) fn new(case: &str) -> Result<Self, Box<dyn Error>> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-source-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(root.join("bin"))?;
        let scratch = Self { root };
        scratch.bin(
            "sha256sum",
            "for dir in /usr/bin /bin /usr/local/bin /opt/homebrew/bin; do\n  [ -x \"$dir/sha256sum\" ] && exec \"$dir/sha256sum\" \"$@\"\ndone\nexec /usr/bin/shasum -a 256 \"$@\"\n",
        )?;
        scratch.bin("timeout", "shift\nexec \"$@\"\n")?;
        Ok(scratch)
    }

    /// Writes a file under the root.
    pub(crate) fn put(&self, rel: &str, text: &str) -> TestResult {
        let target = self.root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(target, text)?;
        Ok(())
    }

    /// Writes an executable `sh` fake into `bin/`.
    pub(crate) fn bin(&self, name: &str, script: &str) -> TestResult {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    /// Installs a `name` that logs its argv to `calls.log` and then runs `rest`.
    pub(crate) fn logging_bin(&self, name: &str, rest: &str) -> TestResult {
        let log = self.root.join("calls.log");
        let script = format!(
            "printf '%s' '{name}' >> '{log}'\nfor arg in \"$@\"; do printf '[%s]' \"$arg\" >> '{log}'; done\necho >> '{log}'\n{rest}",
            log = log.display()
        );
        self.bin(name, &script)
    }

    /// Whether the root holds `rel`.
    pub(crate) fn has(&self, rel: &str) -> bool {
        self.root.join(rel).exists()
    }

    /// Runs `body` under bash with `env`, the runner's three files empty first.
    pub(crate) fn run(&self, body: &str, env: &[(&str, &str)]) -> Result<Ran, Box<dyn Error>> {
        for name in ["out", "genv", "calls.log"] {
            fs::write(self.root.join(name), "")?;
        }
        let output = Command::new("/bin/bash")
            .arg("-c")
            .arg(body)
            .current_dir(&self.root)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("GITHUB_OUTPUT", self.root.join("out"))
            .env("GITHUB_ENV", self.root.join("genv"))
            .env("GITHUB_ACTOR", "octo")
            .envs(env.iter().copied())
            .output()?;
        let calls = fs::read_to_string(self.root.join("calls.log"))?
            .lines()
            .map(parse_call)
            .collect();
        Ok(Ran {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            output: fs::read_to_string(self.root.join("out"))?,
            env_file: fs::read_to_string(self.root.join("genv"))?,
            calls,
        })
    }

    /// Removes the root.
    pub(crate) fn finish(self) -> TestResult {
        fs::remove_dir_all(&self.root)?;
        Ok(())
    }
}

/// The body of the action's `Resolve the toolchain` step.
pub(crate) fn resolve_body() -> Result<String, Box<dyn Error>> {
    step_body(&read(ACTION)?, "Resolve the toolchain")
}

/// The body of the action's step that installs the pinned toolchain alone.
pub(crate) fn pinned_body() -> Result<String, Box<dyn Error>> {
    step_body(&read(ACTION)?, "Set up the pinned toolchain alone")
}
