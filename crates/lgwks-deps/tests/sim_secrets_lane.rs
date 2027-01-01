//! The `secrets` lane against what git holds, through the shipped `ci-local` binary.
//!
//! Source: INV-CI-SECRETS-1. No tracked file carries a credential the commit hook
//! refuses. Every credential here is made up and put together at run time.
#![cfg(unix)]

use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "sim_secrets_lane/attack.rs"]
mod attack;
#[path = "sim_secrets_lane/eaten.rs"]
mod eaten;
#[path = "sim_secrets_lane/family.rs"]
mod family;
#[path = "sim_secrets_lane/stories.rs"]
mod stories;

type Fallible<T> = Result<T, Box<dyn Error>>;

const TABLE: &str = "[toolchain]\nrust = \"0.0.0\"\n\n[[lane]]\nid = \"secrets\"\nsurfaces = \"local\"\nrequired = true\nfast = true\nbuiltin = \"secrets\"\n";

/// A repository with the one lane, under the test's `TMPDIR`, removed on drop.
struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            lgwks_std::trace::debug!(%error, "the fixture could not be removed");
        }
    }
}

impl Repo {
    fn new(name: &str) -> Fallible<Self> {
        let nonce = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
        let path = std::env::temp_dir().join(format!("secrets-{name}-{nonce:x}"));
        fs::create_dir_all(path.join("scripts"))?;
        let repo = Self(path);
        fs::write(repo.0.join("scripts/gate-lanes.toml"), TABLE)?;
        repo.git(&["init", "-q"])?;
        Ok(repo)
    }

    fn git(&self, args: &[&str]) -> Fallible<Output> {
        let done = Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()?;
        assert!(done.status.success(), "git {args:?}: {done:?}");
        Ok(done)
    }

    /// The lane's exit code and both streams, with `env` set on the gate.
    fn judged(&self, env: &[(&str, &Path)]) -> Fallible<(Option<i32>, String)> {
        let done = Command::new(env!("CARGO_BIN_EXE_ci-local"))
            .arg("--root")
            .arg(&self.0)
            .args(["--lane", "secrets", "--jobs", "1"])
            .envs(env.iter().copied())
            .output()?;
        let said = [done.stdout, done.stderr].concat();
        Ok((
            done.status.code(),
            String::from_utf8_lossy(&said).into_owned(),
        ))
    }
}

/// A made-up GitHub token, whole only at run time.
fn token() -> String {
    format!("gh{}{}", "p_", "a1B2".repeat(9))
}

/// The lane refused, for the credential at `place`, and printed no value.
fn assert_found(judged: &(Option<i32>, String), place: &str, value: &str) {
    let said = &judged.1;
    assert_eq!(judged.0, Some(1), "the lane passed: {said}");
    assert!(said.contains(place), "no finding at {place}: {said}");
    assert!(!said.contains(value), "the value is printed: {said}");
}

/// A gate started by a hook inherits `GIT_INDEX_FILE` or `GIT_DIR` (githooks(5)); the
/// lane lists that other index, reads nothing and reports a clean tree.
#[test]
fn sim_a_hooks_git_variables_do_not_blind_the_lane() -> Fallible<()> {
    let repo = Repo::new("hook-env")?;
    fs::write(repo.0.join("leak.txt"), token())?;
    repo.git(&["add", "-A"])?;
    let other = Repo::new("hook-env-other")?;
    let git_dir = other.0.join(".git");
    let no_index = other.0.join("no-index");
    for (name, value) in [("GIT_INDEX_FILE", &no_index), ("GIT_DIR", &git_dir)] {
        let judged = repo.judged(&[(name, value)])?;
        assert_found(&judged, "leak.txt:1: a GitHub token", &token());
    }
    Ok(())
}

/// One Latin-1 byte in a file name: the listing is decoded lossily, the mangled name is
/// "not found", and the file is passed over as if deleted. Linux allows such a name.
#[cfg(target_os = "linux")]
#[test]
fn sim_a_file_name_that_is_not_utf8_is_still_read() -> Fallible<()> {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new("latin1")?;
    fs::write(repo.0.join(OsStr::from_bytes(b"ren\xe9.env")), token())?;
    repo.git(&["add", "-A"])?;
    let judged = repo.judged(&[])?;
    assert_found(&judged, ".env:1: a GitHub token", &token());
    Ok(())
}

