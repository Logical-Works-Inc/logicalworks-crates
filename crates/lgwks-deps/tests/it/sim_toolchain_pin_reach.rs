//! The shipped `check-gate-parity` over copies of the tree in which a step of a
//! release job reaches the nightly `rust-toolchain.toml` names.
//!
//! Source: the bump of that nightly. A release job builds the release's proof on the
//! stable and ends in `one-toolchain`, but `hosted-rust` resolves a job with no
//! readable pin to the nightly, and rustup obeys `+toolchain`, `RUSTUP_TOOLCHAIN`,
//! `RUSTC` and `PATH` before any file. Requirement proved: whichever way a step of
//! a release job, a script or the cargo config picks the committed nightly, and
//! whichever input a release pin is folded into, the gate refuses the tree and names
//! the file, and the committed tree passes before and after.

use std::error::Error;
use std::fs;

use crate::sim_toolchain_gate::{Outcome, Tree};
use crate::toolchain_box::{TestResult, read};

/// The step every release job ends its build with: a probe goes just before it.
const PROOF_STEP: &str = "      - name: Prove one toolchain built the job\n";

/// The channel the committed toolchain file names.
fn committed_channel() -> Result<String, Box<dyn Error>> {
    let text = read("rust-toolchain.toml")?;
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("channel"))
        .ok_or("rust-toolchain.toml names no channel")?;
    Ok(line
        .split('"')
        .nth(1)
        .ok_or("the committed channel is not a double-quoted string")?
        .to_owned())
}

/// Inserts `step` into the release job `job` of `rel` in the copy, just before the
/// job's proof step.
fn inject(tree: &Tree, rel: &str, job: &str, step: &str) -> Result<(), Box<dyn Error>> {
    let path = tree.root.join(rel);
    let text = fs::read_to_string(&path)?;
    let header = format!("\n  {job}:\n");
    let from = text
        .find(&header)
        .ok_or_else(|| format!("{rel} has no job {job}"))?;
    let at = text
        .get(from..)
        .and_then(|tail| tail.find(PROOF_STEP))
        .and_then(|offset| from.checked_add(offset))
        .ok_or_else(|| format!("job {job} of {rel} has no proof step"))?;
    let (head, tail) = text.split_at(at);
    fs::write(path, format!("{head}{step}{tail}"))?;
    Ok(())
}

/// The failure line unless the gate refused the copy (exit 1) naming `short`, the
/// edited file's name.
fn unrefused(label: &str, verdict: &Outcome, short: &str) -> Option<String> {
    (verdict.code != Some(1) || !verdict.stderr.contains(short)).then(|| {
        format!(
            "{label}: the gate answered {:?} where it owed a refusal naming {short}: {:?}",
            verdict.code, verdict.stderr
        )
    })
}

/// A step that runs `run` under bash.
fn running(run: &str) -> String {
    format!("      - name: zz-sim\n        run: {run}\n")
}

/// A step that sets `name` to `value` in its own `env:` and builds.
fn setting(name: &str, value: &str) -> String {
    format!(
        "      - name: zz-sim\n        env:\n          {name}: {value}\n        run: cargo doc\n"
    )
}

/// The ways a step of a release job can reach the nightly the toolchain file names,
/// as `(label, step text)`.
fn reaches(channel: &str) -> Vec<(&'static str, String)> {
    let directory = format!("/opt/toolchains/{channel}-x86_64-unknown-linux-gnu");
    let rustc = format!("{directory}/bin/rustc");
    vec![
        ("plus word", running(&format!("cargo +{channel} doc"))),
        ("plus floating nightly", running("cargo +nightly doc")),
        (
            "plus toolchain directory",
            running(&format!("cargo +{directory} doc")),
        ),
        (
            "rustup run after a flag",
            running(&format!("rustup -q run {channel} cargo doc")),
        ),
        (
            "rustup run on a folded line",
            format!(
                "      - name: zz-sim\n        run: |\n          rustup \\\n            run {channel} cargo doc\n"
            ),
        ),
        (
            "rustup default",
            running(&format!("rustup default {channel}")),
        ),
        (
            "rustup override",
            running(&format!("rustup override set {channel}")),
        ),
        (
            "rustup install",
            running(&format!("rustup toolchain install {channel}")),
        ),
        (
            "rustup floating install",
            running("rustup toolchain install nightly"),
        ),
        (
            "step env RUSTUP_TOOLCHAIN",
            setting("RUSTUP_TOOLCHAIN", channel),
        ),
        (
            "inline RUSTUP_TOOLCHAIN",
            running(&format!("RUSTUP_TOOLCHAIN={channel} cargo doc")),
        ),
        (
            "env RUSTUP_TOOLCHAIN",
            running(&format!("env RUSTUP_TOOLCHAIN={channel} cargo doc")),
        ),
        (
            "exported RUSTUP_TOOLCHAIN",
            running(&format!("export RUSTUP_TOOLCHAIN={channel}")),
        ),
        (
            "GITHUB_ENV",
            running(&format!(
                "echo \"RUSTUP_TOOLCHAIN={channel}\" >> \"$GITHUB_ENV\""
            )),
        ),
        (
            "GITHUB_PATH",
            running(&format!("echo \"{directory}/bin\" >> \"$GITHUB_PATH\"")),
        ),
        ("step env RUSTC", setting("RUSTC", &rustc)),
        (
            "step env CARGO_BUILD_RUSTC",
            setting("CARGO_BUILD_RUSTC", &rustc),
        ),
        (
            "cargo --config build.rustc",
            running(&format!("cargo doc --config 'build.rustc=\"{rustc}\"'")),
        ),
        (
            "setup action by name",
            format!(
                "      - uses: dtolnay/rust-toolchain@master\n        with:\n          toolchain: {channel}\n"
            ),
        ),
        (
            "rustup installer",
            running(&format!(
                "curl -fsSL https://sh.rustup.rs | sh -s -- -y --default-toolchain {channel}"
            )),
        ),
        ("quoted plus", running(&format!("cargo \"+\"{channel} doc"))),
        (
            "backslashed plus",
            running(&format!("cargo \\+{channel} doc")),
        ),
    ]
}

