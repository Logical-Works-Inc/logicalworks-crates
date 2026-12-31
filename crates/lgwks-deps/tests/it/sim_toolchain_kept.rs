//! Where a job gets its compiler when the Rust download server is slow: main's
//! copy in the Actions cache, found by the `hosted-rust` action's own steps.
//!
//! Source: #1475. In run 52874558477 `Pin Rust` took 433 s against a usual 13, so
//! a merge broke its 5 minute limit with every test passed. Requirement proved:
//! two jobs name one entry exactly when they need one toolchain; a runner that
//! holds the toolchain, or a host with no entry, names none; the restore comes
//! before the look that skips the download; and only main keeps an entry.

use std::collections::BTreeMap;

use crate::ci_two_speed::step_body;
use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::toolchain_box::{ACTION, Ran, Scratch, TestResult, another, nightly, read, release};

/// Seeds per sweep. Each seed spawns fourteen bashes.
const SEEDS: u64 = 12;

/// The step that names the entry.
const NAME: &str = "Name the pinned toolchain's cache entry";

/// The step that sets what the skipped toolchain action would have exported.
const MATCH: &str = "Match the toolchain action's cargo variables";

/// Every runner the workflows ask for, with the host rustup installs there.
const HOSTS: [(&str, &str, &str); 5] = [
    ("Linux", "ARM64", "aarch64-unknown-linux-gnu"),
    ("Linux", "X64", "x86_64-unknown-linux-gnu"),
    ("macOS", "ARM64", "aarch64-apple-darwin"),
    ("Windows", "X64", "x86_64-pc-windows-msvc"),
    ("Windows", "ARM64", "aarch64-pc-windows-msvc"),
];

/// One component set as the callers spell it: repeated, spaced and reordered.
const SPELLINGS: [&str; 3] = [
    "clippy,clippy, rustfmt",
    "clippy,rustfmt",
    "rustfmt, clippy,,clippy",
];

/// Runs the naming step on the runner `(os, arch)` for `pin` and `want`.
fn name(
    scratch: &Scratch,
    (os, arch): (&str, &str),
    pin: &str,
    want: &str,
) -> Result<Ran, Box<dyn std::error::Error>> {
    let env = [
        ("RUNNER_OS", os),
        ("RUNNER_ARCH", arch),
        ("PIN", pin),
        ("WANT", want),
    ];
    scratch.run(&step_body(&read(ACTION)?, NAME)?, &env)
}

/// The `key=value` lines a step wrote.
fn outputs(ran: &Ran) -> BTreeMap<&str, &str> {
    ran.output
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect()
}

/// A pin of either kind.
fn pin(rng: &mut Rng) -> String {
    if rng.below(2) == 0 {
        nightly(rng)
    } else {
        release(rng)
    }
}

#[test]
fn sim_two_jobs_share_an_entry_exactly_when_they_need_one_toolchain() -> TestResult {
    replay_sweep("toolchain-kept", SEEDS, |rng, trace| {
        let pinned = pin(rng);
        let scratch = Scratch::new("toolchain-kept")?;
        scratch.logging_bin("rustup", "echo /opt/rustup\n")?;
        let mut keys = Vec::new();
        for (os, arch, host) in HOSTS {
            let mut spelled = Vec::new();
            for want in SPELLINGS {
                let ran = name(&scratch, (os, arch), &pinned, want)?;
                let named = outputs(&ran);
                let (Some(key), Some(path)) = (named.get("key"), named.get("path")) else {
                    return refuse(format!("{os} {want}: {:?} {}", ran.code, ran.stderr));
                };
                let folder = path.replace('\\', "/");
                if folder != format!("/opt/rustup/toolchains/{pinned}-{host}") {
                    return refuse(format!("{os} keeps {path}"));
                }
                if path.contains('\\') != (os == "Windows") {
                    return refuse(format!("{os} spells its path {path}"));
                }
                spelled.push((*key).to_owned());
            }
            spelled.dedup();
            keys.append(&mut spelled);
        }
        let bare = name(&scratch, ("Linux", "ARM64"), &pinned, "clippy")?;
        let other = another("nightly-2030-12-03")?;
        let moved = name(&scratch, ("Linux", "ARM64"), &other, "clippy,rustfmt")?;
        for ran in [&bare, &moved] {
            if let Some(key) = outputs(ran).get("key") {
                keys.push((*key).to_owned());
            }
        }
        trace.record(&format!("{keys:?}"));
        scratch.finish()?;
        let total = keys.len();
        keys.sort_unstable();
        keys.dedup();
        if total != HOSTS.len().saturating_add(2) || keys.len() != total {
            return refuse(format!(
                "{total} entries, {} distinct: {keys:?}",
                keys.len()
            ));
        }
        Ok(())
    })
}

