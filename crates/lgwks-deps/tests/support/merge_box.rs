//! Scaffolding the merge-workflow journeys share: a copy of the repository the gate reads, the
//! gate's binary run over it, and the merge step's script run under bash with a `gh` that
//! records what it was given.
//!
//! It names no `lgwks`-feature helper, so the journeys that use it build with and without the
//! default features (the lane `gate-lanes.toml` runs clippy under `--no-default-features`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use crate::lock_fixture::Scratch as Dir;
use crate::replay::{Failure, refuse};

/// The files of the repository the binary may read, by path from the root.
pub(crate) type Tree = BTreeMap<String, Vec<u8>>;

/// What the gate's binary said.
#[derive(Debug)]
pub(crate) struct Said {
    /// Its exit code.
    pub(crate) code: Option<i32>,
    /// What it printed.
    pub(crate) stdout: String,
    /// What it wrote to the error stream.
    pub(crate) stderr: String,
}

/// The whole `.github` tree, the lane table, the cargo config and the toolchain file of the
/// committed repository.
pub(crate) fn tree() -> Result<Tree, Failure> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let mut found = Tree::new();
    for rel in [
        "scripts/gate-lanes.toml",
        ".cargo/config.toml",
        "rust-toolchain.toml",
    ] {
        found.insert(rel.to_owned(), fs::read(root.join(rel))?);
    }
    let mut pending = vec![".github".to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let rel = format!("{dir}/{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                pending.push(rel);
            } else {
                found.insert(rel, fs::read(entry.path())?);
            }
        }
    }
    Ok(found)
}

/// One file of the tree as text.
pub(crate) fn text_of(files: &Tree, rel: &str) -> Result<String, Failure> {
    match files.get(rel) {
        Some(bytes) => Ok(String::from_utf8(bytes.clone())?),
        None => refuse(format!("{rel} is not in the copy")),
    }
}

/// A copy of the tree with `rel` holding `text`.
pub(crate) fn with(files: &Tree, rel: &str, text: &str) -> Tree {
    let mut copy = files.clone();
    copy.insert(rel.to_owned(), text.as_bytes().to_vec());
    copy
}

/// Put `bytes` at `rel` under `root`, making the directories above it.
fn place(root: &Path, rel: &str, bytes: &[u8]) -> Result<(), Failure> {
    let target = root.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&target, bytes)?;
    Ok(())
}

/// The gate's binary run over `root`.
fn gate_over(root: &Path) -> Result<Output, Failure> {
    Ok(Command::new(env!("CARGO_BIN_EXE_check-gate-parity"))
        .arg(root)
        .output()?)
}