#[test]
fn sim_no_release_job_reaches_the_nightly_the_pin_file_names_by_a_path_the_gate_claims_to_read()
-> TestResult {
    // Story: the bump makes the nightly a day newer and every release job's proof
    // a day riskier: a step added after the release pin runs `cargo +<that nightly>`,
    // `rustup run`, sets `RUSTUP_TOOLCHAIN` for the rest of the job, points `RUSTC`
    // at the nightly's directory or adds its `bin` to the path. Each builds the
    // release's proof on the nightly and stays green unless rule 4 stops it.
    let channel = committed_channel()?;
    let tree = Tree::new("pin-reach-steps")?;
    let control = tree.parity()?;
    assert_eq!(
        control.code,
        Some(0),
        "the committed tree passes: {}",
        control.stderr
    );
    let sites = [
        (".github/workflows/ci.yml", "docs", "ci.yml"),
        (".github/workflows/ci.yml", "package_smoke", "ci.yml"),
        (".github/workflows/pages.yml", "deploy", "pages.yml"),
    ];
    let mut slipped: Vec<String> = Vec::new();
    for (rel, job, short) in sites {
        for (label, step) in reaches(&channel) {
            inject(&tree, rel, job, &step)?;
            let verdict = tree.parity()?;
            fs::write(tree.root.join(rel), read(rel)?)?;
            slipped.extend(unrefused(&format!("{job}: {label}"), &verdict, short));
        }
    }
    // A script and the cargo config are read whole by the same rule.
    fs::create_dir_all(tree.root.join("scripts"))?;
    let script = tree.root.join("scripts/zz-sim.sh");
    fs::write(&script, format!("#!/bin/sh\ncargo +{channel} doc\n"))?;
    let verdict = tree.parity()?;
    fs::remove_file(&script)?;
    slipped.extend(unrefused("a script", &verdict, "zz-sim.sh"));
    let config = tree.root.join(".cargo/config.toml");
    let original = fs::read_to_string(&config)?;
    fs::write(
        &config,
        format!("{original}\n[env]\nRUSTUP_TOOLCHAIN = \"{channel}\"\n"),
    )?;
    let verdict = tree.parity()?;
    fs::write(&config, &original)?;
    slipped.extend(unrefused(".cargo/config.toml env", &verdict, "config.toml"));

    let after = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        after.code,
        Some(0),
        "the tree passes again: {}",
        after.stderr
    );
    slipped.sort();
    assert!(
        slipped.is_empty(),
        "paths to the nightly the gate let through:\n{}",
        slipped.join("\n")
    );
    Ok(())
}

#[test]
fn sim_a_release_pin_hidden_in_another_input_is_no_pin_and_the_gate_says_which_job() -> TestResult {
    // Story: an agent tidies the docs job's `with:` and folds the pin into the
    // cache key (`cache-key: "docs,toolchain: 1.100.1"`), or into a comment, or into
    // the components list. The text still shows the release pin; the action reads
    // none, resolves the nightly the pin file names and the job goes green on it.
    let tree = Tree::new("pin-reach-hidden")?;
    let lanes = read("scripts/gate-lanes.toml")?;
    let release = lanes
        .lines()
        .find_map(|line| line.strip_prefix("release = \""))
        .and_then(|rest| rest.split('"').next())
        .ok_or("the lane table names no release")?
        .to_owned();
    let pin = format!("          toolchain: \"{release}\"\n          cache-key: docs\n");
    let ci = read(".github/workflows/ci.yml")?;
    assert_eq!(
        ci.matches(&pin).count(),
        1,
        "the docs job's pin is found once"
    );
    let mut slipped: Vec<String> = Vec::new();
    for (label, hidden) in [
        (
            "quoted comma",
            format!("          cache-key: \"docs,toolchain: {release}\"\n"),
        ),
        (
            "quoted brace",
            format!("          cache-key: \"docs{{toolchain: {release}\"\n"),
        ),
        (
            "comment",
            format!("          cache-key: docs # toolchain: \"{release}\"\n"),
        ),
        (
            "components",
            format!(
                "          cache-key: docs\n          components: \"clippy, toolchain: {release}\"\n"
            ),
        ),
        ("no pin at all", "          cache-key: docs\n".to_owned()),
    ] {
        tree.edit(".github/workflows/ci.yml", |text| {
            text.replacen(&pin, &hidden, 1)
        })?;
        let verdict = tree.parity()?;
        fs::write(tree.root.join(".github/workflows/ci.yml"), &ci)?;
        slipped.extend(unrefused(label, &verdict, "docs"));
    }
    let after = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        after.code,
        Some(0),
        "the tree passes again: {}",
        after.stderr
    );
    assert!(
        slipped.is_empty(),
        "pins the gate believed:\n{}",
        slipped.join("\n")
    );
    Ok(())
}