/// Someone runs `ln -s $TOKEN current`: git commits the token as the link's blob, for
/// everyone to clone, and the lane skips every link.
#[test]
fn sim_a_token_committed_as_a_link_target_is_found() -> Fallible<()> {
    let repo = Repo::new("link")?;
    std::os::unix::fs::symlink(OsStr::new(&token()), repo.0.join("current"))?;
    repo.git(&["add", "-A"])?;
    let blob = repo.git(&["cat-file", "blob", ":current"])?.stdout;
    assert_eq!(blob, token().into_bytes(), "git holds the token");
    let judged = repo.judged(&[])?;
    assert_found(&judged, "current:1: a GitHub token", &token());
    Ok(())
}

/// A `.gitattributes` line makes the checkout UTF-16 while the committed blob is plain
/// UTF-8: the repository page shows the token, and the lane reads NUL-riddled text.
#[test]
fn sim_a_checkout_encoding_does_not_hide_the_committed_token() -> Fallible<()> {
    let repo = Repo::new("encoding")?;
    fs::write(
        repo.0.join(".gitattributes"),
        "*.cfg text working-tree-encoding=UTF-16LE-BOM\n",
    )?;
    let wide: Vec<u8> = format!("\u{feff}key={}\n", token())
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(repo.0.join("app.cfg"), wide)?;
    repo.git(&["add", "-A"])?;
    let blob = repo.git(&["cat-file", "blob", ":app.cfg"])?.stdout;
    assert!(
        String::from_utf8_lossy(&blob).contains(&token()),
        "git holds the token as UTF-8"
    );
    let judged = repo.judged(&[])?;
    assert_found(&judged, "app.cfg:1: a GitHub token", &token());
    Ok(())
}

/// The next value of a seeded generator (`SplitMix64`).
fn draw(state: &mut u64) -> usize {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    usize::from((mixed >> 40).to_le_bytes()[0])
}

/// `count` characters of `alphabet`.
fn body(state: &mut u64, alphabet: &str, count: usize) -> String {
    alphabet
        .chars()
        .cycle()
        .skip(draw(state))
        .take(count)
        .collect()
}

/// Every shape the commit hook's `\b...\b` patterns refuse, at the shortest length and
/// against every neighbour that is not a word byte: a backup suffix such as `-old`
/// after a fixed-length key must not excuse it.
#[test]
fn sim_whatever_the_commit_hook_refuses_the_lane_refuses() -> Fallible<()> {
    const ALNUM: &str = "a1B2c3D4e5F6g7H8";
    let kinds: [(&str, &str, &str, usize); 12] = [
        ("AK", "IA", "A1B2C3D4", 16),
        ("gh", "s_", ALNUM, 36),
        ("github_", "pat_", ALNUM, 60),
        ("s", "k-", ALNUM, 20),
        ("xo", "xa-", ALNUM, 10),
        ("xo", "xb-", ALNUM, 10),
        ("xo", "xo-", ALNUM, 10),
        ("xo", "xp-", ALNUM, 10),
        ("xo", "xr-", ALNUM, 10),
        ("xo", "xs-", ALNUM, 10),
        ("AI", "za", ALNUM, 35),
        ("f", "c-", "0a1b2c3d", 32),
    ];
    let before = ["", " ", "=", "\"", "-", "%", "/", "\u{e9}"];
    let after = ["", " x", "\"", "-", "-old", ".bak", "/x", "=1"];
    let repo = Repo::new("parity")?;
    let mut state = 0x8472_c0ac_u64;
    let mut missed = Vec::new();
    for &(head, tail, alphabet, count) in &kinds {
        for next in after {
            let value = body(&mut state, alphabet, count);
            let left = before
                .iter()
                .cycle()
                .nth(draw(&mut state))
                .ok_or("a neighbour")?;
            let line = format!("{left}{head}{tail}{value}{next}\n");
            fs::write(repo.0.join("k.txt"), line)?;
            repo.git(&["add", "-A"])?;
            let (code, said) = repo.judged(&[])?;
            assert!(!said.contains(&value), "the value is printed: {said}");
            if code != Some(1) || !said.contains("k.txt:1: ") {
                missed.push(format!("{left}{head}{tail}<{count}>{next}"));
            }
        }
    }
    assert!(
        missed.is_empty(),
        "the hook refuses, the lane passes: {missed:?}"
    );
    Ok(())
}
