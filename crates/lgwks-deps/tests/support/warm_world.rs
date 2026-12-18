//! A runner's world for the toolchain warm: the steps of `warm-toolchain` and of
//! `hosted-rust` run under bash in a scratch checkout, a fake `rustup`, a calendar
//! to say what a dated nightly is, and the callers read from the committed
//! workflows. The oracles are written here, never read back from the actions.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::sim::Rng;

/// The warm action.
pub(crate) const WARM_ACTION: &str = ".github/actions/warm-toolchain/action.yml";

/// The hosted-rust action.
pub(crate) const HOSTED_ACTION: &str = ".github/actions/hosted-rust/action.yml";

/// The warm step.
pub(crate) const WARM_STEP: &str = "Take the toolchain a warm run names";

/// A year that is not a leap year, so its 29th of February is not a date.
pub(crate) const COMMON_YEAR: u32 = 2027;

/// The root of the tree under test: the repository, or the copy a mutation run names.
pub(crate) fn repo() -> PathBuf {
    match std::env::var_os("SIM_TOOLCHAIN_WARM_ROOT") {
        Some(root) => PathBuf::from(root),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
    }
}

/// The text of a file of the tree under test.
pub(crate) fn read(rel: &str) -> Result<String, Failure> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// A scratch directory, emptied when the next test of the same label asks for it.
#[derive(Debug)]
pub(crate) struct Scratch {
    /// The directory.
    pub(crate) root: PathBuf,
}

impl Scratch {
    /// A new empty directory named for `label`.
    pub(crate) fn new(label: &str) -> Result<Self, Failure> {
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-toolchain-warm-{label}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }
}

/// What one step run did.
#[derive(Debug)]
pub(crate) struct Ran {
    /// Whether it exited zero.
    pub(crate) ok: bool,
    /// Everything it printed, both streams.
    pub(crate) said: String,
}

/// `PATH` with `front` ahead of the system's.
pub(crate) fn path_with(front: Option<&Path>) -> String {
    match front {
        Some(dir) => format!("{}:/usr/bin:/bin", dir.display()),
        None => "/usr/bin:/bin".to_owned(),
    }
}

/// Runs `body` under bash in `root` with `env` and nothing else.
pub(crate) fn bash(
    root: &Path,
    body: &str,
    env: &[(&str, &str)],
    front: Option<&Path>,
) -> Result<Ran, Failure> {
    let output = Command::new("bash")
        .arg("-c")
        .arg(body)
        .current_dir(root)
        .env_clear()
        .env("PATH", path_with(front))
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()?;
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(Ran {
        ok: output.status.success(),
        said,
    })
}

/// What a warm left in a checkout.
#[derive(Debug)]
pub(crate) struct Warmed {
    /// The step ran and exited zero.
    pub(crate) ok: bool,
    /// What it printed.
    pub(crate) said: String,
    /// The toolchain file afterwards, when there is one.
    pub(crate) file: Option<Vec<u8>>,
    /// What it wrote to `GITHUB_OUTPUT`.
    pub(crate) out: String,
    /// Every name in the checkout afterwards.
    pub(crate) names: BTreeSet<String>,
}

