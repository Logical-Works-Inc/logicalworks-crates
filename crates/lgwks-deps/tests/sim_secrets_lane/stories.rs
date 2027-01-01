//! Stranger ways a credential reaches a clone, through the shipped `ci-local` binary.
//!
//! Source: INV-CI-SECRETS-1. Every credential here is made up at run time.

use std::fmt::Write as _;
use std::fs;
use std::process::Command;

use super::{Fallible, Repo, assert_found, draw, token};

const AUTHOR: [&str; 4] = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];

/// Writes `text` to `name` in `repo` and stages everything.
fn stage(repo: &Repo, name: &str, text: &[u8]) -> Fallible<()> {
    let path = repo.0.join(name);
    fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    fs::write(path, text)?;
    repo.git(&["add", "-A"])?;
    Ok(())
}

fn commit(repo: &Repo, name: &str, text: &str) -> Fallible<()> {
    stage(repo, name, text.as_bytes())?;
    repo.git(&[&AUTHOR[..], &["commit", "-q", "-m", "c"]].concat())?;
    Ok(())
}

/// The name `git` gives for `args`.
fn named(repo: &Repo, args: &[&str]) -> Fallible<String> {
    Ok(String::from_utf8(repo.git(args)?.stdout)?.trim().to_owned())
}

/// Windows PowerShell's `echo $env:TOKEN > .env` writes UTF-16LE with a BOM. Git commits
/// those bytes, anyone who clones reads the token, and the lane sees a NUL between letters.
#[test]
fn sim_a_powershell_redirect_does_not_smuggle_a_token() -> Fallible<()> {
    let repo = Repo::new("utf16")?;
    let wide: Vec<u8> = format!("\u{feff}{}\r\n", token())
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    stage(&repo, "ci.env", &wide)?;
    assert_found(&repo.judged(&[])?, "ci.env", &token());
    Ok(())
}

/// An agent refused by the lane runs `git replace` on the blob. The lane reads the clean
/// stand-in and goes green; `git push` still sends the original object with the token.
#[test]
fn sim_a_replace_ref_does_not_launder_a_committed_token() -> Fallible<()> {
    let repo = Repo::new("replace")?;
    commit(&repo, "leak.txt", &token())?;
    fs::write(repo.0.join("clean.txt"), "nothing here\n")?;
    let leaked = named(&repo, &["rev-parse", "HEAD:leak.txt"])?;
    let clean = named(&repo, &["hash-object", "-w", "clean.txt"])?;
    repo.git(&["replace", &leaked, &clean])?;
    let pushed = named(
        &repo,
        &["--no-replace-objects", "cat-file", "blob", &leaked],
    )?;
    assert_eq!(pushed, token(), "the object a push sends holds the token");
    assert_found(&repo.judged(&[])?, "leak.txt:1: a GitHub token", &token());
    Ok(())
}

/// An agent caches each API answer in a file named after the token it used, and the file
/// repeats it. The finding names the file, so the token lands in a public CI log.
#[test]
fn sim_a_token_in_a_file_name_is_not_echoed_by_the_finding() -> Fallible<()> {
    let repo = Repo::new("named")?;
    let cached = format!("{{\"auth\":\"{}\"}}\n", token());
    stage(&repo, &format!("cache/{}.json", token()), cached.as_bytes())?;
    assert_found(&repo.judged(&[])?, "a GitHub token", &token());
    Ok(())
}

