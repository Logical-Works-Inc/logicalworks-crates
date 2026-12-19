//! The gate's `curl` deadline rule over the days the first families did not draw:
//! a last deadline of zero, an option that swallows the deadline as its value, and
//! a fetch hidden after a quoted `#` or spelled `curl.exe`.
//!
//! Source: #1282 (PR #1365). Requirement proved: whatever spelling the runner reads
//! as a `curl`, the gate passes only the one bounded spelling, `BOUNDED`.

use std::error::Error;
use std::fs;

use crate::sim_toolchain_gate::Tree;
use crate::sim_toolchain_stranger::{put, settle};
use crate::toolchain_box::TestResult;

/// The first line of a `run:` block in [`fetching`], counted from 1.
const FIRST_LINE: usize = 10;

/// A workflow `zz-fetch` whose one job runs `lines` as one `run: |` block.
fn fetching(lines: &[String]) -> String {
    let head =
        "name: zz-fetch\non:\n  workflow_dispatch:\njobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n";
    let body: String = lines
        .iter()
        .map(|line| format!("          {line}\n"))
        .collect();
    format!("{head}    steps:\n      - uses: actions/checkout@v7.0.1\n      - run: |\n{body}")
}

/// Judges one workflow of `refused` then `allowed` command lines: each refused
/// line is named by its number in the refusal, no allowed line is, and the exit
/// is `1` exactly when something was refused. Returns what went wrong.
fn judge_curls(
    tree: &Tree,
    label: &str,
    refused: &[String],
    allowed: &[String],
) -> Result<Vec<String>, Box<dyn Error>> {
    let all: Vec<String> = refused.iter().chain(allowed).cloned().collect();
    put(tree, ".github/workflows/zz-curl.yml", &fetching(&all))?;
    let verdict = tree.parity()?;
    let mut missed = Vec::new();
    for (index, line) in all.iter().enumerate() {
        let at = FIRST_LINE.saturating_add(index);
        let named = verdict
            .stderr
            .contains(&format!("zz-curl.yml:{at} has a `curl`"));
        if named != (index < refused.len()) {
            missed.push(format!(
                "{label}: `{line}` (line {at}) was {}",
                if named {
                    "refused though it has a deadline"
                } else {
                    "let through with none"
                }
            ));
        }
    }
    let want = i32::from(!refused.is_empty());
    if verdict.code != Some(want) {
        missed.push(format!(
            "{label}: exit {:?}, wanted {want}, stderr {:?}",
            verdict.code, verdict.stderr
        ));
    }
    Ok(missed)
}

/// The command lines of a `(label, line)` table, owned.
fn column(table: &[(&str, &str)]) -> Vec<String> {
    table.iter().map(|&(_, line)| line.to_owned()).collect()
}

/// The address every story fetches.
const URL: &str = "https://example.invalid/x";

/// The words of the one bounded spelling before its value list.
const BOUNDED: &str = "curl -q --globoff --max-time 20 --fail --silent --show-error";

/// The bounded spelling with `options` before its `--`.
fn bounded(options: &str) -> String {
    let gap = if options.is_empty() { "" } else { " " };
    format!("{BOUNDED}{gap}{options} -- \"{URL}\"")
}

