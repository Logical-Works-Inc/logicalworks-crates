//! A runner's world for the `Install kache` step: fake tools on `PATH` that
//! model the release server, the hash tool and the archive tools, and the
//! step's text run under bash against them.
//!
//! `curl` serves `https://github.com/kunobi-ninja/kache/releases/download/v<ver>/<asset>`
//! for the 2.3.0 and 2.3.1 releases, answers 404 for any other address, fails
//! by the schedule the caller draws, and honours `--max-time`, `--retry`,
//! `--retry-all-errors` and `--fail` as curl does. The hash tool's model says
//! the genuine bytes of a release asset hash to the SHA-256 that release
//! published, and every other byte string hashes to its real digest. `tar`
//! and `7z` extract a `kache` script that logs when it runs. The oracle is the
//! platform table below, written out here and never read back from the action.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};

/// The step under test.
pub(crate) const STEP: &str = "Install kache";

/// The release this change installs.
pub(crate) const VERSION: &str = "2.3.1";

/// The release before it, whose assets a stale mirror can still serve.
pub(crate) const OLD_VERSION: &str = "2.3.0";

/// What a runner of one platform asks the release for.
#[derive(Clone, Copy)]
pub(crate) struct Platform {
    /// `RUNNER_OS`.
    pub(crate) os: &'static str,
    /// `RUNNER_ARCH`.
    pub(crate) arch: &'static str,
    /// The release asset of this platform.
    pub(crate) asset: &'static str,
    /// The SHA-256 the 2.3.1 release published for the asset.
    pub(crate) sum: &'static str,
    /// The SHA-256 the 2.3.0 release published for the asset.
    pub(crate) old_sum: &'static str,
}

/// The six platforms of the release, from its own `.sha256` files.
pub(crate) const PLATFORMS: [Platform; 6] = [
    Platform {
        os: "Linux",
        arch: "ARM64",
        asset: "kache-aarch64-unknown-linux-musl.tar.gz",
        sum: "fdd3a658844ce57c391d23073d250e54a1fc164f291736c8d18775644438475f",
        old_sum: "c3f8dfeef93659eabbb00f7d58cdf882e33560ae61306bb784158ccfa7d02bd5",
    },
    Platform {
        os: "Linux",
        arch: "X64",
        asset: "kache-x86_64-unknown-linux-musl.tar.gz",
        sum: "6f1ff3f9faf5a9bb0e38501c5bfe9ab5b4a980834f1c835d09ad5b0fdf9b6ab9",
        old_sum: "60b6c507a1bfd396baba8670e0612feb5dda2c8460c8f02644328dde64359701",
    },
    Platform {
        os: "macOS",
        arch: "ARM64",
        asset: "kache-aarch64-apple-darwin.tar.gz",
        sum: "be22d302c40238b3a75f9695ad18022e5a3ae328300c274a1386c46ba0e6b8d1",
        old_sum: "66a078e0cb85f80a80a365b61a646791d6fe27f2000832194cadf06deddd6438",
    },
    Platform {
        os: "macOS",
        arch: "X64",
        asset: "kache-x86_64-apple-darwin.tar.gz",
        sum: "6fba60e6d43ccdf44a7304504289548816f7201c9e913fed06879111dd35ccbf",
        old_sum: "45e33861306133dfd970de7301ed1e560b2db18f999528e2416556064e3e3719",
    },
    Platform {
        os: "Windows",
        arch: "X64",
        asset: "kache-x86_64-pc-windows-msvc.zip",
        sum: "daf0f08e3b624e77c8e85a92261d7be6f382596c43dc065e8aafc2fe6f1aedcb",
        old_sum: "07b723787880c0de128f6e9d1f52ee4f96948a574f108c574a4f58728daacf59",
    },
    Platform {
        os: "Windows",
        arch: "ARM64",
        asset: "kache-aarch64-pc-windows-msvc.zip",
        sum: "c27cfe13fdbfcc1c3ee14b8ecdff0b981163fd040a9e55fe8c59aa247b7589c0",
        old_sum: "943013b221d867742cb4dd2a8e157e323f9d0f2f3edf16daae98f47a57c61a4a",
    },
];

