//! A runner's world for the workspace layer's steps (ADR 0128): a git checkout of a small
//! workspace, a layer to lay or pack, and the step's own text run under bash.
//!
//! Shared by the adversary families over the pack, the lay and the prune. It reads the repository's
//! action files as text and runs their `run:` bodies, so a test holds the promise and not the
//! step's spelling.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use crate::replay::{Failure, refuse};

/// The blobs a layer was built from, at the root of its `target`.
pub(crate) const RECORD: &str = ".lgwks-ws-sources";

/// When a checkout wrote its files, in seconds since 1970 (2023-11-14).
pub(crate) const CHECKOUT: u64 = 1_700_000_000;

/// 2001-01-01: the lay dates a proven source to 2000-01-01, before this.
pub(crate) const Y2001: u64 = 978_307_200;

/// The files cargo writes for the two members of the fixture, relative to `target`.
pub(crate) const MEMBER_FILES: [&str; 5] = [
    "debug/deps/libalpha_core-0123456789abcdef.rlib",
    "debug/deps/alpha_core-0123456789abcdef.d",
    "debug/.fingerprint/alpha_core-0123456789abcdef/lib-alpha_core.json",
    "debug/.fingerprint/beta-tool-fedcba9876543210/bin-beta-tool",
    "debug/beta-tool",
];

/// The text of a file of the repository.
pub(crate) fn repo_file(rel: &str) -> Result<String, Failure> {
    Ok(fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel),
    )?)
}

/// The text of `.github/actions/<name>/action.yml`.
pub(crate) fn action(name: &str) -> Result<String, Failure> {
    repo_file(&format!(".github/actions/{name}/action.yml"))
}

/// The directory of the system holding the tool `name`.
pub(crate) fn tool_dir(name: &str) -> Result<PathBuf, Failure> {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        if Path::new(dir).join(name).is_file() {
            return Ok(PathBuf::from(dir));
        }
    }
    refuse(format!("no {name} on the system paths"))
}

/// Sets the modification time of the regular file `path` to `secs` after 1970.
pub(crate) fn set_time(path: &Path, secs: u64) -> Result<(), Failure> {
    fs::File::options().write(true).open(path)?.set_modified(
        UNIX_EPOCH
            .checked_add(Duration::from_secs(secs))
            .ok_or("a time past the end of the clock")?,
    )?;
    Ok(())
}

/// The modification time of `path` (a link is followed) in seconds since 1970.
pub(crate) fn mtime(path: &Path) -> Result<u64, Failure> {
    Ok(fs::metadata(path)?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_secs())
}

/// Runs git in the checkout of `scratch`, with a fixed identity and no host configuration.
pub(crate) fn git(scratch: &Path, args: &[&str]) -> Result<String, Failure> {
    let home = scratch.join("home").display().to_string();
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(scratch.join("checkout"))
        .args(args)
        .env_clear();
    for (name, value) in [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", home.as_str()),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_AUTHOR_NAME", "sim"),
        ("GIT_AUTHOR_EMAIL", "sim@invalid"),
        ("GIT_COMMITTER_NAME", "sim"),
        ("GIT_COMMITTER_EMAIL", "sim@invalid"),
    ] {
        command.env(name, value);
    }
    let out = command.output()?;
    if !out.status.success() {
        return refuse(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// A scratch directory holding a git checkout of a two-member workspace at `ws` with its lockfile,
/// and whatever `extra(checkout, scratch)` adds before the one commit.
pub(crate) fn fixture(
    label: &str,
    ws: &str,
    extra: impl FnOnce(&Path, &Path) -> Result<(), Failure>,
) -> Result<PathBuf, Failure> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-wsl-adv-{label}"));
    if scratch.exists() {
        fs::remove_dir_all(&scratch)?;
    }
    let checkout = scratch.join("checkout");
    let root = checkout.join(ws);
    fs::create_dir_all(root.join("alpha_core/src"))?;
    fs::create_dir_all(root.join("beta-tool/src"))?;
    fs::create_dir_all(scratch.join("home"))?;
    fs::create_dir_all(scratch.join("temp"))?;
    let members = "members = [\"alpha_core\", \"beta-tool\"]";
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nresolver = \"3\"\n{members}\n"),
    )?;
    for (dir, name, source, text) in [
        ("alpha_core", "alpha_core", "lib.rs", ""),
        ("beta-tool", "beta-tool", "main.rs", "fn main() {}\n"),
    ] {
        let manifest =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        fs::write(root.join(dir).join("Cargo.toml"), manifest)?;
        fs::write(root.join(dir).join("src").join(source), text)?;
    }
    let locked = Command::new(env!("CARGO"))
        .args(["generate-lockfile", "--offline"])
        .current_dir(&root)
        .env("CARGO_HOME", scratch.join("home"))
        .stderr(Stdio::null())
        .status()?;
    if !locked.success() {
        return refuse("cargo generate-lockfile failed on the scratch workspace");
    }
    extra(&checkout, &scratch)?;
    git(&scratch, &["init", "-q"])?;
    git(&scratch, &["add", "."])?;
    git(&scratch, &["commit", "-qm", "fixture"])?;
    Ok(scratch)
}

