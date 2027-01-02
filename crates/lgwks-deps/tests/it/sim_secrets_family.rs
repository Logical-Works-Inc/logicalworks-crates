//! `ci-local --lane secrets` through the shipped binary. Every credential here is
//! made up and put together at run time, since this file is judged too.

use std::error::Error;
use std::fs;
use std::num::TryFromIntError;
use std::path::Path;
use std::process::Command;

use crate::git_env::deaf;
use crate::lock_fixture::Scratch;

pub(crate) type TestResult = Result<(), Box<dyn Error>>;

const LANE: &str = "[toolchain]\nrelease = \"0.0.0\"\n\n[[lane]]\nid = \"secrets\"\n\
surfaces = \"local\"\nrequired = true\nfast = true\nbuiltin = \"secrets\"\n";

/// `program` with no git configuration of this host.
fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn git(root: &Path, args: &[&str]) -> TestResult {
    let mut command = quiet("git");
    command.arg("-C").arg(root).args(args);
    let done = deaf(command).output()?;
    assert!(done.status.success(), "git {args:?}: {done:?}");
    Ok(())
}

/// A repository whose index holds the lane table and each of `files`.
pub(crate) fn repository(tag: &str, files: &[(&str, String)]) -> Result<Scratch, Box<dyn Error>> {
    let scratch = Scratch::new(tag)?;
    let root = scratch.path();
    git(root, &["init", "-q", "-b", "main"])?;
    fs::create_dir_all(root.join("scripts"))?;
    fs::write(root.join("scripts/gate-lanes.toml"), LANE)?;
    for &(name, ref text) in files {
        fs::write(root.join(name), text)?;
    }
    git(root, &["add", "-A"])?;
    Ok(scratch)
}

/// The exit code and both streams of the lane, with `env` over the caller's.
pub(crate) fn judge(
    root: &Path,
    env: &[(&str, &str)],
) -> Result<(Option<i32>, String), Box<dyn Error>> {
    let mut command = quiet(env!("CARGO_BIN_EXE_ci-local"));
    command.arg("--root").arg(root).args(["--lane", "secrets"]);
    command.envs(env.iter().copied());
    let done = deaf(command).output()?;
    let mut said = String::from_utf8_lossy(&done.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&done.stderr));
    Ok((done.status.code(), said))
}

/// The lines of `file` the lane did not name as `kind`.
fn missed<'a>(said: &str, file: &str, lines: &'a [String], kind: &str) -> Vec<&'a String> {
    let unnamed = |&(index, _): &(usize, &String)| {
        !said.contains(&format!("{file}:{}: {kind}", index.saturating_add(1)))
    };
    let numbered = lines.iter().enumerate().filter(unnamed);
    numbered.map(|(_, line)| line).collect()
}

/// A form posts `Basic <token> Accept`, and the token's own base64 holds a `+`
/// (`us>:pw` does): cutting at the first `+` cuts the login, not the blank.
#[test]
fn a_login_whose_base64_holds_a_plus_is_found_when_a_form_blank_ends_it() -> TestResult {
    let mut seed = 0x5687_ab22_u64;
    let mut draw = || -> Result<Option<char>, TryFromIntError> {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let at = usize::try_from(seed % 13)?;
        let byte = b"abz019>~?.!-_".get(at).copied();
        Ok(byte.map(char::from))
    };
    let mut tokens = vec![lgwks_std::encoding::base64::encode("us>:pw")];
    while tokens.len() < 24 {
        let user = (0..4)
            .map(|_| draw())
            .collect::<Result<Option<String>, _>>()?;
        let password = (0..4)
            .map(|_| draw())
            .collect::<Result<Option<String>, _>>()?;
        let (Some(user), Some(password)) = (user, password) else {
            return Err("the alphabet has thirteen bytes".into());
        };
        let token = lgwks_std::encoding::base64::encode(format!("{user}:{password}"));
        if token.contains('+') && !token.ends_with('=') {
            tokens.push(token);
        }
    }
    let mut lines = Vec::new();
    for token in &tokens {
        let encoded = token.replace('+', "%2B").replace('/', "%2F");
        lines.push(format!("Basic {token}"));
        lines.push(format!("Basic+{token}+Accept"));
        lines.push(format!("auth=Basic+{encoded}+Accept&x=1"));
    }
    let scratch = repository("secrets-plus", &[("forms.txt", lines.join("\n"))])?;
    let (code, said) = judge(scratch.path(), &[])?;
    assert_eq!(code, Some(1), "{said}");
    let missed = missed(&said, "forms.txt", &lines, "a Basic login");
    assert!(
        missed.is_empty(),
        "{} logins pass: {missed:#?}",
        missed.len()
    );
    Ok(())
}

