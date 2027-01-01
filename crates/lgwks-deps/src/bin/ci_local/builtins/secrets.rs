//! The `secrets` lane: no tracked file carries a credential.
//!
//! The commit hook on a developer's machine refuses the same kinds; this is the
//! copy a pull request cannot skip. It reads what git's index holds, never the
//! checkout and never an older commit. A finding names the file, the line and the
//! kind, never the value.

use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use lgwks_std::encoding::base64;

use super::{head, pass, refuse, tail};
use crate::redirecting_env::REDIRECTING_ENV;
use crate::{Context, Verdict};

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
const TOKENS: [Token; 16] = [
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
    token("xoxo-", slug, (10, ANY), SLACK),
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

/// Whether `before` ends in an ASCII escape that [`escape`] undoes, `\n`, `\x3d`,
/// `\u003d`, `%3D` or `=3D`, or in one inside another, `%253D` or `%5Cn`.
fn ends_an_escape(before: &[u8]) -> bool {
    matches!(
        *before,
        [.., b'\\', _]
            | [.., b'\\', b'x' | b'X', b'0'..=b'7', _]
            | [.., b'\\', b'u' | b'U', b'0', b'0', b'0'..=b'7', _]
            | [.., b'%' | b'=', b'0'..=b'7', _]
            | [.., b'%', b'2', b'5', b'0'..=b'7', _]
            | [.., b'%' | b'=' | b'x' | b'0' | b'5', b'5', b'c' | b'C', _]
    )
}

/// Whether `line` holds `wanted`: some length it may have ends where no letter, digit
/// or `_` runs on. What stands before it is never decoded, since that can eat its
/// first letter, and is not asked about: no word ends in such a prefix. Many end in
/// "sk-", so behind a word byte that one needs an escape there, and 20 bytes with no
/// dash, which the folder in `work\tsk-1234-login` has not.
fn holds(line: &str, wanted: &Token) -> bool {
    let (least, most) = wanted.length;
    line.match_indices(wanted.prefix).any(|(at, prefix)| {
        let before = head(line, at).as_bytes();
        let rest = tail(line, at.saturating_add(prefix.len())).as_bytes();
        // A bounded look, since one line may open many such names.
        let (near, _) = rest.split_at(rest.iter().take(128).take_while(|byte| slug(byte)).count());
        let solid = near.split(|byte| *byte == b'-').any(|run| run.len() >= 20);
        let glued = wanted.prefix == "sk-" && before.last().is_some_and(snake);
        if glued && !(solid && ends_an_escape(before)) {
            return false;
        }
        let longest = rest
            .iter()
            .take(most)
            .take_while(|byte| (wanted.alphabet)(byte))
            .count();
        let ends_a_word = |length: usize| {
            let last = rest.get(length.saturating_sub(1));
            !(last.is_some_and(snake) && rest.get(length).is_some_and(snake))
        };
        (least..=longest).any(ends_a_word)
    })
}

/// Whether `line` opens a private key: PEM (RFC 7468, section 10), or the
/// `PRIVATE KEY BLOCK` of OpenPGP (RFC 9580, section 6.2).
fn opens_private_key(line: &str) -> bool {
    line.match_indices("-----BEGIN ").any(|(at, opening)| {
        tail(line, at.saturating_add(opening.len()))
            .split_once("-----")
            .is_some_and(|(label, _)| label.contains("PRIVATE KEY"))
    })
}

/// The byte two hexadecimal digits write.
fn hex_pair(high: u8, low: u8) -> Option<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let value = digit(high)?.saturating_mul(16).saturating_add(digit(low)?);
    u8::try_from(value).ok()
}