/// The names in `root`, sorted.
pub(crate) fn names_in(root: &Path) -> Result<BTreeSet<String>, Failure> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        names.insert(entry?.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// The names `list` spells, as a set.
pub(crate) fn name_set(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

/// The toolchain file of `root`.
pub(crate) fn toolchain_file(root: &Path) -> PathBuf {
    root.join("rust-toolchain.toml")
}

/// Runs the warm step for `asked` in a checkout holding `file`, or the one already there.
pub(crate) fn warm_in(
    scratch: &Scratch,
    file: Option<&[u8]>,
    asked: &str,
) -> Result<Warmed, Failure> {
    let root = &scratch.root;
    if let Some(bytes) = file {
        fs::write(toolchain_file(root), bytes)?;
    }
    let out = root.join("out");
    fs::write(&out, "")?;
    let body = step_body(&read(WARM_ACTION)?, WARM_STEP)?;
    let out_path = out.display().to_string();
    let ran = bash(
        root,
        &body,
        &[("WARM", asked), ("GITHUB_OUTPUT", &out_path)],
        None,
    )?;
    Ok(Warmed {
        ok: ran.ok,
        said: ran.said,
        file: fs::read(toolchain_file(root)).ok(),
        out: fs::read_to_string(&out)?,
        names: names_in(root)?,
    })
}

/// A leap year of the Gregorian calendar.
pub(crate) fn leap(year: u32) -> bool {
    let by = |divisor: u32| year.checked_rem(divisor) == Some(0);
    (by(4) && !by(100)) || by(400)
}

/// The days of `month` in `year`.
pub(crate) fn days_in(year: u32, month: u32) -> u32 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The three numbers of an ASCII `YYYY-MM-DD`, when it is exactly that.
pub(crate) fn date_parts(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    if ![year, month, day]
        .iter()
        .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    Some((year.parse().ok()?, month.parse().ok()?, day.parse().ok()?))
}

/// The oracle: whether `value` is `nightly-` and a date the calendar has, from 2014 on.
pub(crate) fn is_real_nightly(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("nightly-") else {
        return false;
    };
    let Some((year, month, day)) = date_parts(rest) else {
        return false;
    };
    year >= 2014 && (1..=12).contains(&month) && (1..=days_in(year, month)).contains(&day)
}

/// A real nightly's date text, drawn.
pub(crate) fn real_date(rng: &mut Rng) -> String {
    let year = rng.between(2015, 2099);
    let month = rng.between(1, 12);
    let day = rng.between(1, days_in(year, month));
    format!("{year:04}-{month:02}-{day:02}")
}

/// The committed toolchain file's channel, read the plain way.
pub(crate) fn committed_channel() -> Result<String, Failure> {
    let text = read("rust-toolchain.toml")?;
    let Some(line) = text
        .lines()
        .find(|line| line.trim_start().starts_with("channel"))
    else {
        return refuse("the committed rust-toolchain.toml names no channel");
    };
    let Some(value) = line.split('"').nth(1) else {
        return refuse("the committed channel is not a quoted string");
    };
    Ok(value.to_owned())
}

/// The `if:` of the step named `name` in `text`.
pub(crate) fn step_if(text: &str, name: &str) -> Result<String, Failure> {
    let wanted = format!("- name: {name}");
    let mut lines = text.lines().skip_while(|line| line.trim() != wanted);
    lines.next();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("- name:") {
            break;
        }
        if let Some(found) = trimmed.strip_prefix("if: ") {
            return Ok(found.to_owned());
        }
    }
    refuse(format!("the step `{name}` has no `if:`"))
}

/// The value after `# ` and quotes are dropped from the rest of a `toolchain:` row.
fn bare_value(rest: &str) -> String {
    let before = match rest.split_once('#') {
        Some((head, _)) => head,
        None => rest,
    };
    before.trim().trim_matches('"').to_owned()
}

/// Each `./.github/actions/hosted-rust` step of the workflows: where, and the
/// `toolchain:` it passes.
pub(crate) fn callers() -> Result<Vec<(String, String)>, Failure> {
    let mut found = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(repo().join(".github/workflows"))? {
        files.push(entry?.path());
    }
    files.sort();
    for file in files {
        let text = fs::read_to_string(&file)?;
        let rows: Vec<&str> = text.lines().collect();
        for (at, row) in rows.iter().enumerate() {
            let Some(key) = row.find("uses: ./.github/actions/hosted-rust") else {
                continue;
            };
            let mut value = None;
            for next in rows.iter().skip(at.saturating_add(1)) {
                let trimmed = next.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if next.len().saturating_sub(next.trim_start().len()) < key {
                    break;
                }
                if let Some(rest) = trimmed.strip_prefix("toolchain:") {
                    value = Some(bare_value(rest));
                }
            }
            let place = format!("{}:{}", file.display(), at.saturating_add(1));
            let Some(toolchain) = value else {
                return refuse(format!("{place}: a hosted-rust step passes no toolchain"));
            };
            found.push((place, toolchain));
        }
    }
    Ok(found)
}

/// A fake `rustup` that holds a list of installed toolchains and logs what it is asked.
const FAKE_RUSTUP: &str = r#"#!/bin/bash
dir="${FAKE_RUSTUP_DIR}"
case "$1" in
  toolchain)
    case "$2" in
      list) cat "${dir}/installed" ;;
      uninstall)
        echo "uninstall $3" >> "${dir}/log"
        : > "${dir}/installed.next"
        while IFS= read -r line; do
          if [ "${line}" != "$3" ]; then echo "${line}" >> "${dir}/installed.next"; fi
        done < "${dir}/installed"
        mv "${dir}/installed.next" "${dir}/installed"
        ;;
    esac
    ;;
  component) printf 'clippy-aarch64-unknown-linux-gnu\nrustfmt-aarch64-unknown-linux-gnu\n' ;;
  default) echo "default $2" >> "${dir}/log" ;;
esac
"#;

/// What the toolchain steps of hosted-rust left for one job.
#[derive(Debug)]
pub(crate) struct Landed {
    /// Every step exited zero.
    pub(crate) ok: bool,
    /// What the steps printed.
    pub(crate) said: String,
    /// The toolchain `Resolve the toolchain` handed on.
    pub(crate) pin: String,
    /// Whether the job found its toolchain baked in.
    pub(crate) baked: String,
    /// The `rustup` calls that changed anything.
    pub(crate) log: String,
    /// What the job exported to later steps.
    pub(crate) env_file: String,
    /// The toolchain file at the end.
    pub(crate) file: String,
    /// The toolchains left installed.
    pub(crate) installed: Vec<String>,
}

/// The value written for `key` in a step-output file.
pub(crate) fn output_of(text: &str, key: &str) -> String {
    let prefix = format!("{key}=");
    match text
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
    {
        Some(value) => value.to_owned(),
        None => String::new(),
    }
}

