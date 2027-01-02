//! A new stable Rust moves the whole tree with no person: `ci-local --bump-rust`
//! over a copy of the tree, and the steps of `rust-release.yml` under fakes.
//!
//! Source: ADR 0125 (every crate builds on the newest Rust). Moving 1.100.1 to
//! 1.101.0 by hand touched 18 files and stopped a release until each agreed.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::sim_toolchain_gate::Tree;
use crate::toolchain_box::{Ran, Scratch, TestResult, read, repo};

const WORKFLOW: &str = ".github/workflows/rust-release.yml";
const READ: &str = "Read the newest stable Rust";
const QUEUE: &str = "Open the pull request and queue it";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const URL: &str = "https://github.test/pull/7";
/// The repository the queue step runs in.
pub(crate) const HERE: [(&str, &str); 3] = [
    ("GITHUB_REPOSITORY", "owner/repo"),
    ("GITHUB_REPOSITORY_OWNER", "owner"),
    ("VERSION", "1.102.0"),
];

/// An image digest made of one repeated hex digit.
fn digest(digit: char) -> String {
    format!("sha256:{}", digit.to_string().repeat(64))
}

/// The release the committed lane table names.
fn release() -> Result<String, Box<dyn Error>> {
    let table = read("scripts/gate-lanes.toml")?;
    let named = table
        .lines()
        .find_map(|line| line.strip_prefix("release = \"")?.strip_suffix('"'))
        .ok_or("the lane table names no release")?;
    Ok(named.to_owned())
}

/// `release` with its minor version moved by one, up or down.
fn moved(release: &str, up: bool) -> Result<String, Box<dyn Error>> {
    let mut parts = release.split('.');
    let major = parts.next().ok_or("no major")?;
    let minor: u32 = parts.next().ok_or("no minor")?.parse()?;
    let minor = if up {
        minor.saturating_add(1)
    } else {
        minor.saturating_sub(1)
    };
    Ok(format!("{major}.{minor}.0"))
}

/// Every file under `root` that is text, with its path, in one order.
fn files(root: &Path) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let mut dirs = vec![root.to_path_buf()];
    let mut found = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                dirs.push(entry.path());
            } else {
                found.push((
                    entry.path().display().to_string(),
                    fs::read_to_string(entry.path())?,
                ));
            }
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// The exit code of a bump of the tree at `root`.
fn bump(root: &Path, args: &[&str]) -> Result<Option<i32>, Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .arg("--root")
        .arg(root)
        .arg("--bump-rust")
        .args(args)
        .output()?;
    Ok(output.status.code())
}

#[test]
fn sim_one_command_moves_every_pin_and_nothing_else() -> TestResult {
    let old = release()?;
    let new = moved(&old, true)?;
    let tree = Tree::new("rust-release")?;
    let mut wanted = vec![
        "docs/candidate-architecture.md".to_owned(),
        "docs/workflow/ci-layout.md".to_owned(),
    ];
    for entry in fs::read_dir(repo().join("crates"))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let manifest = format!("crates/{name}/Cargo.toml");
        if repo().join(&manifest).exists() {
            wanted.push(manifest);
        }
    }
    for rel in &wanted {
        let target = tree.root.join(rel);
        fs::create_dir_all(target.parent().ok_or("a file has a directory")?)?;
        fs::write(target, read(rel)?)?;
    }
    // A dependency that happens to be at the same version is not Rust.
    let same = format!("\n[dependencies.bystander]\nversion = \"{old}\"\n");
    tree.edit("crates/lgwks-std/Cargo.toml", |text| {
        format!("{text}{same}")
    })?;

    let before = files(&tree.root)?;
    for args in [
        vec![],
        vec![new.as_str()],
        vec![new.as_str(), "sha256:beef"],
        vec!["1.2", &digest('a')],
        vec!["1.999.0/x;id", &digest('a')],
        vec![&moved(&old, false)?, &digest('a')],
    ] {
        let code = bump(&tree.root, &args)?;
        assert_eq!(code, Some(2), "{args:?}");
    }
    assert_eq!(bump(&tree.root, &[&old, &digest('a')])?, Some(0));
    assert_eq!(files(&tree.root)?, before, "a refused bump wrote a file");

    assert_eq!(bump(&tree.root, &[&new, &digest('a')])?, Some(0));
    let after = files(&tree.root)?;
    let left: Vec<&String> = after
        .iter()
        .filter(|entry| entry.1.replace(&same, "").contains(&old))
        .map(|entry| &entry.0)
        .collect();
    assert!(left.is_empty(), "still on {old}: {left:?}");
    let std = fs::read_to_string(tree.root.join("crates/lgwks-std/Cargo.toml"))?;
    assert!(std.contains(&same), "the bystander moved with Rust");
    let image = fs::read_to_string(tree.root.join(".github/ci-image/Dockerfile"))?;
    assert!(image.contains(&format!("FROM rust:{new}-trixie@{}", digest('a'))));
    let verdict = tree.parity()?;
    assert_eq!(verdict.code, Some(0), "{}", verdict.stderr);
    tree.finish()
}

