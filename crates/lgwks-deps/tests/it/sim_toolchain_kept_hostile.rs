//! Stories against the kept toolchain of #1475: what a cut-short restore leaves,
//! and which runners name an entry.

use std::error::Error;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::replay::refuse;
use crate::toolchain_box::{ACTION, Scratch, TestResult, read};

/// The pin the scratch rustup home holds; no runner has it installed.
const PIN: &str = "nightly-2027-03-04";

/// What `program args` prints, trimmed.
fn printed(program: &str, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let ran = Command::new(program).args(args).output()?;
    if !ran.status.success() {
        return refuse(format!("{program} {args:?} failed: {:?}", ran.status));
    }
    Ok(String::from_utf8(ran.stdout)?.trim().to_owned())
}

/// The `rustup` on the `PATH`.
fn rustup() -> Result<PathBuf, Box<dyn Error>> {
    let path = std::env::var_os("PATH").ok_or("no PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("rustup"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| "no rustup on the PATH".into())
}

/// Copies the install records of `sysroot`, and nothing it can run, into `into`.
fn records_alone(sysroot: &Path, into: &Path) -> TestResult {
    let target = into.join("lib/rustlib");
    fs::create_dir_all(&target)?;
    for entry in fs::read_dir(sysroot.join("lib/rustlib"))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            fs::copy(entry.path(), target.join(entry.file_name()))?;
        }
    }
    Ok(())
}

// The runner's disk fills while the restore unpacks: the install records land and
// the compiler does not. The restore only warns and reports no hit, so the look
// clears what it left and the job installs. The checkout names another channel, as
// a release job's does, and the download server is gone: rustup installs that
// channel before it lists anything unless its auto-install is off.
#[test]
fn a_cut_short_restore_is_not_taken_for_a_toolchain() -> TestResult {
    let sysroot = PathBuf::from(printed("rustc", &["--print", "sysroot"])?);
    let version = printed("rustc", &["-vV"])?;
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("rustc names no host")?;
    let body = step_body(&read(ACTION)?, "Look for the baked toolchain and nextest")?;
    for (case, whole, expected) in [
        ("whole", true, "toolchain=true"),
        ("cut-short", false, "toolchain=false"),
    ] {
        let scratch = Scratch::new(&format!("kept-{case}"))?;
        let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-source-kept-{case}"));
        symlink(rustup()?, home.join("bin/rustup"))?;
        let folder = home.join(format!("rustup-home/toolchains/{PIN}-{host}"));
        if whole {
            scratch.put("rustup-home/toolchains/.keep", "")?;
            symlink(&sysroot, &folder)?;
        } else {
            records_alone(&sysroot, &folder)?;
        }
        scratch.put(
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"nightly-2027-04-05\"\n",
        )?;
        let rustup_home = home.join("rustup-home").display().to_string();
        let kept = folder.display().to_string();
        let hit = whole.to_string();
        let env = [
            ("RUSTUP_HOME", rustup_home.as_str()),
            ("HOME", rustup_home.as_str()),
            ("RUSTUP_DIST_SERVER", "http://127.0.0.1:9"),
            ("PIN", PIN),
            ("WANT", "clippy"),
            ("NEXTEST_WANT", "0.9.149"),
            ("KEPT", kept.as_str()),
            ("KEPT_WHOLE", hit.as_str()),
        ];
        let ran = scratch.run(&body, &env)?;
        assert_eq!(ran.code, Some(0), "{case}: {}", ran.stderr);
        assert_eq!(folder.exists(), whole, "{case}: what the restore left");
        assert!(
            !home.join("rustup-home/update-hashes").exists(),
            "{case}: the look asked the download server for the channel the checkout names"
        );
        assert_eq!(
            ran.output.lines().next(),
            Some(expected),
            "{case}: the look decides whether the job installs: {}",
            ran.stdout
        );
        scratch.finish()?;
    }
    Ok(())
}

// The slow download server of #1475 costs a queue job its limit when no entry is
// named for its runner.
#[test]
fn every_runner_a_push_to_main_asks_for_names_an_entry() -> TestResult {
    let body = step_body(&read(ACTION)?, "Name the pinned toolchain's cache entry")?;
    let scratch = Scratch::new("kept-runners")?;
    scratch.logging_bin("rustup", "echo /opt/rustup\n")?;
    let runners = [
        (
            "ci.yml",
            "ubuntu-24.04-arm",
            "Linux",
            "ARM64",
            "aarch64-unknown-linux-gnu",
        ),
        (
            "ci.yml",
            "macos-15",
            "macOS",
            "ARM64",
            "aarch64-apple-darwin",
        ),
        (
            "ci.yml",
            "windows-latest",
            "Windows",
            "X64",
            "x86_64-pc-windows-msvc",
        ),
    ];
    let mut unnamed = Vec::new();
    for (workflow, label, os, arch, host) in runners {
        let text = read(&format!(".github/workflows/{workflow}"))?;
        assert!(
            text.contains(label),
            "{workflow} no longer asks for {label}"
        );
        let env = [
            ("RUNNER_OS", os),
            ("RUNNER_ARCH", arch),
            ("PIN", PIN),
            ("WANT", "clippy"),
        ];
        let ran = scratch.run(&body, &env)?;
        assert_eq!(ran.code, Some(0), "{label}: {}", ran.stderr);
        let key = format!("key=v0-toolchain-{PIN}-{host}-clippy");
        if !ran.output.lines().any(|line| line == key) {
            unnamed.push(format!("{label}: {}", ran.stdout.trim()));
        }
    }
    scratch.finish()?;
    assert_eq!(
        unnamed,
        Vec::<String>::new(),
        "runners with no kept toolchain"
    );
    Ok(())
}