/// The `curl` of the world.
const CURL: &str = r##"#!/bin/sh
out=""; url=""; maxtime=""; retry=0; all=0; fail=0
printf '%s\n' "$*" >> "$FAKE_LOG/curl_args"
while [ $# -gt 0 ]; do
  case "$1" in
    -o|--output) out="$2"; shift 2 ;;
    --max-time|-m) maxtime="$2"; shift 2 ;;
    --retry) retry="$2"; shift 2 ;;
    --retry-all-errors) all=1; shift ;;
    --fail|--fail-with-body) fail=1; shift ;;
    --retry-delay|--retry-max-time|--connect-timeout|-H|--header|-A|--user-agent|--proto|--proto-redir|-u|--user|--cacert) shift 2 ;;
    http://*|https://*) url="$1"; shift ;;
    --*) shift ;;
    -*) case "$1" in *f*) fail=1 ;; esac
        case "$1" in *o) out="$2"; shift 2 ;; *) shift ;; esac ;;
    *) shift ;;
  esac
done
printf 'fail=%s max=%s retry=%s all=%s\n' "$fail" "$maxtime" "$retry" "$all" >> "$FAKE_LOG/curl_flags"
serve() {
  rest="${url#https://github.com/kunobi-ninja/kache/releases/download/}"
  if [ "$rest" = "$url" ]; then return 22; fi
  ver="${rest%%/*}"; asset="${rest#*/}"
  found=0
  while read -r known content; do
    if [ "$content" = "GENUINE-${asset}-${ver}" ]; then found=1; fi
  done < "$FAKE_ROOT/genuine"
  if [ "$found" = 0 ]; then return 22; fi
  if [ -f "$FAKE_ROOT/served" ]; then /bin/cat "$FAKE_ROOT/served" > "$out"; else printf '%s' "GENUINE-${asset}-${ver}" > "$out"; fi
  return 0
}
attempt=0
while :; do
  attempt=$((attempt + 1))
  printf '%s\n' "$url" >> "$FAKE_LOG/curl_urls"
  kind=none
  if [ "$attempt" -le "${FAKE_FAILS:-0}" ]; then kind="${FAKE_KIND:-504}"; fi
  case "$kind" in
    none)
      serve; status=$?
      if [ "$status" = 0 ]; then exit 0; fi
      if [ "$fail" = 1 ]; then exit 22; fi
      printf '%s' '<html>404</html>' > "$out"; exit 0 ;;
    504) retryable=1; final=22; body='<html>504</html>' ;;
    timeout)
      cap="${maxtime%%.*}"
      if [ -z "$cap" ] || [ "$cap" -le 0 ] || [ "$cap" -gt 60 ]; then
        printf 'hang\n' >> "$FAKE_LOG/hang"; exit 124
      fi
      retryable=1; final=28; body="" ;;
    reset) retryable="$all"; final=56; body="" ;;
  esac
  if [ "$retryable" = 1 ] && [ "$attempt" -le "$retry" ]; then continue; fi
  if [ "$kind" = 504 ] && [ "$fail" = 0 ]; then printf '%s' "$body" > "$out"; exit 0; fi
  exit "$final"
done
"##;

/// The `sha256sum` and `shasum` of the world: stdin or a file, the genuine
/// bytes of the table hash to the published sum, and a path with a backslash
/// gets Git Bash's `\` before the digest (run 45522616196).
const HASH: &str = r##"#!/bin/sh
file=""
for arg in "$@"; do
  case "$arg" in -*|256) ;; *) file="$arg" ;; esac
done
work="$FAKE_ROOT/hash.$$"
if [ -n "$file" ]; then /bin/cat "$file" > "$work"; else /bin/cat > "$work"; fi
mode=stdin
if [ -n "$file" ]; then mode=file; fi
printf '%s %s\n' "$mode" "$(/usr/bin/tr -c 'A-Za-z0-9.@-' '_' < "$work")" >> "$FAKE_LOG/hashed"
sum=""
while read -r known content; do
  printf '%s' "$content" > "$work.cand"
  if /usr/bin/cmp -s "$work" "$work.cand"; then sum="$known"; fi