/// A job's checkout, its fake `rustup` and the files its steps write to.
struct Job {
    /// The scratch holding everything.
    scratch: Scratch,
    /// The checkout.
    root: PathBuf,
    /// The directory with the fake `rustup`.
    bin: PathBuf,
    /// The fake `rustup`'s state.
    state: PathBuf,
}

impl Job {
    /// A checkout of the committed pin files, the file naming `nightly`, with `image` installed.
    fn new(label: &str, nightly: &str, image: &str) -> Result<Self, Failure> {
        let scratch = Scratch::new(label)?;
        let root = scratch.root.join("job");
        fs::create_dir_all(root.join("scripts"))?;
        let committed = read("rust-toolchain.toml")?;
        let pinned = committed.replace(&committed_channel()?, nightly);
        fs::write(root.join("rust-toolchain.toml"), pinned)?;
        fs::write(
            root.join("scripts/gate-lanes.toml"),
            read("scripts/gate-lanes.toml")?,
        )?;
        let bin = scratch.root.join("bin");
        let state = scratch.root.join("state");
        fs::create_dir_all(&bin)?;
        fs::create_dir_all(&state)?;
        let rustup = bin.join("rustup");
        fs::write(&rustup, FAKE_RUSTUP)?;
        fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755))?;
        fs::write(state.join("installed"), image)?;
        fs::write(state.join("log"), "")?;
        Ok(Self {
            scratch,
            root,
            bin,
            state,
        })
    }

    /// An empty file a step writes its outputs to: its text and its path.
    fn sink(&self, name: &str) -> Result<(String, PathBuf), Failure> {
        let path = self.scratch.root.join(name);
        fs::write(&path, "")?;
        Ok((path.display().to_string(), path))
    }

    /// Runs the step `name` of `action` with `env`, the fake `rustup` first on `PATH`.
    fn run(&self, action: &str, name: &str, env: &[(&str, &str)]) -> Result<Ran, Failure> {
        let body = step_body(action, name)?;
        bash(&self.root, &body, env, Some(&self.bin))
    }
}

/// Runs the warm, resolve, baked and pinned-alone steps in order, as one job of a run.
pub(crate) fn land(
    label: &str,
    nightly: &str,
    asked: &str,
    warm: Option<&str>,
    image: &str,
) -> Result<Landed, Failure> {
    let job = Job::new(label, nightly, image)?;
    let state_text = job.state.display().to_string();
    let hosted = read(HOSTED_ACTION)?;
    let mut said = String::new();
    let mut ok = true;
    let (warm_out, warm_path) = job.sink("warm-output")?;
    if let Some(date) = warm {
        let ran = job.run(
            &read(WARM_ACTION)?,
            WARM_STEP,
            &[("WARM", date), ("GITHUB_OUTPUT", &warm_out)],
        )?;
        ok &= ran.ok;
        said.push_str(&ran.said);
    }
    let warmed = output_of(&fs::read_to_string(&warm_path)?, "toolchain");
    let (pin_out, pin_path) = job.sink("pin-output")?;
    let ran = job.run(
        &hosted,
        "Resolve the toolchain",
        &[
            ("ASKED", asked),
            ("WARM", &warmed),
            ("GITHUB_OUTPUT", &pin_out),
        ],
    )?;
    ok &= ran.ok;
    said.push_str(&ran.said);
    let pin = output_of(&fs::read_to_string(&pin_path)?, "toolchain");
    let (baked_out, baked_path) = job.sink("baked-output")?;
    let ran = job.run(
        &hosted,
        "Look for the baked toolchain and nextest",
        &[
            ("PIN", &pin),
            ("WANT", "clippy"),
            ("NEXTEST_WANT", "0.9.149"),
            ("GITHUB_OUTPUT", &baked_out),
            ("FAKE_RUSTUP_DIR", &state_text),
        ],
    )?;
    ok &= ran.ok;
    let (env_out, env_path) = job.sink("github-env")?;
    let ran = job.run(
        &hosted,
        "Set up the pinned toolchain alone",
        &[
            ("PIN", &pin),
            ("GITHUB_ENV", &env_out),
            ("FAKE_RUSTUP_DIR", &state_text),
        ],
    )?;
    ok &= ran.ok;
    said.push_str(&ran.said);
    let baked = output_of(&fs::read_to_string(&baked_path)?, "toolchain");
    let log = fs::read_to_string(job.state.join("log"))?;
    let env_file = fs::read_to_string(&env_path)?;
    let file = fs::read_to_string(job.root.join("rust-toolchain.toml"))?;
    let installed = fs::read_to_string(job.state.join("installed"))?;
    Ok(Landed {
        ok,
        said,
        pin,
        baked,
        log,
        env_file,
        file,
        installed: installed.lines().map(str::to_owned).collect(),
    })
}

/// Ok when `problems` is empty, else a refusal that lists every one.
pub(crate) fn verdict(problems: &[String]) -> Result<(), Failure> {
    if problems.is_empty() {
        Ok(())
    } else {
        refuse(format!("\n{}", problems.join("\n")))
    }
}