/// The byte an escape at the start of `text` stands for, and what follows it:
/// `%2B` in a URL (RFC 3986, section 2.1), `=3D` in a saved e-mail (RFC 2045,
/// section 6.7), `\x2B` in source code, `\u002B`, `\/` or `\t` in JSON (RFC 8259,
/// section 7), whose backslash doubles each time JSON holds JSON.
fn escape(text: &[u8]) -> Option<(u8, &[u8])> {
    if let &([b'%', hi, lo, ref left @ ..] | [b'=', hi @ b'2'..=b'7', lo, ref left @ ..]) = text {
        return hex_pair(hi, lo).map(|byte| (byte, left));
    }
    let slashes = text
        .iter()
        .take(8)
        .take_while(|byte| **byte == b'\\')
        .count();
    if slashes == 0 {
        return None;
    }
    match *text.get(slashes..)? {
        [b'/', ref left @ ..] => Some((b'/', left)),
        [b't' | b'T', ref left @ ..] => Some((b'\t', left)),
        [letter, ref left @ ..] if b"nNrRbBfFvVaA".contains(&letter) => Some((b'\n', left)),
        [b'u' | b'U', b'0', b'0', high, low, ref left @ ..]
        | [b'x' | b'X', high, low, ref left @ ..] => hex_pair(high, low).map(|byte| (byte, left)),
        _ => None,
    }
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

/// Whether `token` is cased as a word is: prose after "basic", not base64. A
/// padded one is no word.
fn is_word(token: &[u8]) -> bool {
    token.split_first().is_some_and(|(first, rest)| {
        first.is_ascii_alphabetic() && rest.iter().all(u8::is_ascii_lowercase)
    })
}

/// Whether `token`, opened by `pluses` more `+`, is the base64 of `user-id ":"
/// password` (RFC 7617, section 2). No charset is fixed there, and the colon and
/// the control characters are the same bytes in each of them.
fn is_login(pluses: usize, token: &[u8]) -> bool {
    let mut text = "+".repeat(pluses);
    text.push_str(String::from_utf8_lossy(token).trim_end_matches('='));
    // Three bytes to each four characters.
    let whole = text.len().saturating_sub(text.len().div_ceil(4));
    // Filled up with zero bits, so a token cut anywhere still decodes.
    while !text.len().is_multiple_of(4) {
        text.push('A');
    }
    let mut pair = match base64::decode(&text) {
        Ok(pair) => pair,
        Err(error) => {
            lgwks_std::trace::debug!(%error, "the word after `basic` is not base64");
            return false;
        }
    };
    pair.truncate(whole);
    // `echo user:pw | base64` carries the line end inside.
    if pair.ends_with(b"\n") {
        pair.pop();
        if pair.ends_with(b"\r") {
            pair.pop();
        }
    }
    let prose = is_word(token) && (pair.len() < 6 || !pair.is_ascii());
    !prose && pair.len() > 1 && pair.contains(&b':') && !pair.iter().any(u8::is_ascii_control)
}

/// Whether `byte` is a blank between a scheme and its token. A form writes a
/// space as `+`.
fn blank(byte: &u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'+')
}

/// Whether `rest`, which follows the word "basic", is a gap and a login, whose
/// token may open with a `+` of its own. Its escapes are undone here, apart from what
/// stands before the word: in `\Basic\t` the first backslash is no escape.
fn login_follows(rest: &[u8]) -> bool {
    let rest = unescaped(&unescaped(rest));
    let (gap, after) = rest.split_at(rest.iter().take_while(|byte| blank(byte)).count());
    let in_token = |byte: &&u8| !gap.is_empty() && sextet(byte);
    let sextets = after.iter().take_while(in_token).count();
    let padding = after
        .iter()
        .skip(sextets)
        .take(2)
        .take_while(|byte| **byte == b'=')
        .count();
    let (token, _) = after.split_at(sextets.saturating_add(padding));
    let pluses = gap
        .iter()
        .rev()
        .take(3)
        .take_while(|byte| **byte == b'+')
        .count();
    (0..=pluses).any(|count| count.saturating_add(token.len()) >= 4 && is_login(count, token))
}

/// Whether `plain` holds a `Basic` header with its login filled in. It is cut at
/// each "basic", so a login is read to its end and no byte is read twice.
fn holds_login(plain: &[u8]) -> bool {
    let scheme = b"basic";
    let opens: Vec<usize> = plain
        .windows(scheme.len())
        .enumerate()
        .filter(|&(_, word)| word.eq_ignore_ascii_case(scheme))
        .map(|(at, _)| at)
        .filter(|at| {
            plain
                .get(at.saturating_add(scheme.len()))
                .is_some_and(|byte| blank(byte) || b"\\%=".contains(byte))
        })
        .collect();
    let ends = opens.iter().copied().skip(1).chain([plain.len()]);
    opens
        .iter()
        .zip(ends)
        .filter_map(|(at, end)| plain.get(at.saturating_add(scheme.len())..end))
        .any(login_follows)
}

/// The kinds of credential `line` holds. It is judged as written, and unescaped twice,
/// one escape inside another, for a credential with an escape in itself.
fn kinds(line: &str) -> Vec<&'static str> {
    let plain = unescaped(&unescaped(line.as_bytes()));
    let read = String::from_utf8_lossy(&plain);
    let mut found: Vec<&'static str> = TOKENS
        .iter()
        .filter(|wanted| holds(line, wanted) || (wanted.prefix != "sk-" && holds(&read, wanted)))
        .map(|wanted| wanted.kind)
        .collect();
    if opens_private_key(line) || opens_private_key(&read) {
        found.push("a private key");
    }
    if holds_login(line.as_bytes()) || holds_login(&plain) {
        found.push("a Basic login");
    }
    found
}