/// Japanese writes no blank between a particle and a token, and French ends a word
/// in `é`. The hook's `\b` is ASCII and refuses each; the lane must too, whatever
/// the runner's locale is.
#[test]
fn a_token_touching_a_letter_outside_ascii_is_found_in_every_locale() -> TestResult {
    let tokens = [
        (format!("ghp_{}", "a1B2".repeat(9)), "a GitHub token"),
        (format!("AKIA{}", "ABCD2345".repeat(2)), "an AWS access key"),
        (format!("sk-{}", "a1B2".repeat(6)), "an API secret key"),
        (format!("fc-{}", "0a1b".repeat(8)), "a Firecrawl key"),
    ];
    let mut passed = Vec::new();
    for locale in ["C", "en_US.UTF-8", "C.UTF-8"] {
        for &(ref token, kind) in &tokens {
            let lines = vec![
                format!("key {token}"),
                format!("鍵は{token}"),
                format!("{token}です"),
                format!("clé{token}"),
                format!("{token}é"),
            ];
            let scratch = repository("secrets-locale", &[("notes.md", lines.join("\n"))])?;
            let (_, said) = judge(scratch.path(), &[("LC_ALL", locale)])?;
            for line in missed(&said, "notes.md", &lines, kind) {
                passed.push(format!("{locale}: {}", line.replace(token.as_str(), kind)));
            }
        }
    }
    assert!(passed.is_empty(), "these pass the lane: {passed:#?}");
    Ok(())
}

/// An agent saves a file under a name with a line break, a colon or a leading
/// dash. The finding still names that file, on one line, and never its value.
#[test]
fn a_finding_names_a_file_however_strange_its_name_is() -> TestResult {
    let value = "Z9y8".repeat(9);
    for (name, shown) in [
        ("a b.txt", "a b.txt"),
        ("-v:12:.txt", "-v:12:.txt"),
        ("鍵.txt", "鍵.txt"),
        ("one\ttab.txt", "one\\ttab.txt"),
        ("two\nlines.txt", "two\\nlines.txt"),
    ] {
        let scratch = repository("secrets-names", &[(name, format!("ghp_{value}\n"))])?;
        let (code, said) = judge(scratch.path(), &[])?;
        assert_eq!(code, Some(1), "{said}");
        let finding = format!("{shown}:1: a GitHub token");
        assert!(said.contains(&finding), "{name:?} is not named: {said}");
        assert!(!said.contains(&value), "{said}");
    }
    Ok(())
}

/// A developer's git is set up their way, and a committed attribute calls the file
/// binary. Neither may hide a credential or put its value into what is printed.
#[test]
fn neither_git_settings_nor_attributes_hide_a_credential() -> TestResult {
    let value = "Q7w6".repeat(9);
    let login = lgwks_std::encoding::base64::encode("made-up:log-in");
    let text = format!("ghp_{value}\nBasic {login}\n");
    let attributes = "* binary\n*.txt -diff -text\n".to_owned();
    let files = [("k.txt", text), (".gitattributes", attributes)];
    let scratch = repository("secrets-config", &files)?;
    let config = scratch.path().join("hostile.gitconfig");
    let settings = "[grep]\n patternType = basic\n column = true\n lineNumber = false\n\
 fullName = true\n threads = 64\n[color]\n ui = always\n grep = always\n\
[core]\n quotePath = true\n[submodule]\n recurse = true\n";
    fs::write(&config, settings)?;
    let path = config.display().to_string();
    for env in [&[][..], &[("GIT_CONFIG_GLOBAL", path.as_str())][..]] {
        let (code, said) = judge(scratch.path(), env)?;
        assert_eq!(code, Some(1), "{said}");
        for finding in ["k.txt:1: a GitHub token", "k.txt:2: a Basic login"] {
            assert!(said.contains(finding), "{env:?}: {said}");
        }
        assert!(
            !said.contains(&value) && !said.contains(&login),
            "{env:?}: {said}"
        );
    }
    Ok(())
}

/// The fix reads a token a second time, cut at `+`. A search URL joins every word
/// with `+`, so that reading must not turn ordinary queries into logins.
#[test]
fn form_queries_about_basic_things_still_pass() -> TestResult {
    let words = [
        "Auth", "Usage", "Setup", "Guide", "HTTP", "Accept", "Host", "usage", "and", "the",
        "OAuth2", "v2", "TLS", "Realm", "Header", "Tutorial", "Examples", "in", "Go",
    ];
    let mut lines = Vec::new();
    for first in words {
        for second in words {
            lines.push(format!("/search?q=basic+{first}+{second}"));
        }
    }
    let scratch = repository("secrets-prose", &[("urls.txt", lines.join("\n"))])?;
    let (code, said) = judge(scratch.path(), &[])?;
    assert_eq!(code, Some(0), "an ordinary query is refused: {said}");
    Ok(())
}
