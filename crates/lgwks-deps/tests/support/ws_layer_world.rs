//! A step of the workspace layer's actions (ADR 0128), run under bash with its own committed text,
//! so a test holds the promise and not the step's spelling.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::replay::{Failure, refuse};

/// The text of `.github/actions/<name>/action.yml`.
pub(crate) fn action(name: &str) -> Result<String, Failure> {
    Ok(fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/actions")
            .join(name)
            .join("action.yml"),
    )?)
}

/// The directory of the system holding the tool `name`.
fn tool_dir(name: &str) -> Result<PathBuf, Failure> {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        if Path::new(dir).join(name).is_file() {
            return Ok(PathBuf::from(dir));
        }
    }
    refuse(format!("no {name} on the system paths"))
}

/// What one run of a step left behind.
pub(crate) struct Ran {
    /// Whether bash exited zero.
    pub(crate) success: bool,
    /// What the step printed.
    pub(crate) stdout: String,
    /// `GITHUB_OUTPUT` afterwards.
    pub(crate) output: String,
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
    })
}

/// The text after `prefix` on the first line of `text` that starts with it once indented.
pub(crate) fn line_after<'a>(text: &'a str, prefix: &str) -> Result<&'a str, Failure> {
    text.lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix))
        .ok_or_else(|| format!("no line starts with {prefix:?}").into())
}
