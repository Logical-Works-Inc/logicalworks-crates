//! The `secrets` lane reads each line in several views: no view may cost a credential
//! that only a mix of them can see. Through the shipped `ci-local`; values are made up.
#![cfg(unix)]

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

type Fallible<T> = Result<T, Box<dyn Error>>;

const TABLE: &str = "[toolchain]\nrust = \"0.0.0\"\n\n[[lane]]\nid = \"secrets\"\nsurfaces = \"local\"\nrequired = true\nfast = true\nbuiltin = \"secrets\"\n";

const ALNUM: &str = "a1B2c3D4e5F6g7H8";

/// A repository with the one lane and one tracked file, removed on drop.
struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            lgwks_std::trace::debug!(%error, "the fixture could not be removed");
        }
    }
}

impl Repo {
    /// The lane's exit code and words for a tracked `k.txt` holding `lines`.
    fn judge(lines: &[String], values: &[String]) -> Fallible<(Option<i32>, String)> {
        let nonce = u64::from_le_bytes(lgwks_std::random::bytes::<8>()?);
        let repo = Self(std::env::temp_dir().join(format!("views-{nonce:x}")));
        fs::create_dir_all(repo.0.join("scripts"))?;
        fs::write(repo.0.join("scripts/gate-lanes.toml"), TABLE)?;
        fs::write(repo.0.join("k.txt"), lines.join("\n"))?;
        for args in [&["init", "-q"][..], &["add", "-A"][..]] {
            let done = Command::new("git")
                .arg("-C")
                .arg(&repo.0)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()?;
            assert!(done.status.success(), "git {args:?}: {done:?}");
        }
        let done = Command::new(env!("CARGO_BIN_EXE_ci-local"))
            .arg("--root")
            .arg(&repo.0)
            .args(["--lane", "secrets", "--jobs", "1"])
            .output()?;
        let said = String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned();
        for value in values {
            assert!(!said.contains(value), "a value is printed: {said}");
        }
        Ok((done.status.code(), said))
    }
}