#[test]
fn sim_a_runner_that_needs_no_entry_names_none() -> TestResult {
    let scratch = Scratch::new("toolchain-none")?;
    let home = "echo \"$PWD/rustup-home\"\n";
    scratch.put(
        "rustup-home/toolchains/nightly-2026-12-19-aarch64-unknown-linux-gnu/bin/rustc",
        "",
    )?;
    let arm = ("Linux", "ARM64");
    let other = "nightly-2026-12-18";
    let cases = [
        ("the image holds it", arm, "nightly-2026-12-19", home),
        ("no such host", ("Linux", "RISCV64"), other, home),
        ("a pin that leaves the folder", arm, "../../etc", home),
        ("rustup fails", arm, other, "exit 1\n"),
    ];
    for (case, runner, pinned, rustup) in cases {
        scratch.logging_bin("rustup", rustup)?;
        let ran = name(&scratch, runner, pinned, "clippy")?;
        assert_eq!(ran.code, Some(0), "{case} fails the job: {}", ran.stderr);
        assert_eq!(ran.output, "", "{case}");
    }
    scratch.finish()
}

#[test]
fn a_restored_toolchain_keys_the_dependency_build_as_an_installed_one() -> TestResult {
    // The dependency key hashes every `CARGO*` variable, so a job that skips the
    // action exports what it exports, and overrides nothing already set.
    let body = step_body(&read(ACTION)?, MATCH)?;
    let scratch = Scratch::new("toolchain-variables")?;
    let linux = [("RUNNER_OS", "Linux"), ("HOME", "/srv/ci")];
    let windows = [("RUNNER_OS", "Windows"), ("USERPROFILE", "profile")];
    let set = [
        ("RUNNER_OS", "Linux"),
        ("CARGO_HOME", "/usr/local/cargo"),
        ("CARGO_INCREMENTAL", "1"),
        ("CARGO_TERM_COLOR", "never"),
    ];
    let cases = [
        (&linux[..], "/srv/ci/.cargo", "0", "always"),
        (&windows[..], "profile\\.cargo", "0", "always"),
        (&set[..], "/usr/local/cargo", "1", "never"),
    ];
    for (env, home, incremental, color) in cases {
        let ran = scratch.run(&body, env)?;
        assert_eq!(ran.code, Some(0), "{}", ran.stderr);
        assert_eq!(
            ran.env_file,
            format!(
                "CARGO_HOME={home}\nCARGO_INCREMENTAL={incremental}\nCARGO_TERM_COLOR={color}\n"
            )
        );
    }
    scratch.finish()
}

#[test]
fn the_restore_comes_before_the_look_and_main_alone_keeps() -> TestResult {
    let action = read(ACTION)?;
    let mut last = 0;
    for step in [
        "- name: Resolve the toolchain\n",
        "- name: Name the pinned toolchain's cache entry\n",
        "- name: Restore the pinned toolchain\n      if: steps.kept.outputs.key != ''\n      id: kept-restore\n      uses: actions/cache/restore@",
        "- name: Look for the baked toolchain and nextest\n",
        "- name: Pin Rust\n      if: steps.baked.outputs.toolchain != 'true'\n",
        "- name: Keep the toolchain main installed\n      if: github.ref == 'refs/heads/main' && steps.kept.outputs.key != '' && steps.baked.outputs.toolchain != 'true'\n      uses: actions/cache/save@",
    ] {
        let at = action
            .find(step)
            .ok_or_else(|| format!("the action lost the step {step:?}"))?;
        assert!(at >= last, "{step:?} runs too early");
        last = at;
    }
    Ok(())
}
