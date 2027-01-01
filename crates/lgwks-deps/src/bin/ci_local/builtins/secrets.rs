//! The `secrets` lane: no regular file git tracks carries a credential.
//!
//! The commit hook on a developer's machine refuses the same kinds by the same
//! patterns; this is the copy a pull request cannot skip. `git grep` reads what
//! the index holds, and neither a link's target nor a submodule. A finding names the file, the line and the kind, never the value.

use std::io;
use std::path::Path;

use super::{pass, refuse};
use crate::{Context, Verdict};

#[path = "../../../git.rs"]
mod git;

/// The commit hook's patterns, each with what a finding calls it. They need `-P`:
/// under `-E` some builds of git take `\b` for a letter and match nothing.
const KINDS: [(&str, &str); 8] = [
    (
        "-----BEGIN (RSA |EC |OPENSSH |DSA |ENCRYPTED )?PRIVATE KEY-----",
        "a private key",
    ),
    (r"\bAKIA[0-9A-Z]{16}\b", "an AWS access key"),
    (r"\bgh[pousr]_[A-Za-z0-9]{36,}\b", "a GitHub token"),
    (r"\bgithub_pat_[A-Za-z0-9_]{60,}\b", "a GitHub token"),
    (r"\bsk-[A-Za-z0-9_-]{20,}\b", "an API secret key"),
    (r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b", "a Slack token"),
    (r"\bAIza[0-9A-Za-z_-]{35}\b", "a Google API key"),
    (r"\bfc-[a-f0-9]{32}\b", "a Firecrawl key"),
];

/// A line that may hold a `Basic` login: the word, then a blank or an escape.
const BASIC: &str = r"(?i)basic([ \t+]|%|\\)";

/// A line git found.
struct Line {
    /// Its file and its number, `path:12`.
    place: String,
    /// What it says.
    text: Vec<u8>,
}

/// Every tracked line that matches `pattern`. Anything git says on stderr is an
/// error, since it skips an object it cannot read and still exits 0 or 1.
fn lines_with(root: &Path, pattern: &str) -> io::Result<Vec<Line>> {
    let args = ["grep", "--cached", "-naPz", "--no-color", "-e", pattern];
    let found = git::git(root, &args)?;
    if !matches!(found.status.code(), Some(0 | 1)) || !found.stderr.is_empty() {
        lgwks_std::trace::debug!(status = %found.status, "git grep did not read every file");
        return Err(io::Error::other("git grep did not read every file"));
    }
    let mut lines = Vec::new();
    let mut rest = found.stdout.as_slice();
    while !rest.is_empty() {
        let mut parts = rest.splitn(3, |byte| *byte == 0);
        let (Some(path), Some(number), Some(after)) = (parts.next(), parts.next(), parts.next())
        else {
            lgwks_std::trace::debug!("git grep named a line in an unknown form");
            return Err(io::Error::other("git grep named a line in an unknown form"));
        };
        // Only the matched line ends at a line end; a path may hold one.
        let length = after.iter().take_while(|byte| **byte != b'\n').count();
        let (text, left) = after.split_at(length.saturating_add(1).min(after.len()));
        lines.push(Line {
            place: format!(
                "{}:{}",
                String::from_utf8_lossy(path).escape_debug(),
                String::from_utf8_lossy(number)
            ),
            text: text.to_vec(),
        });
        rest = left;
    }
    Ok(lines)
}

/// The byte an escape at the start of `text` stands for, and what follows it: `%2B`
/// in a URL (RFC 3986, section 2.1), `\u002B`, `\/` or `\t` in JSON (RFC 8259,
/// section 7), whose backslash doubles each time JSON holds JSON.
fn escape(text: &[u8]) -> Option<(u8, &[u8])> {
    let slashes = text
        .iter()
        .take(8)
        .take_while(|byte| **byte == b'\\')
        .count();
    let (_, rest) = text.split_at(slashes);
    let (high, low, left) = match *rest {
        [b'%', high, low, ref left @ ..] if slashes == 0 => (high, low, left),
        [b'/', ref left @ ..] if slashes > 0 => return Some((b'/', left)),
        [b't' | b'T', ref left @ ..] if slashes > 0 => return Some((b'\t', left)),
        [b'u' | b'U', b'0', b'0', high, low, ref left @ ..] if slashes > 0 => (high, low, left),
        _ => return None,
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let value = digit(high)?.saturating_mul(16).saturating_add(digit(low)?);
    u8::try_from(value).ok().map(|byte| (byte, left))
}

/// `text` with each escape replaced by the byte it stands for.
fn unescaped(text: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((first, after)) = rest.split_first() {
        let (byte, left) = match escape(rest) {
            Some(found) => found,
            None => (*first, after),
        };
        plain.push(byte);
        rest = left;
    }
    plain
}

/// Whether `token`, opened by `pluses` more `+`, starts as the base64 of `user-id ":"
/// password` (RFC 7617, section 2). No charset is fixed there, and the colon and the
/// control characters are the same bytes in each of them. A token cased as a word is
/// prose, "a basic azote test", unless it decodes to a plain ASCII pair.
fn is_login(pluses: usize, token: &[u8]) -> bool {
    let mut text = "+".repeat(pluses);
    text.push_str(String::from_utf8_lossy(token).trim_end_matches('='));
    // Three bytes to each four characters, and zero bits after a token cut short.
    let whole = text.len().saturating_sub(text.len().div_ceil(4));
    while !text.len().is_multiple_of(4) {
        text.push('A');
    }
    let mut pair = match lgwks_std::encoding::base64::decode(&text) {
        Ok(pair) => pair,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the word after `basic` is not base64");
            return false;
        }
    };
    pair.truncate(whole);
    // Text after the login may read as more base64, `+Accept` or `/verify`, and `echo`
    // leaves a line end inside: what the login opens is judged, not where it ends.
    let clean = pair.iter().take_while(|byte| !byte.is_ascii_control());
    pair.truncate(clean.count());
    let word = token.split_first().is_some_and(|(first, rest)| {
        first.is_ascii_alphabetic() && rest.iter().all(u8::is_ascii_lowercase)
    });
    let prose = word && (pair.len() < 6 || !pair.is_ascii());
    !prose && pair.len() > 1 && pair.contains(&b':')
}

/// Whether `byte` is a blank between the scheme and its token; a form writes `+`.
fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'+')
}