#[test]
fn sim_a_curl_whose_last_deadline_is_zero_is_refused_and_one_whose_last_is_real_is_not()
-> TestResult {
    // Story: an agent tuning a flaky download keeps the committed `-m 20` and, later
    // in the same command, adds `--max-time 0` "while debugging". curl takes the
    // last value and zero means no limit, so the fetch can hold the job past its
    // wall; a reader that stops at the first positive deadline calls it bounded.
    // Only the one bounded spelling passes, so the mirror, a zero first and a real
    // deadline last, is refused too, and the bounded spelling with a zero is refused.
    let wins = [
        format!("curl -fsSL -m 20 -m 0 {URL}"),
        format!("curl -fsSL --max-time 20 --max-time 0 {URL}"),
        format!("curl -fsSL --max-time=20 --max-time=0 {URL}"),
        format!("curl -fsSL -m20 -m0 {URL}"),
        format!("curl -fsSL -m 20 --max-time 0 {URL}"),
        format!("curl -fsSL -m 20 {URL} -m 0"),
        format!("curl -m 20 -fsSm 0 {URL}"),
        // A bare option the gate does not know must not swallow the deadline after it.
        format!("curl -fsSL --max-time 20 --no-clobber --max-time 0 {URL}"),
        format!("curl -fsSL -m 20 --clobber -m 0 {URL}"),
        format!("curl -fsSL -m 20 --trace-ids --max-time=0 {URL}"),
        format!("curl -fsSL -m 20 --tftp-no-options -m0 {URL}"),
        format!("curl -fsSL -m 20 --proxy-tlsv1 -fsSm 0 {URL}"),
        format!("curl -fsSL -m 20 --metalink --max-time 0 {URL}"),
        format!("curl -fsSL -m 20 --a-flag-of-a-later-curl --max-time 0 {URL}"),
        format!("curl -fsSL -m 0 -m 20 {URL}"),
        format!("curl -fsSL --max-time 0 --max-time 20 {URL}"),
        format!("curl -fsSL -m 0 --max-time=20 {URL}"),
        format!("curl -fsSL --max-time 20 {URL}"),
        bounded("--max-time 0"),
        bounded("-m 0"),
        bounded("").replace("--max-time 20", "--max-time 0"),
        bounded("").replace("--max-time 20", "--max-time 301"),
    ];
    let real = [
        bounded(""),
        bounded("--retry 5 --retry-all-errors --retry-max-time 120 --location"),
        bounded("--location --header \"Accept: x\" --output \"/tmp/x\""),
    ];
    let tree = Tree::new("worst-day-last-wins")?;
    let mut missed = judge_curls(&tree, "mixed", &wins, &real)?;
    missed.extend(judge_curls(&tree, "bounded alone", &[], &real)?);
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    let committed = tree.parity()?;
    tree.finish()?;
    assert_eq!(
        committed.code,
        Some(0),
        "the committed tree: {}",
        committed.stderr
    );
    settle(
        missed,
        "a fetch whose last deadline is none was judged bounded",
    )
}

/// Options of curl 8.7.1 (`curl --help all`) that take a value, most of them
/// missing from the gate's list, and a few it knows.
const VALUED_LONG: [&str; 106] = [
    "abstract-unix-socket",
    "alt-svc",
    "aws-sigv4",
    "capath",
    "cert-type",
    "ciphers",
    "connect-to",
    "create-file-mode",
    "crlfile",
    "curves",
    "delegation",
    "dns-interface",
    "dns-ipv4-addr",
    "dns-ipv6-addr",
    "dns-servers",
    "doh-url",
    "egd-file",
    "engine",
    "etag-compare",
    "etag-save",
    "expect100-timeout",
    "ftp-account",
    "ftp-alternative-to-user",
    "ftp-method",
    "ftp-port",
    "ftp-ssl-ccc-mode",
    "happy-eyeballs-timeout-ms",
    "haproxy-clientip",
    "hostpubmd5",
    "hostpubsha256",
    "hsts",
    "interface",
    "ipfs-gateway",
    "keepalive-time",
    "key-type",
    "krb",
    "libcurl",
    "local-port",
    "login-options",
    "mail-auth",
    "mail-from",
    "mail-rcpt",
    "netrc-file",
    "noproxy",
    "oauth2-bearer",
    "output-dir",
    "parallel-max",
    "pass",
    "pinnedpubkey",
    "proto",
    "proto-default",
    "proto-redir",
    "proxy-cacert",
    "proxy-capath",
    "proxy-cert",
    "proxy-cert-type",
    "proxy-ciphers",
    "proxy-crlfile",
    "proxy-header",
    "proxy-key",
    "proxy-key-type",
    "proxy-pass",
    "proxy-pinnedpubkey",
    "proxy-service-name",
    "proxy-tls13-ciphers",
    "proxy-tlsauthtype",
    "proxy-tlspassword",
    "proxy-tlsuser",
    "proxy-user",
    "pubkey",
    "quote",
    "random-file",
    "rate",
    "request-target",
    "sasl-authzid",
    "service-name",
    "socks4",
    "socks4a",
    "socks5",
    "socks5-gssapi-service",
    "socks5-hostname",
    "speed-limit",
    "stderr",
    "telnet-option",
    "tftp-blksize",
    "tls-max",
    "tls13-ciphers",
    "tlsauthtype",
    "tlspassword",
    "tlsuser",
    "trace",
    "trace-ascii",
    "trace-config",
    "unix-socket",
    "url-query",
    "variable",
    "cacert",
    "output",
    "header",
    "data",
    "user-agent",
    "write-out",
    "resolve",
    "retry",
    "limit-rate",
    "range",
];