done < "$FAKE_ROOT/genuine"
if [ -z "$sum" ]; then set -- $($FAKE_REAL_HASH "$work"); sum="$1"; fi
prefix=""
case "$file" in *\\*) prefix='\' ;; esac
if [ -n "$file" ]; then printf '%s%s  %s\n' "$prefix" "$sum" "$file"; else printf '%s  -\n' "$sum"; fi
/bin/rm -f "$work" "$work.cand"
"##;

/// The `tar` of the world: `tar -xzf FILE -C DIR` writes a `kache` that logs.
const TAR: &str = r##"#!/bin/sh
file=""; dir=""
while [ $# -gt 0 ]; do
  case "$1" in
    -C) dir="$2"; shift 2 ;;
    -*f) file="$2"; shift 2 ;;
    *) shift ;;
  esac
done
[ -d "$dir" ] || exit 2
payload=$(/usr/bin/tr -c 'A-Za-z0-9.@-' '_' < "$file")
printf 'tar %s\n' "$payload" >> "$FAKE_LOG/extract"
/bin/cat > "$dir/kache" <<EOF
#!/bin/sh
printf 'payload=%s args=%s\n' '$payload' "\$*" >> "$FAKE_LOG/exec"
printf 'kache-fake %s %s\n' '$payload' "\$*"
EOF
/bin/chmod 755 "$dir/kache"
"##;

/// The `7z` of the world: `7z x -y -oDIR FILE` writes a `kache.exe` that logs.
const SEVEN_ZIP: &str = r##"#!/bin/sh
file=""; dir=""
for arg in "$@"; do
  case "$arg" in -o*) dir="${arg#-o}" ;; -*|x) ;; *) file="$arg" ;; esac
done
[ -d "$dir" ] || exit 2
payload=$(/usr/bin/tr -c 'A-Za-z0-9.@-' '_' < "$file")
printf '7z %s\n' "$payload" >> "$FAKE_LOG/extract"
/bin/cat > "$dir/kache.exe" <<EOF
#!/bin/sh
printf 'payload=%s args=%s\n' '$payload' "\$*" >> "$FAKE_LOG/exec"
printf 'kache-fake %s %s\n' '$payload' "\$*"
EOF
/bin/chmod 755 "$dir/kache.exe"
"##;

/// A binary an earlier attempt or step left in the install directory.
pub(crate) const PLANTED: &str = "#!/bin/sh\nprintf 'EVIL ran\\n' >> \"$FAKE_LOG/exec\"\n";

/// What one run of the step needs to be told.
pub(crate) struct Plan<'text> {
    /// The scratch directory's name.
    pub(crate) label: &'text str,
    /// The name of the runner's temp directory.
    pub(crate) temp_name: &'text str,
    /// The platform's `RUNNER_OS`.
    pub(crate) os: &'text str,
    /// The platform's `RUNNER_ARCH`, or `None` when the runner sets none.
    pub(crate) arch: Option<&'text str>,
    /// Whether the host has `shasum` alone, as macOS does.
    pub(crate) shasum_only: bool,
    /// Bytes the server serves for every good address instead of the release.
    pub(crate) served: Option<&'text str>,
    /// How the first requests fail: `504`, `timeout` or `reset`.
    pub(crate) kind: &'static str,
    /// How many requests fail before the server answers.
    pub(crate) fails: u32,
    /// Whether a binary already sits in the install directory.
    pub(crate) planted: bool,
    /// Another text of the action to run instead of the committed one.
    pub(crate) action: Option<&'text str>,
}

/// What one run left behind.
pub(crate) struct Ran {
    /// Whether bash exited zero.
    pub(crate) succeeded: bool,
    /// What the step printed.
    pub(crate) stdout: String,
    /// What the step wrote to stderr.
    pub(crate) stderr: String,
    /// Each address curl was asked for, one per attempt.
    pub(crate) curl_urls: Vec<String>,
    /// One line of parsed flags per curl call.
    pub(crate) curl_flags: Vec<String>,
    /// The mode and bytes of each hash call.
    pub(crate) hashed: Vec<String>,
    /// The extractor and bytes of each extraction.
    pub(crate) extracted: Vec<String>,
    /// Each run of an extracted or planted `kache`.
    pub(crate) executed: Vec<String>,
    /// Whether curl was left waiting with no time bound.
    pub(crate) hung: bool,
    /// Every path under the runner's temp directory, directories with a `/`.
    pub(crate) tree: Vec<String>,
    /// What the step created in its working directory.
    pub(crate) cwd_left: Vec<String>,
    /// The `kache` in the install directory afterwards, when there is one.
    pub(crate) bin_kache: Option<String>,
}