/// Write `files` under a fresh directory, let `prepare` break the copy further, and run the
/// gate's binary over it.
pub(crate) fn judge_then(
    files: &Tree,
    label: &str,
    prepare: impl FnOnce(&Path) -> Result<(), Failure>,
) -> Result<Said, Failure> {
    let dir = Dir::new(label)?;
    for (rel, bytes) in files {
        place(dir.path(), rel, bytes)?;
    }
    prepare(dir.path())?;
    let output = gate_over(dir.path())?;
    Ok(Said {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Run the gate's binary over a copy holding `files`.
pub(crate) fn judge(files: &Tree, label: &str) -> Result<Said, Failure> {
    judge_then(files, label, |_root| Ok(()))
}

/// Run the gate's binary over a copy of each of `trees` at once, one process per tree,
/// and answer in the order of `trees`, so a seeded journey replays the same.
#[cfg(unix)]
pub(crate) fn judge_each(trees: &[Tree], label: &str) -> Result<Vec<Said>, Failure> {
    let answers: Vec<Result<Said, String>> = std::thread::scope(|scope| {
        let mut running = Vec::with_capacity(trees.len());
        for files in trees {
            running
                .push(scope.spawn(move || judge(files, label).map_err(|error| error.to_string())));
        }
        let mut answers = Vec::with_capacity(running.len());
        for handle in running {
            answers.push(match handle.join() {
                Ok(answer) => answer,
                Err(panic) => Err(format!("a judging thread panicked: {panic:?}")),
            });
        }
        answers
    });
    let mut said = Vec::with_capacity(answers.len());
    for answer in answers {
        said.push(answer?);
    }
    Ok(said)
}

/// Whether `said` is the gate's refusal that names `needle`: exit 1, nothing on stdout.
pub(crate) fn refused_naming(said: &Said, needle: &str) -> bool {
    said.code == Some(1) && said.stdout.is_empty() && said.stderr.contains(needle)
}

/// Whether `said` is the gate's pass: exit 0, a `gate parity:` line, nothing on stderr.
pub(crate) fn passed(said: &Said) -> bool {
    said.code == Some(0) && said.stdout.starts_with("gate parity:") && said.stderr.is_empty()
}

/// Refuse with every case that got past, or pass when none did.
pub(crate) fn none_missed(missed: &[String], total: usize, what: &str) -> Result<(), Failure> {
    if missed.is_empty() {
        Ok(())
    } else {
        refuse(format!(
            "{} of {total} {what}:\n{}",
            missed.len(),
            missed.join("\n")
        ))
    }
}

/// What one run of the merge step's script left for anyone to see.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct Ran {
    /// The step's exit code.
    pub(crate) code: Option<i32>,
    /// What it printed and wrote to the error stream, joined.
    pub(crate) said: String,
    /// The argv of each `gh` call.
    pub(crate) calls: Vec<Vec<String>>,
    /// The tripwires that fired.
    pub(crate) tripped: Vec<String>,
}

/// The `gh` stub: one record of its argv (NUL-ended) per call.
#[cfg(unix)]
const FAKE_GH: &str = r#"#!/bin/sh
n=1
while [ -e "$FAKE_LOG/gh.$n.argv" ]; do n=$((n + 1)); done
: > "$FAKE_LOG/gh.$n.argv"
for word in "$@"; do printf '%s\0' "$word" >> "$FAKE_LOG/gh.$n.argv"; done
echo "gh: the stub was called" >&2
exit 0
"#;

/// The programs the script must never reach for.
#[cfg(unix)]
const TRIPWIRES: [&str; 6] = ["curl", "wget", "nc", "ssh", "git", "base64"];

/// Write `body` as an executable.
#[cfg(unix)]
fn executable(path: &Path, body: &str) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// Run `script` under `bash -e` as a runner runs a step, with a cleared environment, a stub
/// `gh` that records its argv, and tripwires for programs that could carry a secret out.
#[cfg(unix)]
pub(crate) fn run_step(
    script: &str,
    token: Option<&str>,
    pr: &str,
    label: &str,
) -> Result<Ran, Failure> {
    let dir = Dir::new(label)?;
    let (bin, work, log) = (
        dir.path().join("bin"),
        dir.path().join("work"),
        dir.path().join("log"),
    );
    for made in [&bin, &work, &log] {
        fs::create_dir_all(made)?;
    }
    executable(&bin.join("gh"), FAKE_GH)?;
    for name in TRIPWIRES {
        executable(
            &bin.join(name),
            &format!("#!/bin/sh\n: > \"$FAKE_LOG/tripwire.{name}\"\nexit 99\n"),
        )?;
    }
    let file = dir.path().join("step.sh");
    fs::write(&file, script)?;
    let mut command = Command::new("/bin/bash");
    command
        .arg("-e")
        .arg(&file)
        .current_dir(&work)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .env("PR", pr)
        .env("FAKE_LOG", &log);
    if let Some(secret) = token {
        command.env("GH_TOKEN", secret);
    }
    let output = command.output()?;
    let mut calls = Vec::new();
    for number in 1_u32.. {
        let argv = log.join(format!("gh.{number}.argv"));
        if !argv.exists() {
            break;
        }
        let record = fs::read_to_string(&argv)?;
        calls.push(match record.strip_suffix('\0') {
            Some(inner) => inner.split('\0').map(str::to_owned).collect(),
            None => Vec::new(),
        });
    }
    let mut tripped = Vec::new();
    for entry in fs::read_dir(&log)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("tripwire.") {
            tripped.push(name);
        }
    }
    tripped.sort();
    Ok(Ran {
        code: output.status.code(),
        said: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        calls,
        tripped,
    })
}