/// Where the first "basic" that a blank follows starts in `text`.
fn opening(text: &[u8]) -> Option<usize> {
    text.windows(6).position(|window| {
        window
            .split_last()
            .is_some_and(|(last, word)| blank(*last) && word.eq_ignore_ascii_case(b"basic"))
    })
}

/// Whether `header`, which follows the word "basic", is a gap and a login, whose
/// token may open with a `+` of its own; and how many bytes the two take.
fn login(header: &[u8]) -> (bool, usize) {
    let gap = header.iter().take_while(|byte| blank(**byte)).count();
    let (blanks, after) = header.split_at(gap);
    let in_token = |byte: &&u8| byte.is_ascii_alphanumeric() || matches!(**byte, b'+' | b'/');
    let sextets = after.iter().take_while(in_token).count();
    let padding = after.iter().skip(sextets).take(2);
    let padding = padding.take_while(|byte| **byte == b'=').count();
    let length = sextets.saturating_add(padding);
    let (token, _) = after.split_at(length);
    let pluses = blanks.iter().rev().take(3);
    let pluses = pluses.take_while(|byte| **byte == b'+').count();
    let reads = |count: usize| count.saturating_add(length) >= 4 && is_login(count, token);
    ((0..=pluses).any(reads), gap.saturating_add(length))
}

/// Whether `plain` holds a login, each header read whole, or up to the next "basic"
/// when `cut`.
fn reads_login(plain: &[u8], cut: bool) -> bool {
    let mut rest = plain;
    while let Some(at) = opening(rest) {
        let (_, after) = rest.split_at(at.saturating_add(5));
        let next = if cut { opening(after) } else { None };
        let header = match next {
            Some(end) => after.split_at(end).0,
            None => after,
        };
        let (found, read) = login(header);
        if found {
            return true;
        }
        (_, rest) = after.split_at(read);
    }
    false
}

/// Whether `text` holds a `Basic` header with its login filled in. One escape may sit
/// inside another, so it is unescaped twice. A token may spell "basic+" itself, and a
/// form may write "basic+" before the header itself, so it is read both ways.
fn holds_login(text: &[u8]) -> bool {
    let plain = unescaped(&unescaped(text));
    reads_login(&plain, false) || reads_login(&plain, true)
}

/// A line for each credential in a tracked file.
fn findings(root: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for &(pattern, kind) in &KINDS {
        let lines = lines_with(root, pattern)?;
        found.extend(lines.iter().map(|line| format!("{}: {kind}", line.place)));
    }
    let logins = lines_with(root, BASIC)?;
    let logins = logins.iter().filter(|line| holds_login(&line.text));
    found.extend(logins.map(|line| format!("{}: a Basic login", line.place)));
    Ok(found)
}

/// No regular file git tracks carries a credential.
pub(crate) fn secrets(context: &Context<'_>) -> Verdict {
    match findings(context.root) {
        Ok(found) if found.is_empty() => pass("no credential in any tracked file"),
        // One line, since the run prints the first line of what a lane says.
        Ok(found) => refuse(format!(
            "{}; read it from the environment; a test builds its made-up one at run time",
            found.join("; ")
        )),
        Err(error) => refuse(format!("the tracked files were not all read: {error}")),
    }
}
