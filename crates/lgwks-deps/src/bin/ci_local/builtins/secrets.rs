//! The `secrets` lane: no tracked file carries a credential.
//!
//! The commit hook on a developer's machine refuses the same kinds; this is the
//! copy a pull request cannot skip. A finding names the file, the line and the
//! kind, never the value.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use lgwks_std::encoding::base64;

use super::{head, pass, refuse, tail};
use crate::receipt::git;
use crate::{Context, GateError, Verdict, fail};

/// What a finding calls any GitHub token.
const GITHUB: &str = "a GitHub token";

/// What a finding calls any Slack token.
const SLACK: &str = "a Slack token";

/// No upper bound on a token's length.
const ANY: usize = usize::MAX;

/// A token that is known by how it starts.
struct Token {
    /// What it starts with, at the start of a word.
    prefix: &'static str,
    /// Whether a byte after the prefix belongs to it.
    alphabet: fn(&u8) -> bool,
    /// The fewest and the most bytes that follow the prefix.
    length: (usize, usize),
    /// What a finding calls it.
    kind: &'static str,
}

/// One row of [`TOKENS`].
const fn token(
    prefix: &'static str,
    alphabet: fn(&u8) -> bool,
    length: (usize, usize),
    kind: &'static str,
) -> Token {
    Token {
        prefix,
        alphabet,
        length,
        kind,
    }
}

/// The token kinds the commit hook refuses, in its order.
const TOKENS: [Token; 15] = [
    token("AKIA", capital, (16, 16), "an AWS access key"),
    token("ghp_", u8::is_ascii_alphanumeric, (36, ANY), GITHUB),
    token("gho_", u8::is_ascii_alphanumeric, (36, ANY), GITHUB),
    token("ghu_", u8::is_ascii_alphanumeric, (36, ANY), GITHUB),
    token("ghs_", u8::is_ascii_alphanumeric, (36, ANY), GITHUB),
    token("ghr_", u8::is_ascii_alphanumeric, (36, ANY), GITHUB),
    token("github_pat_", snake, (60, ANY), GITHUB),
    token("sk-", slug, (20, ANY), "an API secret key"),
    token("xoxa-", slug, (10, ANY), SLACK),
    token("xoxb-", slug, (10, ANY), SLACK),
    token("xoxp-", slug, (10, ANY), SLACK),
    token("xoxs-", slug, (10, ANY), SLACK),
    token("xoxr-", slug, (10, ANY), SLACK),
    token("AIza", slug, (35, 35), "a Google API key"),
    token("fc-", hex, (32, 32), "a Firecrawl key"),
];

/// A capital letter or a digit.
fn capital(byte: &u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit()
}

/// A letter, a digit or `_`.
fn snake(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}

/// A letter, a digit, `-` or `_`.
fn slug(byte: &u8) -> bool {
    snake(byte) || *byte == b'-'
}