/// The read step with `channel` as the server's answer and `docker` as the fake's body.
pub(crate) fn read_step(case: &str, channel: &str, docker: &str) -> Result<Ran, Box<dyn Error>> {
    let scratch = Scratch::new(case)?;
    scratch.put("channel", channel)?;
    scratch.put("scripts/gate-lanes.toml", "release = \"1.101.0\"\n")?;
    scratch.logging_bin("curl", "cat channel\n")?;
    scratch.logging_bin("docker", docker)?;
    let ran = scratch.run(&step_body(&read(WORKFLOW)?, READ)?, &[])?;
    scratch.finish()?;
    Ok(ran)
}

#[test]
fn sim_the_job_waits_for_the_image_and_refuses_a_strange_channel() -> TestResult {
    let channel = |version: &str| {
        format!(
            "[pkg.cargo]\nversion = \"1.88.8 (beef 2026-01-01)\"\n[pkg.rust]\nversion = \"{version} (beef 2026-01-01)\"\n[pkg.rustc]\nversion = \"1.99.9 (beef 2026-01-01)\"\n"
        )
    };
    let here = format!("echo {}\n", digest('b'));
    let out = read_step("rust-release-read", &channel("1.102.0"), &here)?;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(
        out.output,
        format!("version=1.102.0\ndigest={}\n", digest('b'))
    );

    let gone = "echo 'ERROR: docker.io/library/rust:1.102.0-trixie: not found' >&2\nexit 1\n";
    let early = read_step("rust-release-read", &channel("1.102.0"), gone)?;
    assert_eq!((early.code, early.output.as_str()), (Some(0), ""));
    // A registry that will not say is not one that says no.
    for unsure in [
        "echo 'toomanyrequests: 429 Too Many Requests' >&2\nexit 1\n",
        "exit 124\n",
        "echo sha256:beef\n",
        "exit 0\n",
    ] {
        let ran = read_step("rust-release-read", &channel("1.102.0"), unsure)?;
        assert_eq!((ran.code, ran.output.as_str()), (Some(1), ""), "{unsure}");
    }
    let same = read_step("rust-release-read", &channel("1.101.0"), &here)?;
    assert_eq!((same.code, same.output.as_str()), (Some(0), ""));
    assert!(same.verbs("docker").is_empty(), "nothing is new");

    for strange in [
        "",
        "<html>busy</html>",
        &channel("1.102.0-beta"),
        &channel("$(id)"),
    ] {
        let ran = read_step("rust-release-read", strange, &here)?;
        assert_eq!((ran.code, ran.output.as_str()), (Some(1), ""), "{strange}");
        assert!(ran.verbs("docker").is_empty(), "{strange}");
    }
    Ok(())
}

/// The queue step with `ours` as what the branch's pull requests are, `push` as the push's exit code.
fn queue_step(token: &str, ours: &str, push: u8) -> Result<Ran, Box<dyn Error>> {
    let scratch = Scratch::new("rust-release-queue")?;
    scratch.logging_bin(
        "gh",
        &format!("case \"$1 $2\" in\n'api '*) echo {ours} ;;\n'pr create') echo {URL} ;;\nesac\n"),
    )?;
    scratch.logging_bin(
        "git",
        &format!("case \"$1\" in\npush) exit {push} ;;\nrev-parse) echo {HEAD} ;;\nesac\n"),
    )?;
    let mut env = HERE.to_vec();
    env.push(("GH_TOKEN", token));
    let ran = scratch.run(&step_body(&read(WORKFLOW)?, QUEUE)?, &env)?;
    scratch.finish()?;
    Ok(ran)
}

#[test]
fn sim_the_job_queues_only_the_commit_it_wrote() -> TestResult {
    // Anyone may open a pull request from a fork whose branch has the bot's name, and
    // a branch left by a dead run holds a commit this run did not write.
    let ran = queue_step("token", "none", 0)?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let merges = ran.with_head("gh", &["pr", "merge"]);
    assert_eq!(
        merges,
        [&vec![
            "pr".to_owned(),
            "merge".to_owned(),
            "--auto".to_owned(),
            "--match-head-commit".to_owned(),
            HEAD.to_owned(),
            "--".to_owned(),
            URL.to_owned(),
        ]]
    );
    let asked = ran.with_head("gh", &["api"]);
    assert!(
        asked
            .iter()
            .any(|args| args.iter().any(|arg| arg.contains("head=owner:bot/rust-"))),
        "a fork's pull request counts as ours: {asked:?}"
    );

    for (token, ours, push, code) in [
        (" \n", "none", 0, Some(1)),
        ("token", "settled", 0, Some(0)),
        ("token", "none", 1, Some(1)),
    ] {
        let ran = queue_step(token, ours, push)?;
        assert_eq!(ran.code, code, "{token:?} {ours} {push}: {}", ran.stderr);
        for verb in ["create", "merge"] {
            let asked = ran.with_head("gh", &["pr", verb]);
            assert!(asked.is_empty(), "{token:?} {ours} {push}: {asked:?}");
        }
    }
    Ok(())
}