#[test]
fn sim_a_valued_curl_option_swallows_the_flag_after_it_and_the_fetch_stays_unbounded() -> TestResult
{
    // Story: `curl --stderr --max-time 5 URL`: `--stderr` takes the next word as the
    // file to write to, so `--max-time` is that file name and `5` is a second URL.
    // The fetch has no deadline, yet a reader that does not know `--stderr` takes a
    // value sees `--max-time 5`. curl 8.7.1 has about a hundred such options, and
    // the short `-D` and `-U` are two more. The gate passes none of them: the
    // bounded spelling takes no option but its own, given a value or not, so one
    // put into it is refused as well, and so is the swallow review found,
    // `--mail-rcpt-allowfails -e -m20`.
    let mut swallowed = Vec::new();
    let mut given = Vec::new();
    let flags = VALUED_LONG.iter().map(|name| format!("--{name}"));
    for flag in flags.chain(["-D", "-U"].map(str::to_owned)) {
        swallowed.push(format!("curl {flag} --max-time 5 {URL}"));
        swallowed.push(format!("curl {flag} v --max-time 5 {URL}"));
        if !["--output", "--header", "--user-agent"].contains(&flag.as_str()) {
            swallowed.push(bounded(&format!("{flag} \"v\"")));
        }
    }
    swallowed.push(format!("curl -fsSL --mail-rcpt-allowfails -e -m20 {URL}"));
    given.push(bounded(""));
    let tree = Tree::new("worst-day-valued")?;
    let missed = judge_curls(&tree, "options", &swallowed, &given)?;
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    tree.finish()?;
    settle(
        missed,
        "a valued option's swallowed deadline was taken for a deadline",
    )
}

/// Fetches written after a `#` a shell keeps inside a word, or for a Windows runner.
const HIDDEN_CURLS: [(&str, &str); 9] = [
    (
        "an escaped quote before a hash",
        "echo \"say \\\" #1\"; curl -fsSL https://example.invalid/x",
    ),
    (
        "a double-quoted hash",
        "echo \"run #1\"; curl -fsSL https://example.invalid/x",
    ),
    (
        "a single-quoted hash",
        "echo 'job #2' && curl -fsSL https://example.invalid/x",
    ),
    (
        "a hash in a grep",
        "git log --grep \"fix #12\" ; curl -fsSL https://example.invalid/x",
    ),
    (
        "a hash in a printf",
        "printf '%s\\n' \"a #b\" | curl -fsSL https://example.invalid/x",
    ),
    (
        "a hash in a here-string",
        "cat <<< \"tag #9\" && curl -fsSL https://example.invalid/x",
    ),
    ("curl.exe", "curl.exe -fsSL https://example.invalid/x"),
    (
        "curl.exe by a path",
        "/c/Windows/System32/curl.exe -fsSL https://example.invalid/x",
    ),
    (
        "curl.exe after a pipe",
        "echo go | curl.exe -fsSL https://example.invalid/x",
    ),
];

#[test]
fn sim_a_curl_after_a_quoted_hash_or_spelled_curl_exe_is_still_a_curl_with_no_deadline()
-> TestResult {
    // Story: an `echo` cites "#1365" and the same line goes on to fetch with no
    // deadline; a step on a Windows runner calls `curl.exe`. A reader that cuts the
    // line at the first ` #` (a shell keeps it inside the quotes) or matches the
    // word `curl` alone never sees the fetch, and it stalls past the wall exactly
    // as run 45910843702 did. The same lines in the bounded spelling pass, but for
    // `curl.exe`, which is not that spelling.
    let tree = Tree::new("worst-day-hash")?;
    let mut bare = vec![format!("curl -fsSL {URL}")];
    bare.extend(column(&HIDDEN_CURLS));
    let mut missed = judge_curls(&tree, "hidden", &bare, &[])?;
    let (windows, timed): (Vec<String>, Vec<String>) = bare
        .iter()
        .map(|line| line.replace(&format!("-fsSL {URL}"), &format!("-- \"{URL}\"")))
        .map(|line| line.replace("curl -- ", &format!("{BOUNDED} -- ")))
        .map(|line| {
            line.replace(
                "curl.exe -- ",
                &format!("curl.exe{} -- ", BOUNDED.trim_start_matches("curl")),
            )
        })
        .partition(|line| line.contains("curl.exe"));
    missed.extend(judge_curls(&tree, "bounded", &windows, &timed)?);
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    tree.finish()?;
    settle(missed, "a curl with no deadline got past rule 12 unseen")
}