/// `count` characters of `alphabet`, from the seeded `state` (`SplitMix64`).
fn body(state: &mut u64, alphabet: &str, count: usize) -> String {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mixed = (*state ^ (*state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let skip = usize::from(mixed.to_le_bytes()[5]);
    alphabet.chars().cycle().skip(skip).take(count).collect()
}

/// A made-up `user:password` in base64.
fn login(state: &mut u64) -> String {
    let pair = format!("made-up:{}", body(state, ALNUM, 12));
    lgwks_std::encoding::base64::encode(pair.as_bytes())
}

/// Each of `rows`, a label and its line, must be reported as `kind` on its own line.
fn assert_each_line_named(
    rows: &[(String, String)],
    values: &[String],
    kind: &str,
) -> Fallible<()> {
    let lines: Vec<String> = rows.iter().map(|row| row.1.clone()).collect();
    let (code, said) = Repo::judge(&lines, values)?;
    let missed: Vec<&str> = rows
        .iter()
        .enumerate()
        .filter(|&(at, _)| !said.contains(&format!("k.txt:{}: {kind};", at.saturating_add(1))))
        .map(|(_, row)| row.0.as_str())
        .collect();
    assert!(
        missed.is_empty(),
        "the lane passes {} of {}: {missed:?}",
        missed.len(),
        rows.len()
    );
    assert_eq!(code, Some(1), "{said}");
    Ok(())
}

/// Every `lead`, then `Basic`, then every `gap`, then a login.
fn logins_behind(leads: &[&str], gaps: &[&str]) -> Fallible<()> {
    let mut state = 0x5eed_0101_u64;
    let (mut rows, mut values) = (Vec::new(), Vec::new());
    for lead in leads {
        for gap in gaps {
            let value = login(&mut state);
            let label = format!("{lead}Basic{gap}");
            rows.push((label.clone(), format!("v={label}{value}")));
            values.push(value);
        }
    }
    assert_each_line_named(&rows, &values, "a Basic login")
}

/// A JSON log holds `corp\\Basic\t<login>`: the backslash before `Basic` must not be
/// read as `\B`, yet the `\t` after it must be read as a tab. Both in one line.
#[test]
fn sim_a_backslash_before_basic_and_a_tab_escape_after_it_is_refused() -> Fallible<()> {
    logins_behind(
        &[
            r"\", r"\\", "%5C", "%5c", "%255C", "=5C", r"\u005c", r"\x5c",
        ],
        &[r"\t", r"\\t", "%5Ct", r"\u005ct", r"\T"],
    )
}

/// `100%Basic%20<login>`: `%Ba` and `\xBa` read as one byte and eat the word, and the
/// blank that would show the line as written is itself an escape.
#[test]
fn sim_a_hex_lead_and_an_encoded_blank_do_not_eat_the_word_basic() -> Fallible<()> {
    logins_behind(&["%", r"\x", r"\\x"], &["%20", "=20", r"\u0020", r"\x20"])
}

/// An agent escapes a token it read from a log, layer on layer, three leads deep: all
/// sixteen prefixes, not only the seven the author tried, keep their first letter.
#[test]
fn sim_no_stack_of_three_leads_hides_any_token_prefix() -> Fallible<()> {
    const ATOMS: [&str; 12] = [
        r"\", "%5C", "=5C", r"\u005c", r"\x5c", r"\n", r"\t", "%20", "%3D", "%0A", r"\/", "%",
    ];
    let github = "a GitHub token";
    let slack = "a Slack token";
    let kinds: [(&str, &str, &str, usize, &str); 16] = [
        ("AK", "IA", "A1B2C3D4", 16, "an AWS access key"),
        ("gh", "p_", ALNUM, 36, github),
        ("gh", "o_", ALNUM, 36, github),
        ("gh", "u_", ALNUM, 36, github),
        ("gh", "s_", ALNUM, 36, github),
        ("gh", "r_", ALNUM, 36, github),
        ("github_", "pat_", ALNUM, 60, github),
        ("s", "k-", ALNUM, 24, "an API secret key"),
        ("xo", "xa-", ALNUM, 12, slack),
        ("xo", "xb-", ALNUM, 12, slack),
        ("xo", "xo-", ALNUM, 12, slack),
        ("xo", "xp-", ALNUM, 12, slack),
        ("xo", "xs-", ALNUM, 12, slack),
        ("xo", "xr-", ALNUM, 12, slack),
        ("AI", "za", ALNUM, 35, "a Google API key"),
        ("f", "c-", "0a1b2c3d", 32, "a Firecrawl key"),
    ];
    let mut state = 0x5eed_0102_u64;
    for (head, tail, alphabet, count, kind) in kinds {
        let (mut rows, mut values) = (Vec::new(), Vec::new());
        for first in ATOMS {
            for second in ATOMS {
                let third = body(&mut state, r"\", 1);
                let value = body(&mut state, alphabet, count);
                let label = format!("{first}{second}{third}{head}{tail}");
                rows.push((label.clone(), format!("v={label}{value}")));
                values.push(value);
            }
        }
        assert_each_line_named(&rows, &values, kind)?;
    }
    Ok(())
}

/// A developer writes "see `\Basic` setup" and Windows paths full of `\t`, `\B` and
/// `=41`: reading more views of a line must not block a merge that holds no secret.
#[test]
fn sim_paths_and_prose_read_in_every_view_still_pass() -> Fallible<()> {
    let leads = [
        "", r"\", r"\\", "%5C", "=5C", r"\t", r"\n", "%", r"\x", "=41", "=73",
    ];
    let gaps = [" ", "%20", r"\t", "=20", "+"];
    let words = [
        "authentication",
        "understanding:",
        "setup",
        "realm=\"x\"",
        "<login>",
        "$TOKEN",
        "dXNlcg==",
    ];
    let mut lines = vec![
        r"C:\work\tsk-1234-fix-the-login-page-now".to_owned(),
        r"C:\Basic\AKIA\ghp_\fc-\notes.txt".to_owned(),
        "%5CBasic%5Ct%5Csk-1234".to_owned(),
    ];
    let id = body(&mut 0x5eed_0103_u64, "0a1b2c3d4e5f6789", 32);
    for named in [
        "id=ta", r"logs\ta", r"tmp\di", "?q=de", "%20ri", "%20a", "%20de", "/ma", r"\nta", "v2_ta",
    ] {
        lines.push(format!("{named}sk-{id}"));
    }
    for lead in leads {
        for gap in gaps {
            for word in words {
                lines.push(format!("see {lead}Basic{gap}{word}"));
            }
        }
    }
    let (code, said) = Repo::judge(&lines, &[])?;
    assert_eq!(code, Some(0), "a clean file is refused: {said}");
    assert!(said.contains("no credential in any tracked file"), "{said}");
    Ok(())
}