/// Half a merge and half a disk: a token that only "theirs" holds, mid-conflict, is found,
/// and an object git has lost makes the lane refuse, never call the rest clean.
#[test]
fn sim_a_conflicted_or_damaged_index_never_passes() -> Fallible<()> {
    let repo = Repo::new("conflict")?;
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/main"])?;
    commit(&repo, "app.cfg", "key=none\n")?;
    repo.git(&["checkout", "-q", "-b", "theirs"])?;
    commit(&repo, "app.cfg", &format!("key={}\n", token()))?;
    repo.git(&["checkout", "-q", "main"])?;
    commit(&repo, "app.cfg", "key=ours\n")?;
    let merged = Command::new("git")
        .arg("-C")
        .arg(&repo.0)
        .args(AUTHOR)
        .args(["merge", "theirs"])
        .output()?;
    assert_eq!(merged.status.code(), Some(1), "no conflict: {merged:?}");
    fs::write(repo.0.join("app.cfg"), "key=resolved-but-not-added\n")?;
    assert_found(&repo.judged(&[])?, "app.cfg:1: a GitHub token", &token());

    let damaged = Repo::new("damaged")?;
    commit(&damaged, "kept.txt", "fine\n")?;
    let object = named(&damaged, &["rev-parse", "HEAD:kept.txt"])?;
    let (folder, file) = object.split_at_checked(2).ok_or("a short object name")?;
    fs::remove_file(damaged.0.join(".git/objects").join(folder).join(file))?;
    assert_found(&damaged.judged(&[])?, "were not all read", &token());
    Ok(())
}

/// `count` characters drawn from `alphabet`, after at least `least`.
fn word(state: &mut u64, alphabet: &str, least: usize, spread: usize) -> Fallible<String> {
    let letters: Vec<char> = alphabet.chars().collect();
    let mut made = String::new();
    let extra = draw(state).checked_rem(spread).ok_or("no spread")?;
    for _ in 0..least.saturating_add(extra) {
        let at = draw(state).checked_rem(letters.len()).ok_or("no letters")?;
        made.push(*letters.get(at).ok_or("a letter")?);
    }
    Ok(made)
}

/// Sixty logins nobody wrote by hand, pasted the ways people paste a header: each is
/// caught on its own. Pasted together in one log, the run must name every line, or whoever
/// fixes it learns of one leaked login per push.
#[test]
fn sim_every_pasted_basic_header_is_found_and_named() -> Fallible<()> {
    const USER: &str = "abcXYZ019._-@+";
    const PASSWORD: &str = "abcXYZ019 :!#$%&*+/=?^~\u{e9}\u{df}\u{4e2d}";
    let shapes = [
        ("curl -H 'Authorization: Basic ", "' https://x.invalid"),
        ("{\"authorization\":\"basic ", "\"}"),
        ("PROXY_AUTH=BASIC    ", ""),
        ("url=/cb?h=Basic%20", "&n=1"),
        ("\\\"Proxy-Authorization\\\": \\\"Basic ", "\\\""),
        ("Authorization:Basic\t", ";"),
    ];
    let repo = Repo::new("basic")?;
    let mut state = 0x1eec_96c3_u64;
    let (mut text, mut missed) = (String::new(), Vec::new());
    for &(open, close) in shapes.iter().cycle().take(60) {
        let user = word(&mut state, USER, 1, 12)?;
        let password = word(&mut state, PASSWORD, 4, 20)?;
        let login = lgwks_std::encoding::base64::encode(format!("{user}:{password}").as_bytes());
        let line = format!("{open}{login}{close}");
        stage(&repo, "headers.log", line.as_bytes())?;
        let (code, said) = repo.judged(&[])?;
        assert!(!said.contains(&login), "a login is printed: {said}");
        if code != Some(1) || !said.contains("headers.log:1: a Basic login") {
            missed.push(line.clone());
        }
        writeln!(text, "{line}")?;
    }
    assert!(missed.is_empty(), "passed over: {missed:?}");
    stage(&repo, "headers.log", text.as_bytes())?;
    let (_, said) = repo.judged(&[])?;
    let unnamed: Vec<usize> = (1..=60)
        .filter(|at| !said.contains(&format!("headers.log:{at}: a Basic login")))
        .collect();
    assert!(
        unnamed.is_empty(),
        "{} of 60 leaked lines are never named: {said}",
        unnamed.len()
    );
    Ok(())
}