/// A lowercase hexadecimal digit.
fn hex(byte: &u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

/// A character of the base64 alphabet, padding aside (RFC 4648, section 4).
fn sextet(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

/// How many bytes at the start of `text` are in `alphabet`.
fn run(text: &str, alphabet: fn(&u8) -> bool) -> usize {
    text.bytes().take_while(alphabet).count()
}

/// Whether `line` holds `wanted` at the start of a word.
fn holds(line: &str, wanted: &Token) -> bool {
    let (least, most) = wanted.length;
    line.match_indices(wanted.prefix).any(|(at, prefix)| {
        let inside_a_word = head(line, at)
            .bytes()
            .next_back()
            .is_some_and(|byte| snake(&byte));
        let length = run(tail(line, at.saturating_add(prefix.len())), wanted.alphabet);
        !inside_a_word && (least..=most).contains(&length)
    })
}

/// Whether `line` opens a PEM private key (RFC 7468, section 10).
fn opens_private_key(line: &str) -> bool {
    line.match_indices("-----BEGIN ").any(|(at, opening)| {
        tail(line, at.saturating_add(opening.len()))
            .split_once("-----")
            .is_some_and(|(label, _)| label.ends_with("PRIVATE KEY"))
    })
}

/// Whether `token` is cased as a word is: prose after "basic", not base64.
fn is_word(token: &str) -> bool {
    let lower = token.bytes().skip(1).all(|byte| byte.is_ascii_lowercase());
    let opens = token.starts_with(|glyph: char| glyph.is_ascii_alphabetic());
    (opens && lower) || token.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// Whether `token` is the base64 of `user-id ":" password` (RFC 7617, section
/// 2). No charset is fixed there, and the colon and the control characters are
/// the same bytes in each of them.
fn is_login(token: &str) -> bool {
    let missing = token.len().next_multiple_of(4).saturating_sub(token.len());
    let pair = match base64::decode(format!("{token}{}", "=".repeat(missing))) {
        Ok(pair) => pair,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the word after `basic` is not base64");
            return false;
        }
    };
    // `echo user:pw | base64` carries the line end inside.
    let ends = pair
        .iter()
        .rev()
        .take_while(|byte| matches!(byte, b'\r' | b'\n'))
        .count();
    let text = pair.len().saturating_sub(ends);
    !is_word(token)
        && text > 1
        && pair.contains(&b':')
        && !pair.iter().take(text).any(u8::is_ascii_control)
}

/// `text` past the blanks it opens with, a URL-encoded one included, or nothing
/// when it opens with none.
fn past_blanks(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(after) = rest
        .strip_prefix([' ', '\t'])
        .or_else(|| rest.strip_prefix("%20"))
    {
        rest = after;
    }
    (rest.len() < text.len()).then_some(rest)
}

/// Whether `line` holds a `Basic` header with its login filled in.
fn holds_login(line: &str) -> bool {
    line.to_ascii_lowercase()
        .match_indices("basic")
        .filter_map(|(at, scheme)| past_blanks(tail(line, at.saturating_add(scheme.len()))))
        .any(|rest| is_login(head(rest, run(rest, sextet))))
}

/// The kinds of credential `line` holds.
fn kinds(line: &str) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = TOKENS
        .iter()
        .filter(|wanted| holds(line, wanted))
        .map(|wanted| wanted.kind)
        .collect();
    if opens_private_key(line) {
        found.push("a private key");
    }
    if holds_login(line) {
        found.push("a Basic login");
    }
    found
}

/// The bytes of a tracked file, or nothing for a link, whose target is a path,
/// a submodule, whose files are its own repository's, and a deleted file.
fn contents(path: &Path) -> Result<Option<Vec<u8>>, GateError> {
    let read = match fs::symlink_metadata(path) {
        Ok(found) if found.is_file() => fs::read(path).map(Some),
        Ok(_) => Ok(None),
        Err(cause) if cause.kind() == ErrorKind::NotFound => Ok(None),
        Err(cause) => Err(cause),
    };
    match read {
        Ok(bytes) => Ok(bytes),
        Err(cause) => fail(
            GateError::Io {
                path: path.to_path_buf(),
                cause,
            },
            "secrets",
        ),
    }
}

/// No file git tracks carries a credential.
pub(crate) fn secrets(context: &Context<'_>) -> Result<Verdict, GateError> {
    let Some(tracked) = git(context.root, &["ls-files", "-z"]) else {
        return Ok(refuse(
            "git could not list the tracked files, so none was read".to_owned(),
        ));
    };
    let mut hits = Vec::new();
    for name in tracked.split_terminator('\0') {
        let Some(bytes) = contents(&context.root.join(name))? else {
            continue;
        };
        for (index, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            for kind in kinds(line) {
                hits.push(format!("{name}:{}: {kind}", index.saturating_add(1)));
            }
        }
    }
    if hits.is_empty() {
        return Ok(pass("no credential in any tracked file"));
    }
    hits.push(
        "read a credential from the environment; a test builds its made-up one at run time"
            .to_owned(),
    );
    Ok(refuse(hits.join("\n")))
}
