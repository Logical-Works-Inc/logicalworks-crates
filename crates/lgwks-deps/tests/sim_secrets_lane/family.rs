//! The families behind the review's findings, through the shipped `ci-local` binary.

use super::{Fallible, Repo, assert_found, body, token};
use std::fs;

const ALNUM: &str = "a1B2c3D4e5F6g7H8";

/// Commits `lines` as one file and names each the lane did not report by its label.
/// No line's `secret` may be printed.
fn unreported(
    repo: &Repo,
    lines: &[(String, String)],
    secrets: &[String],
) -> Fallible<Vec<String>> {
    let text: String = lines.iter().map(|pair| format!("{}\n", pair.1)).collect();
    fs::write(repo.0.join("k.txt"), text)?;
    repo.git(&["add", "-A"])?;
    let (_, said) = repo.judged(&[])?;
    for secret in secrets {
        assert!(!said.contains(secret), "a value is printed: {said}");
    }
    Ok(lines
        .iter()
        .enumerate()
        .filter(|&(index, _)| !said.contains(&format!("k.txt:{}: ", index.saturating_add(1))))
        .map(|(_, pair)| pair.0.clone())
        .collect())
}

/// Each `(label, what stands before the token)` on a line of its own, all refused.
fn assert_every_lead_refused(name: &str, leads: &[(String, String)]) -> Fallible<()> {
    let repo = Repo::new(name)?;
    let lines: Vec<(String, String)> = leads
        .iter()
        .map(|pair| (pair.0.clone(), format!("v={}{}", pair.1, token())))
        .collect();
    let missed = unreported(&repo, &lines, &[token()])?;
    assert!(
        missed.is_empty(),
        "the lane passes a token behind {missed:?}"
    );
    Ok(())
}

/// A serializer glues a token to the escape before it: every byte that is no part of a
/// token, written as a URL, a doubly encoded URL or JSON writes it, and each of JSON's
/// own two-character escapes (RFC 8259, section 7), form feed and backspace included.
#[test]
fn sim_a_token_behind_any_url_or_json_escape_is_refused() -> Fallible<()> {
    let mut leads: Vec<(String, String)> = ["b", "f", "n", "r", "t", "/", "\"", "\\"]
        .iter()
        .map(|name| (format!("\\{name}"), format!("\\{name}")))
        .collect();
    let breaks = (0_u8..=127).filter(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_');
    for byte in breaks {
        for lead in [
            format!("%{byte:02X}"),
            format!("%25{byte:02x}"),
            format!("\\u00{byte:02X}"),
            format!("\\\\u00{byte:02x}"),
        ] {
            leads.push((lead.clone(), lead));
        }
    }
    assert_every_lead_refused("escapes", &leads)
}

/// A Google key may end in `-`, and then a quote, a file suffix, a letter or a line end
/// follows it. None of them makes the key a longer word.
#[test]
fn sim_a_key_ending_in_a_dash_is_refused() -> Fallible<()> {
    let repo = Repo::new("dash")?;
    let mut state = 0x60b6_5c89_u64;
    let (mut lines, mut keys) = (Vec::new(), Vec::new());
    for after in ["", " ", "\"", ".bak", "/x", "x", "%3D"] {
        let key = format!("AI{}{}-", "za", body(&mut state, ALNUM, 34));
        lines.push((format!("followed by {after:?}"), format!("k={key}{after}")));
        keys.push(key);
    }
    let missed = unreported(&repo, &lines, &keys)?;
    assert!(missed.is_empty(), "the lane passes a key {missed:?}");
    Ok(())
}

/// A fixture in big-endian UTF-16, a submodule whose objects this repository does not
/// hold, and a percent-encoded private key: the submodule must not stop the read, and
/// both credentials are named.
#[test]
fn sim_a_submodule_and_wide_text_do_not_stop_the_read() -> Fallible<()> {
    let repo = Repo::new("submodule")?;
    let wide: Vec<u8> = format!("\u{feff}one\nkey={}\n", token())
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    fs::write(repo.0.join("be.txt"), wide)?;
    let key = format!("-----BEGIN%20{}%20KEY-----", "PRIVATE");
    fs::write(repo.0.join("z.url"), &key)?;
    repo.git(&["add", "-A"])?;
    let gitlink = format!("160000,{},a-sub", "1".repeat(40));
    repo.git(&["update-index", "--add", "--cacheinfo", &gitlink])?;
    let judged = repo.judged(&[])?;
    assert_found(&judged, "be.txt:2: a GitHub token", &token());
    assert_found(&judged, "z.url:1: a private key", &key);
    Ok(())
}

/// What passed before escapes were undone for tokens must still pass: a Windows path,
/// plain or inside JSON, whose folder starts `t` or `n` and then `sk-`, beside long
/// lines built to be read over and over.
#[test]
fn sim_a_windows_path_and_hostile_long_lines_pass() -> Fallible<()> {
    let repo = Repo::new("windows-path")?;
    let text = [
        r"work\tsk-1234-refactor-the-login-page".to_owned(),
        r#"{"dir": "work\\nsk-office-network-inventory"}"#.to_owned(),
        "-ghp_".repeat(100_000),
        "\\".repeat(500_000),
        "-----BEGIN ".repeat(50_000),
        "Basic +++".repeat(50_000),
    ]
    .join("\n");
    fs::write(repo.0.join("paths.txt"), text)?;
    repo.git(&["add", "-A"])?;
    let (code, said) = repo.judged(&[])?;
    assert_eq!(code, Some(0), "refused with no credential there: {said}");
    Ok(())
}
