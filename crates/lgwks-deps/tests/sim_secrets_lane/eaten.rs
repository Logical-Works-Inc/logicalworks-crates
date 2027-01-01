//! Siblings of "a lead eats the first letter of a credential", through the shipped
//! `ci-local`. Every credential here is made up at run time.

use std::fs;

use super::{Fallible, Repo, body};

const MIXED: &str = "a1B2c3D4e5F6g7H8";

/// A repository tracking one file.
fn holding(name: &str, text: &str) -> Fallible<Repo> {
    let repo = Repo::new("eaten-byte")?;
    fs::write(repo.0.join(name), text)?;
    repo.git(&["add", "-A"])?;
    Ok(repo)
}

/// A made-up `user:password` in base64.
fn login(pair: &str) -> String {
    lgwks_std::encoding::base64::encode(pair.as_bytes())
}

/// Every way the lane says it reads to write one byte.
fn writings(byte: u8) -> [String; 5] {
    [
        format!("%{byte:02X}"),
        format!("={byte:02X}"),
        format!(r"\u00{byte:02x}"),
        format!(r"\\u00{byte:02X}"),
        format!(r"\x{byte:02x}"),
    ]
}

/// A log holds `100%` before a key and is URL-encoded once: `%25fc-...`. The line as
/// written has a digit before the key, and read twice `%fc` is one byte, so only the
/// line read once shows it. Every written form of every printable ASCII byte is put
/// before each credential that opens with a letter: none may hide it.
#[test]
fn sim_an_encoded_byte_before_a_credential_never_eats_it() -> Fallible<()> {
    let kinds = [
        ("AK", "IA", "A1B2C3D4", 16, "an AWS access key"),
        ("gh", "p_", MIXED, 36, "a GitHub token"),
        ("s", "k-", MIXED, 24, "an API secret key"),
        ("xo", "xb-", MIXED, 12, "a Slack token"),
        ("AI", "za", MIXED, 35, "a Google API key"),
        ("f", "c-", "0a1b2c3d", 32, "a Firecrawl key"),
        ("Ba", "sic ", "", 0, "a Basic login"),
    ];
    let mut state = 0x5eed_0201_u64;
    let (mut lines, mut rows, mut values) = (Vec::new(), Vec::new(), Vec::new());
    for lead in (b' '..=b'~').flat_map(writings) {
        for (head, tail, alphabet, count, kind) in kinds {
            let value = if count == 0 {
                login(&format!("made-up:{}", body(&mut state, MIXED, 12)))
            } else {
                body(&mut state, alphabet, count)
            };
            lines.push(format!("v={lead}{head}{tail}{value}"));
            rows.push((format!("{lead}{head}{tail}"), kind));
            values.push(value);
        }
    }
    let (code, said) = holding("k.txt", &lines.join("\n"))?.judged(&[])?;
    let missed: Vec<&str> = (1..)
        .zip(&rows)
        .filter(|&(at, row)| !said.contains(&format!("k.txt:{at}: {};", row.1)))
        .map(|(_, row)| row.0.as_str())
        .collect();
    assert!(missed.is_empty(), "the lane passes {missed:?}");
    assert_eq!(code, Some(1), "{said}");
    for value in values {
        assert!(!said.contains(&value), "a value is printed: {said}");
    }
    Ok(())
}

/// A crawler saves a page under its encoded address, `100%25fc-<key>`, and the page
/// holds a second token. The finding names the file, so a name read wrongly puts the
/// key itself into a public CI log.
#[test]
fn sim_a_key_in_an_encoded_file_name_is_not_printed_beside_another_finding() -> Fallible<()> {
    let mut state = 0x5eed_0202_u64;
    let key = body(&mut state, "0a1b2c3d", 32);
    let inside = format!("gh{}{}", "p_", body(&mut state, "a1B2c3D4", 36));
    let (code, said) = holding(&format!("100%25fc-{key}.html"), &inside)?.judged(&[])?;
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("a GitHub token"), "{said}");
    assert!(!said.contains(&key), "the key is in the log: {said}");
    assert!(!said.contains(&inside), "the token is in the log: {said}");
    Ok(())
}

/// A saved e-mail or a log line ends a header with `=20`, `%0A` or `\n` glued to the
/// login. Reading what follows `Basic` in its own right must not make the tail part of
/// the token, padded or not, whatever stands before the word.
#[test]
fn sim_an_escape_glued_after_a_login_does_not_hide_it() -> Fallible<()> {
    let tails = [
        "=20", "%0A", r"\n", r"\r\n", r#"\""#, "%22", "=3D", r"\u0026",
    ];
    let mut lines = Vec::new();
    for pair in ["made-up:pw1", "made-up:pw12", "made-up:pw123"] {
        let token = login(pair);
        for lead in ["", r"\", "%5C", "%", r"\x"] {
            for tail in tails {
                lines.push(format!("{lead}Basic {token}{tail}"));
            }
        }
    }
    let (code, said) = holding("mail.eml", &lines.join("\n"))?.judged(&[])?;
    let missed: Vec<&String> = (1..)
        .zip(&lines)
        .filter(|&(at, _)| !said.contains(&format!("mail.eml:{at}: a Basic login")))
        .map(|(_, line)| line)
        .collect();
    assert!(missed.is_empty(), "the lane passes {missed:?}");
    assert_eq!(code, Some(1), "{said}");
    Ok(())
}
