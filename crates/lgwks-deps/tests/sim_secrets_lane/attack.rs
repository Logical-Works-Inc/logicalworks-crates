//! Credentials behind rarer escapes and edges, the names that look like one, and the
//! line that is slow to read, through the shipped `ci-local` binary. Every credential
//! here is made up at run time.

use std::fs;
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::{Fallible, Repo, body, token};

const ALNUM: &str = "a1B2c3D4e5F6g7H8";

/// Stages `bytes` as `name` and returns the lane's exit code and words.
fn judged_with(repo: &Repo, name: &str, bytes: &[u8]) -> Fallible<(Option<i32>, String)> {
    fs::write(repo.0.join(name), bytes)?;
    repo.git(&["add", "-A"])?;
    repo.judged(&[])
}

/// The labels of the lines of `k.txt` the lane did not name; no secret is printed.
fn unnamed(repo: &Repo, rows: &[(&str, String, String)]) -> Fallible<Vec<String>> {
    let text: String = rows.iter().map(|row| format!("{}\n", row.1)).collect();
    let (_, said) = judged_with(repo, "k.txt", text.as_bytes())?;
    for row in rows {
        assert!(!said.contains(&row.2), "a value is printed: {said}");
    }
    Ok((1_usize..)
        .zip(rows)
        .filter(|&(at, _)| !said.contains(&format!("k.txt:{at}: ")))
        .map(|(_, row)| row.0.to_owned())
        .collect())
}

/// A saved e-mail writes `=` as `=3D` (RFC 2045, section 6.7); minified JavaScript and
/// C write it `\x3d`; a shell's `printf` has `\x20`, `\v` and `\a`. Each glues a word
/// byte to the token.
#[test]
fn sim_a_token_behind_a_source_or_mail_escape_is_refused() -> Fallible<()> {
    let leads = [
        r"\x3d", r"\x3D", r"\x20", r"\x22", r"\\x3d", r"\v", r"\a", "=3D", "=20",
    ];
    let rows: Vec<(&str, String, String)> = leads
        .iter()
        .map(|lead| (*lead, format!("v={lead}{}", token()), token()))
        .collect();
    let missed = unnamed(&Repo::new("source-escapes")?, &rows)?;
    assert!(
        missed.is_empty(),
        "the lane passes a token behind {missed:?}"
    );
    Ok(())
}

/// A backslash, plain or escaped, may stand before any credential, and with the first
/// letter of some it reads as an escape itself: `\B`, `\A`, `\f`, `\x`. No lead, and no
/// two in a row, may eat into the credential, whether its own blank is plain or escaped.
#[test]
fn sim_no_lead_eats_the_first_letter_of_a_credential() -> Fallible<()> {
    let atoms = [
        "", r"\", r"\\", "%5C", "%5c", "%255C", "=5C", r"\u005c", r"\x5c", r"\n", r"\t", r"\f",
        r"\/", "%2F", "%0A", r"\b", r"\r", r"\a", r"\v", "/", "%20", "%3D", "=3D", "\\\"", "\"",
        " ", r"\u0022", "%",
    ];
    let leads = atoms
        .iter()
        .flat_map(|first| atoms.iter().map(move |second| format!("{first}{second}")));
    let mut state = 0x5eed_0003_u64;
    let mut made = Vec::new();
    for lead in leads {
        let pair = format!("made-up:{}", body(&mut state, ALNUM, 12));
        let login = lgwks_std::encoding::base64::encode(pair.as_bytes());
        let forms = [
            ("AK", "IA", body(&mut state, "A1B2C3D4", 16)),
            ("gh", "s_", body(&mut state, ALNUM, 36)),
            ("github_", "pat_", body(&mut state, ALNUM, 60)),
            ("s", "k-", body(&mut state, ALNUM, 24)),
            ("xo", "xb-", body(&mut state, ALNUM, 24)),
            ("AI", "za", body(&mut state, ALNUM, 35)),
            ("f", "c-", body(&mut state, "0a1b2c3d", 32)),
            ("Ba", "sic ", login.clone()),
            ("ba", "sic%20", login.clone()),
            ("Ba", r"sic\t", login.clone()),
            ("Ba", r"sic\\t", login.clone()),
            ("ba", "sic%5Ct", login.clone()),
            ("Ba", "sic=20", login.clone()),
            ("ba", "sic+%2520", login.clone()),
            ("BA", r"SIC\u0020", login),
        ];
        for (head, tail, value) in forms {
            let label = format!("{lead}{head}{tail}");
            made.push((label.clone(), format!("v={label}{value}"), value));
        }
    }
    let rows: Vec<(&str, String, String)> = made
        .iter()
        .map(|row| (row.0.as_str(), row.1.clone(), row.2.clone()))
        .collect();
    let missed = unnamed(&Repo::new("eaten")?, &rows)?;
    assert!(missed.is_empty(), "the lane passes {missed:?}");
    Ok(())
}