/// `git` in `root`, and in no repository a hook's variables name. It reads the
/// objects a push sends, never a stand-in that `git replace` put before them.
fn git(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--no-replace-objects", "-C"])
        .arg(root)
        .args(args)
        .stderr(Stdio::null());
    for name in REDIRECTING_ENV {
        command.env_remove(name);
    }
    command
}

/// A file git tracks.
struct Tracked {
    /// The name of the object that holds its content.
    object: String,
    /// Its path, as text.
    path: String,
}

/// An answer of `git` that is not the one its manual describes.
fn unexpected(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// The file one entry of `git ls-files --stage` names: mode, object and stage,
/// a tab, and the path.
fn entry(listed: &str) -> Option<Tracked> {
    let (stage, path) = listed.split_once('\t')?;
    Some(Tracked {
        object: stage.split(' ').nth(1)?.to_owned(),
        path: path.to_owned(),
    })
}

/// Every file git tracks in `root`, a link included, since git stores its target
/// as content. A submodule's files are its own repository's.
fn tracked(root: &Path) -> io::Result<Vec<Tracked>> {
    let listed = git(root, &["ls-files", "--stage", "-z"])
        .stdin(Stdio::null())
        .output()?;
    if !listed.status.success() {
        lgwks_std::trace::debug!(status = %listed.status, "git could not list the tracked files");
        return Err(unexpected("git could not list them"));
    }
    String::from_utf8_lossy(&listed.stdout)
        .split_terminator('\0')
        .filter(|listed| !listed.starts_with("160000 "))
        .map(|listed| entry(listed).ok_or_else(|| unexpected("git listed one in an unknown form")))
        .collect()
}

/// The content of `object`, asked of a running `git cat-file --batch`.
fn content(ask: &mut impl Write, answer: &mut impl BufRead, object: &str) -> io::Result<Vec<u8>> {
    writeln!(ask, "{object}")?;
    ask.flush()?;
    let mut header = String::new();
    answer.read_line(&mut header)?;
    let size = header
        .trim_end()
        .rsplit_once(" blob ")
        .and_then(|(_, size)| size.parse().ok())
        .ok_or_else(|| unexpected("git does not hold the content of one"))?;
    let mut bytes = vec![0; size];
    answer.read_exact(&mut bytes)?;
    // A line end closes each answer.
    answer.read_exact(&mut [0])?;
    Ok(bytes)
}

/// What `bytes` say: UTF-16 behind its byte order mark, which a PowerShell
/// redirect writes, and UTF-8 otherwise.
fn text(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match *bytes {
        [0xFF, 0xFE, ref rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, ref rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// How a finding names `file`: by its path, or by its object when the path holds
/// a credential itself.
fn place(file: &Tracked) -> String {
    if kinds(&file.path).is_empty() {
        file.path.escape_debug().to_string()
    } else {
        format!("the name of object {}", file.object)
    }
}

/// What `file`, holding `bytes`, gives away, in its name and in each line.
fn judge(file: &Tracked, bytes: &[u8]) -> Vec<String> {
    let place = place(file);
    let named = kinds(&file.path)
        .into_iter()
        .map(|kind| format!("{place}: {kind}"));
    let text = text(bytes);
    let held = text.lines().enumerate().flat_map(|(index, line)| {
        kinds(line)
            .into_iter()
            .map(move |kind| (index.saturating_add(1), kind))
    });
    named
        .chain(held.map(|(line, kind)| format!("{place}:{line}: {kind}")))
        .collect()
}

/// A line for each credential in each of `files`.
fn findings(root: &Path, files: &[Tracked]) -> io::Result<Vec<String>> {
    let mut reader = git(root, &["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let found = match (reader.stdin.take(), reader.stdout.take()) {
        (Some(mut ask), Some(answer)) => {
            let mut answer = BufReader::new(answer);
            files.iter().try_fold(Vec::new(), |mut hits, file| {
                let bytes = content(&mut ask, &mut answer, &file.object)?;
                hits.extend(judge(file, &bytes));
                Ok(hits)
            })
        }
        (_, _) => Err(unexpected("git opened no pipe")),
    };
    reader.wait()?;
    found
}

/// No file git tracks carries a credential.
pub(crate) fn secrets(context: &Context<'_>) -> Verdict {
    let found = tracked(context.root).and_then(|files| findings(context.root, &files));
    let mut hits = match found {
        Ok(hits) => hits,
        Err(error) => {
            return refuse(format!("the tracked files were not all read: {error}"));
        }
    };
    if hits.is_empty() {
        return pass("no credential in any tracked file");
    }
    hits.push(
        "read a credential from the environment; a test builds its made-up one at run time"
            .to_owned(),
    );
    // One line, since the run prints the first line of what a lane says.
    refuse(hits.join("; "))
}