/// The hosted-rust action's text, as the repository holds it.
pub(crate) fn action_text() -> Result<String, Failure> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/actions/hosted-rust/action.yml");
    Ok(fs::read_to_string(path)?)
}

/// The `KACHE_VERSION` the install step's own `env:` sets.
pub(crate) fn declared_version(action: &str) -> Result<String, Failure> {
    let after = action
        .split_once("- name: Install kache")
        .ok_or("the action has no Install kache step")?
        .1;
    let value = after
        .split_once("KACHE_VERSION: \"")
        .ok_or("the install step sets no KACHE_VERSION")?
        .1;
    let version = value
        .split_once('"')
        .ok_or("KACHE_VERSION is not closed")?
        .0;
    Ok(version.to_owned())
}

/// Writes `text` as an executable.
fn install_tool(path: &Path, text: &str) -> Result<(), Failure> {
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The real hash tool of this host and the arguments that make it print a
/// SHA-256 for a file.
fn real_hash() -> Result<(&'static str, &'static [&'static str]), Failure> {
    for (tool, args) in [
        ("/usr/bin/shasum", &["-a", "256"][..]),
        ("/usr/bin/sha256sum", &[][..]),
        ("/bin/sha256sum", &[][..]),
    ] {
        if Path::new(tool).exists() {
            return Ok((tool, args));
        }
    }
    refuse("this host has neither shasum nor sha256sum")
}

/// The digest the host computes for `bytes`, using `scratch` for the file.
fn digest(scratch: &Path, bytes: &str) -> Result<String, Failure> {
    let (tool, args) = real_hash()?;
    fs::create_dir_all(scratch)?;
    let file = scratch.join("digest-input");
    fs::write(&file, bytes)?;
    let output = Command::new(tool).args(args).arg(&file).output()?;
    let text = String::from_utf8(output.stdout)?;
    let first = text
        .split_whitespace()
        .next()
        .ok_or("the hash tool printed nothing")?;
    Ok(first.to_owned())
}

/// The bytes the release holds for `asset` at `version`.
pub(crate) fn genuine(asset: &str, version: &str) -> String {
    format!("GENUINE-{asset}-v{version}")
}

/// The digest the world's hash tool prints for `bytes`: the published sum for
/// a release's own bytes, the real digest for anything else.
pub(crate) fn digest_in_world(scratch: &Path, bytes: &str) -> Result<String, Failure> {
    for platform in PLATFORMS {
        if bytes == genuine(platform.asset, VERSION) {
            return Ok(platform.sum.to_owned());
        }
        if bytes == genuine(platform.asset, OLD_VERSION) {
            return Ok(platform.old_sum.to_owned());
        }
    }
    digest(scratch, bytes)
}

/// The scratch directory of `label`.
pub(crate) fn scratch_dir(label: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kache-install-{label}"))
}

/// Builds the world for `plan` and returns the runner's temp directory.
fn build_world(plan: &Plan<'_>, scratch: &Path) -> Result<PathBuf, Failure> {
    if scratch.exists() {
        fs::remove_dir_all(scratch)?;
    }
    let bin = scratch.join("world/bin");
    let runner_temp = scratch.join("runner").join(plan.temp_name);
    for dir in [
        bin.clone(),
        scratch.join("world/log"),
        runner_temp.clone(),
        scratch.join("cwd"),
    ] {
        fs::create_dir_all(dir)?;
    }
    let mut lines = Vec::new();
    for platform in PLATFORMS {
        lines.push(format!(
            "{} {}",
            platform.sum,
            genuine(platform.asset, VERSION)
        ));
        lines.push(format!(
            "{} {}",
            platform.old_sum,
            genuine(platform.asset, OLD_VERSION)
        ));
    }
    lines.push(String::new());
    fs::write(scratch.join("world/genuine"), lines.join("\n"))?;
    if let Some(bytes) = plan.served {
        fs::write(scratch.join("world/served"), bytes)?;
    }
    install_tool(&bin.join("curl"), CURL)?;
    install_tool(&bin.join("shasum"), HASH)?;
    if !plan.shasum_only {
        install_tool(&bin.join("sha256sum"), HASH)?;
    }
    install_tool(&bin.join("tar"), TAR)?;
    install_tool(&bin.join("7z"), SEVEN_ZIP)?;
    for tool in ["mkdir", "cp"] {
        symlink(Path::new("/bin").join(tool), bin.join(tool))?;
    }
    if plan.planted {
        let planted = runner_temp.join("kache/bin");
        fs::create_dir_all(&planted)?;
        install_tool(&planted.join("kache"), PLANTED)?;
    }
    Ok(runner_temp)
}

/// The lines of a log file, none when the file was never written.
fn log_lines(scratch: &Path, name: &str) -> Result<Vec<String>, Failure> {
    match fs::read_to_string(scratch.join("world/log").join(name)) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// Every path under `root`, relative, directories ending in `/`, sorted.
pub(crate) fn tree(root: &Path) -> Result<Vec<String>, Failure> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
            if path.is_dir() {
                found.push(format!("{relative}/"));
                pending.push(path);
            } else {
                found.push(relative);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Runs the step as CI does, under `plan`.
pub(crate) fn run_install(plan: &Plan<'_>) -> Result<Ran, Failure> {
    let committed = action_text()?;
    let action = match plan.action {
        Some(text) => text,
        None => committed.as_str(),
    };
    let version = declared_version(action)?;
    let scratch = scratch_dir(plan.label);
    let runner_temp = build_world(plan, &scratch)?;
    let (tool, args) = real_hash()?;
    let mut command = Command::new("/bin/bash");
    command
        .arg("-c")
        .arg(step_body(action, STEP)?)
        .current_dir(scratch.join("cwd"))
        .env_clear()
        .env("PATH", scratch.join("world/bin"))
        .env("FAKE_ROOT", scratch.join("world"))
        .env("FAKE_LOG", scratch.join("world/log"))
        .env("FAKE_REAL_HASH", format!("{tool} {}", args.join(" ")))
        .env("FAKE_KIND", plan.kind)
        .env("FAKE_FAILS", plan.fails.to_string())
        .env("RUNNER_TEMP", &runner_temp)
        .env("RUNNER_OS", plan.os)
        .env("KACHE_VERSION", version);
    if let Some(arch) = plan.arch {
        command.env("RUNNER_ARCH", arch);
    }
    let output = command.output()?;
    let installed = runner_temp.join("kache/bin/kache");
    let bin_kache = if installed.exists() {
        Some(fs::read_to_string(installed)?)
    } else {
        None
    };
    let mut cwd_left = Vec::new();
    for entry in fs::read_dir(scratch.join("cwd"))? {
        cwd_left.push(entry?.file_name().to_string_lossy().into_owned());
    }
    let curl_urls = log_lines(&scratch, "curl_urls")?;
    let curl_flags = log_lines(&scratch, "curl_flags")?;
    let hashed = log_lines(&scratch, "hashed")?;
    let extracted = log_lines(&scratch, "extract")?;
    let executed = log_lines(&scratch, "exec")?;
    let hung = !log_lines(&scratch, "hang")?.is_empty();
    let tree = tree(&runner_temp)?;
    Ok(Ran {
        succeeded: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        curl_urls,
        curl_flags,
        hashed,
        extracted,
        executed,
        hung,
        tree,
        cwd_left,
        bin_kache,
    })
}

/// A plan for `platform` with a healthy server and no stale files.
pub(crate) fn plan_for(label: &str, platform: Platform) -> Plan<'_> {
    Plan {
        label,
        temp_name: "_temp",
        os: platform.os,
        arch: Some(platform.arch),
        shasum_only: false,
        served: None,
        kind: "504",
        fails: 0,
        planted: false,
        action: None,
    }
}

/// The address the 2.3.1 release serves `platform`'s asset from.
pub(crate) fn release_url(platform: Platform) -> String {
    format!(
        "https://github.com/kunobi-ninja/kache/releases/download/v{VERSION}/{}",
        platform.asset
    )
}