/// What one run of a step left behind.
pub(crate) struct Ran {
    /// Whether bash exited zero.
    pub(crate) success: bool,
    /// What the step printed.
    pub(crate) stdout: String,
    /// `GITHUB_OUTPUT` afterwards.
    pub(crate) output: String,
    /// `GITHUB_ENV` afterwards.
    pub(crate) exported: String,
}

/// Runs `body` under bash in the checkout of `scratch` with exactly `env`, the directories of
/// `front` first on `PATH`.
pub(crate) fn run(
    scratch: &Path,
    body: &str,
    env: &[(&str, String)],
    front: &[PathBuf],
) -> Result<Ran, Failure> {
    let (output, exported) = (scratch.join("output"), scratch.join("env"));
    fs::write(&output, "")?;
    fs::write(&exported, "")?;
    let cargo_dir = Path::new(env!("CARGO"))
        .parent()
        .ok_or("cargo has no directory")?;
    let mut path: Vec<String> = front.iter().map(|dir| dir.display().to_string()).collect();
    path.extend([
        cargo_dir.display().to_string(),
        tool_dir("jq")?.display().to_string(),
    ]);
    path.push("/usr/bin:/bin".to_owned());
    let world = [
        ("PATH", path.join(":")),
        ("HOME", scratch.join("home").display().to_string()),
        ("CARGO_HOME", scratch.join("home").display().to_string()),
        ("RUNNER_TEMP", scratch.join("temp").display().to_string()),
        ("GITHUB_OUTPUT", output.display().to_string()),
        ("GITHUB_ENV", exported.display().to_string()),
    ];
    let mut command = Command::new("/bin/bash");
    command
        .arg("-c")
        .arg(body)
        .current_dir(scratch.join("checkout"))
        .env_clear();
    command.envs(world.iter().map(|pair| (pair.0, pair.1.as_str())));
    command.envs(env.iter().map(|pair| (pair.0, pair.1.as_str())));
    let out = command.output()?;
    Ok(Ran {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        output: fs::read_to_string(&output)?,
        exported: fs::read_to_string(&exported)?,
    })
}

/// Writes an empty file at `rel` under `target`.
pub(crate) fn touch(target: &Path, rel: &str) -> Result<(), Failure> {
    let path = target.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, "")?;
    Ok(())
}

/// The paths of the files under `dir` that are not directories, relative to it.
pub(crate) fn walk(dir: &Path) -> Result<BTreeSet<String>, Failure> {
    let mut found = BTreeSet::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next)? {
            let path = entry?.path();
            if fs::symlink_metadata(&path)?.is_dir() {
                pending.push(path);
            } else {
                found.insert(path.strip_prefix(dir)?.to_string_lossy().into_owned());
            }
        }
    }
    Ok(found)
}

/// Unpacks `layer` into a fresh directory beside it; the directory and the files it held.
pub(crate) fn unpacked(layer: &Path, label: &str) -> Result<(PathBuf, BTreeSet<String>), Failure> {
    let into = layer
        .parent()
        .ok_or("the layer has no directory")?
        .join(format!("unpacked-{label}"));
    if into.exists() {
        fs::remove_dir_all(&into)?;
    }
    fs::create_dir_all(&into)?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(layer)
        .arg("-C")
        .arg(&into)
        .status()?;
    if !status.success() {
        return refuse(format!("tar could not unpack {}", layer.display()));
    }
    let files = walk(&into)?;
    Ok((into, files))
}

/// The layer a main push would have saved: `files` in order, each with its bytes and time, then
/// the record of `git ls-files -s` as the checkout holds it now when `record` is set.
pub(crate) fn make_layer(
    scratch: &Path,
    files: &[(&str, Vec<u8>, u64)],
    record: bool,
) -> Result<PathBuf, Failure> {
    let packed = scratch.join("packed");
    if packed.exists() {
        fs::remove_dir_all(&packed)?;
    }
    fs::create_dir_all(&packed)?;
    let mut names = Vec::new();
    for file in files {
        let (rel, bytes, secs) = (file.0, &file.1, file.2);
        let path = packed.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, bytes)?;
        set_time(&path, secs)?;
        names.push(format!("./{rel}"));
    }
    if record {
        fs::write(
            packed.join(RECORD),
            git(scratch, &["-c", "core.quotepath=off", "ls-files", "-s"])?,
        )?;
        names.push(format!("./{RECORD}"));
    }
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    let made = Command::new("tar")
        .arg("-cf")
        .arg(&layer)
        .arg("-C")
        .arg(&packed)
        .args(&names)
        .status()?;
    if !made.success() {
        return refuse("tar could not build the fixture layer");
    }
    Ok(layer)
}

/// Gives each of `rels` under the checkout the checkout's time.
pub(crate) fn stamp_checkout(scratch: &Path, rels: &[&str]) -> Result<(), Failure> {
    for rel in rels {
        set_time(&scratch.join("checkout").join(rel), CHECKOUT)?;
    }
    Ok(())
}

/// The text after `prefix` on the first line of `text` that starts with it once indented.
pub(crate) fn line_after<'a>(text: &'a str, prefix: &str) -> Result<&'a str, Failure> {
    text.lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix))
        .ok_or_else(|| format!("no line starts with {prefix:?}").into())
}