/// DeepSeek and others issue `sk-` plus lowercase hex. In a URL or a JSON string that
/// key is behind an escape. A folder in a Windows path, named `sk-` and a ticket, looks
/// the same once its `\t` or `\n` is undone, and refusing it would block its merge.
#[test]
fn sim_a_lowercase_key_behind_an_escape_is_refused_and_a_folder_is_not() -> Fallible<()> {
    let mut state = 0x5eed_0001_u64;
    let rows: Vec<(&str, String, String)> = ["%3D", "%20", r"\n", r"\t", r"\u003d"]
        .iter()
        .map(|lead| {
            let key = format!("s{}{}", "k-", body(&mut state, "0a1b2c3d4e5f6789", 32));
            (*lead, format!("v={lead}{key}"), key)
        })
        .collect();
    let missed = unnamed(&Repo::new("hex-key")?, &rows)?;
    let folders = concat!(
        r"work\tsk-1423-Refactor-Login-Page",
        "\n",
        r#"{"dir": "notes\\nsk-Office-Network-Inventory"}"#,
        "\n",
    );
    let (code, said) = judged_with(&Repo::new("folders")?, "paths.txt", folders.as_bytes())?;
    assert!(
        missed.is_empty() && code == Some(0),
        "keys passed behind {missed:?}; folders judged {code:?}: {said}"
    );
    Ok(())
}

/// A Google key that ends in `-`, renamed or pasted with an `-old` suffix: the suffix
/// must not excuse it, and a file named so must not be printed by its own finding.
#[test]
fn sim_a_dash_ending_key_with_a_dash_suffix_is_refused_and_not_echoed() -> Fallible<()> {
    let mut state = 0x5eed_0002_u64;
    let mut rows = Vec::new();
    for after in ["-", "-old", "--", "-2.bak"] {
        let key = format!("AI{}{}-", "za", body(&mut state, ALNUM, 34));
        rows.push((after, format!("k={key}{after}"), key));
    }
    let missed = unnamed(&Repo::new("dash-suffix")?, &rows)?;
    let key = format!("AI{}{}-", "za", body(&mut state, ALNUM, 34));
    let named = Repo::new("dash-name")?;
    let (code, said) = judged_with(&named, &format!("{key}-old.env"), token().as_bytes())?;
    assert!(
        missed.is_empty() && code == Some(1) && !said.contains(&key),
        "passed before {missed:?}; the file name's finding: {said}"
    );
    Ok(())
}

/// One line of a URL-encoded blob, `%2Dsk%2D` over and over, under a megabyte. Unescaped
/// it opens 100,000 `sk-` names, and the job that reads it has five minutes for every
/// step. A linear read takes about a second.
#[test]
fn sim_one_encoded_line_does_not_stall_the_lane() -> Fallible<()> {
    let repo = Repo::new("stall")?;
    fs::write(repo.0.join("blob.url"), "%2Dsk%2D".repeat(100_000))?;
    repo.git(&["add", "-A"])?;
    let mut gate = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .arg("--root")
        .arg(&repo.0)
        .args(["--lane", "secrets", "--jobs", "1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut out = gate.stdout.take().ok_or("no pipe")?;
    let (done, ended) = mpsc::sync_channel(1);
    let finished = std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut said = Vec::new();
            let read = out.read_to_end(&mut said);
            done.send(read.map(|_| said))
        });
        let finished = ended.recv_timeout(Duration::from_secs(60)).is_ok();
        if !finished {
            gate.kill()?;
        }
        Ok::<bool, std::io::Error>(finished)
    })?;
    let status = gate.wait()?;
    assert!(finished, "the lane was still reading after 60 s");
    assert_eq!(status.code(), Some(0), "no credential is on that line");
    Ok(())
}
