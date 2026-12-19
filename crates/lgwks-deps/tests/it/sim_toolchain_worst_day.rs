//! The one-source-of-the-nightly gate over the days the first families did not draw:
//! a path YAML writes in an escape, a `curl` whose last deadline is zero, a lane
//! table a person reformats or empties, a channel typed by hand, a nightly named in
//! an expression.
//!
//! Source: #1282 (PR #1365). Requirement proved: whatever spelling the runner reads
//! as a local action or as a `curl`, the gate judges what the runner runs; a lane
//! table that stops naming the release jobs is never a silent pass; a workflow
//! never names a nightly in an expression; a toolchain file that is no dated
//! nightly is stopped before a job builds on it.

use std::error::Error;
use std::fs;

use crate::replay::{refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_toolchain_gate::{Outcome, Tree};
use crate::sim_toolchain_stranger::{
    SITES, put, release_pin, respelled, settle, unadmitted, unrefused,
};
use crate::toolchain_box::{TestResult, another, nightly, read, toolchain_toml};

/// The line of the lane table that names the release jobs.
const JOBS_LINE: &str =
    "release_jobs = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]";

/// The pin a release job carries, as the workflows spell it.
const PIN_LINE: &str = "toolchain: \"1.100.1\"";

/// The workflow a story writes its call into.
const SIM: &str = ".github/workflows/zz-sim.yml";

/// The committed channel, the release, and a fresh copy of the tree for `case`.
fn world(case: &str) -> Result<(String, String, Tree), Box<dyn Error>> {
    Ok((read("rust-toolchain.toml")?, release_pin()?, Tree::new(case)?))
}

/// A nightly the committed toolchain file does not name.
fn stale_draw(rng: &mut Rng, current: &str) -> Result<String, Box<dyn Error>> {
    let stale = another(&nightly(rng))?;
    if current.contains(&stale) {
        return refuse(format!("the draw {stale} is the committed channel"));
    }
    Ok(stale)
}

/// A composite action that runs hosted-rust pinned to `pin`.
fn action_pinning(pin: &str) -> String {
    let head = "name: zz-sim\ndescription: sim\nruns:\n  using: composite\n  steps:\n";
    format!(
        "{head}    - uses: ./.github/actions/hosted-rust\n      with:\n        toolchain: \"{pin}\"\n        cache-key: sim\n"
    )
}

/// A workflow whose one job runs `call` after the checkout.
fn calling(call: &str) -> String {
    let head = "name: zz-sim\non:\n  workflow_dispatch:\njobs:\n  sim:\n";
    format!(
        "{head}    runs-on: ubuntu-24.04-arm\n    steps:\n      - uses: actions/checkout@v7.0.1\n      {call}\n"
    )
}

/// The failure line unless the gate refused, naming the stale pin it found or the
/// workflow whose call it could not follow.
fn unjudged(label: &str, call: &str, stale: &str, verdict: &Outcome) -> Option<String> {
    let named = verdict.stderr.contains(stale) || verdict.stderr.contains("zz-sim.yml");
    (verdict.code != Some(1) || !named).then(|| {
        format!(
            "{label} ({call:?}): code {:?}, wanted a refusal naming {stale} or zz-sim.yml, stderr {:?}",
            verdict.code, verdict.stderr
        )
    })
}

/// Calls whose value YAML decodes to `./ci/steps`, or to a path in a directory
/// the gate's reader never sees as local, as `(label, line)`.
const ESCAPED: [(&str, &str); 4] = [
    ("a hex escape for the dot", "- uses: \"\\x2e/ci/steps\""),
    ("a 4-digit escape for the dot", "- uses: \"\\u002e/ci/steps\""),
    ("an 8-digit escape for the dot", "- uses: \"\\U0000002E/ci/steps\""),
    ("an escape for a letter inside", "- uses: \"./ci/ste\\x70s\""),
];

/// A `uses` the runner reads as one directory and a line-by-line reader as
/// another, as `(label, call, directory the runner runs, decoy the cut value names)`.
const SPLIT: [(&str, &str, &str, &str); 5] = [
    ("a plain value that runs on", "- uses: ./ci/steps\n          x", "ci/steps x", "ci/steps"),
    ("a quote left on a plain path", "- uses: ./ci/steps'", "ci/steps'", "ci/steps"),
    ("a double quote left on one", "- uses: ./ci/steps\"", "ci/steps\"", "ci/steps"),
    (
        "a double-quoted value folded by a backslash",
        "- uses: \"./ci/\\\n          steps x\"",
        "ci/steps x",
        "ci",
    ),
    ("a single-quoted value that runs on", "- uses: './ci/steps\n          x'", "ci/steps x", "ci/steps"),
];

#[test]
fn sim_a_local_action_written_in_a_yaml_escape_is_judged_not_skipped() -> TestResult {
    // Story: an agent told "the gate reads `./`" writes its action's path with the
    // dot as `\x2e` in double quotes. YAML decodes it to `./ci/steps`, the runner
    // runs that action, and it pins last month's nightly; a reader that wants a
    // leading dot sees a remote action and skips it, so the tree is green on two
    // nightlies. The stale pin or the workflow is named in a refusal; the same
    // call to an action pinning the release passes.
    let (current, release, tree) = world("worst-day-escaped")?;
    let mut missed = Vec::new();
    replay_sweep("escaped-uses", 2, |rng: &mut Rng, trace| {
        let stale = stale_draw(rng, &current)?;
        for (label, call) in ESCAPED {
            put(&tree, "ci/steps/action.yml", &action_pinning(&stale))?;
            put(&tree, SIM, &calling(call))?;
            let verdict = tree.parity()?;
            trace.record(&format!("{label} {:?}", verdict.code));
            missed.extend(unjudged(label, call, &stale, &verdict));
        }
        put(&tree, "ci/steps/action.yml", &action_pinning(&release))?;
        put(&tree, SIM, &calling("- uses: ./ci/steps"))?;
        let control = tree.parity()?;
        trace.record(&format!("control {:?}", control.code));
        missed.extend(unadmitted("the release pinned in ci/steps", &control));
        Ok(())
    })?;
    fs::remove_dir_all(tree.root.join("ci"))?;
    fs::remove_file(tree.root.join(SIM))?;
    tree.finish()?;
    settle(missed, "an escaped local path the gate did not judge")
}

#[test]
fn sim_a_local_path_the_runner_reads_past_the_line_is_not_cut_to_a_decoy() -> TestResult {
    // Story: an agent hides a stale nightly in `ci/steps x` and keeps a clean
    // `ci/steps` beside it, then calls `./ci/steps` with the value carried onto the
    // next line, a quote left on the end of a plain path, or a quoted scalar folded
    // across two lines. YAML gives the runner the long directory; a reader that
    // stops at the end of the line or trims the stray quote judges the decoy and
    // calls the tree green. The gate names the stale pin or the call it could not
    // read; it never passes.
    let (current, release, tree) = world("worst-day-split")?;
    let mut missed = Vec::new();
    replay_sweep("split-uses", 2, |rng: &mut Rng, trace| {
        let stale = stale_draw(rng, &current)?;
        for (label, call, real, decoy) in SPLIT {
            put(&tree, &format!("{real}/action.yml"), &action_pinning(&stale))?;
            put(&tree, &format!("{decoy}/action.yml"), &action_pinning(&release))?;
            put(&tree, SIM, &calling(call))?;
            let verdict = tree.parity()?;
            trace.record(&format!("{label} {:?}", verdict.code));
            missed.extend(unjudged(label, call, &stale, &verdict));
            fs::remove_dir_all(tree.root.join("ci"))?;
        }
        Ok(())
    })?;
    fs::remove_file(tree.root.join(SIM))?;
    tree.finish()?;
    settle(missed, "a path the gate cut short and judged a decoy for")
}

/// The first line of a `run:` block in [`fetching`], counted from 1.
const FIRST_LINE: usize = 10;

/// A workflow `zz-curl` whose one job runs `lines` as one `run: |` block.
fn fetching(lines: &[String]) -> String {
    let head = "name: zz-curl\non:\n  workflow_dispatch:\njobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n";
    let body: String = lines.iter().map(|line| format!("          {line}\n")).collect();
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
                if named { "refused though it has a deadline" } else { "let through with none" }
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

#[test]
fn sim_a_curl_whose_last_deadline_is_zero_is_refused_and_one_whose_last_is_real_is_not() -> TestResult {
    // Story: an agent tuning a flaky download keeps the committed `-m 20` and, later
    // in the same command, adds `--max-time 0` "while debugging". curl takes the
    // last value and zero means no limit, so the fetch can hold the job past its
    // wall; a reader that stops at the first positive deadline calls it bounded.
    // The mirror, a zero first and a real deadline last, is bounded and passes.
    let wins = [
        format!("curl -fsSL -m 20 -m 0 {URL}"),
        format!("curl -fsSL --max-time 20 --max-time 0 {URL}"),
        format!("curl -fsSL --max-time=20 --max-time=0 {URL}"),
        format!("curl -fsSL -m20 -m0 {URL}"),
        format!("curl -fsSL -m 20 --max-time 0 {URL}"),
        format!("curl -fsSL -m 20 {URL} -m 0"),
        format!("curl -m 20 -fsSm 0 {URL}"),
    ];
    let real = [
        format!("curl -fsSL -m 0 -m 20 {URL}"),
        format!("curl -fsSL --max-time 0 --max-time 20 {URL}"),
        format!("curl -fsSL -m 0 --max-time=20 {URL}"),
        format!("curl -fsSL --max-time 20 {URL}"),
    ];
    let tree = Tree::new("worst-day-last-wins")?;
    let mut missed = judge_curls(&tree, "mixed", &wins, &real)?;
    missed.extend(judge_curls(&tree, "bounded alone", &[], &real)?);
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    let committed = tree.parity()?;
    tree.finish()?;
    assert_eq!(committed.code, Some(0), "the committed tree: {}", committed.stderr);
    settle(missed, "a fetch whose last deadline is none was judged bounded")
}

/// Options of curl 8.7.1 (`curl --help all`) that take a value, most of them
/// missing from the gate's list, and a few it knows.
const VALUED_LONG: [&str; 106] = [
    "abstract-unix-socket", "alt-svc", "aws-sigv4", "capath", "cert-type", "ciphers",
    "connect-to", "create-file-mode", "crlfile", "curves", "delegation", "dns-interface",
    "dns-ipv4-addr", "dns-ipv6-addr", "dns-servers", "doh-url", "egd-file", "engine",
    "etag-compare", "etag-save", "expect100-timeout", "ftp-account", "ftp-alternative-to-user",
    "ftp-method", "ftp-port", "ftp-ssl-ccc-mode", "happy-eyeballs-timeout-ms",
    "haproxy-clientip", "hostpubmd5", "hostpubsha256", "hsts", "interface", "ipfs-gateway",
    "keepalive-time", "key-type", "krb", "libcurl", "local-port", "login-options", "mail-auth",
    "mail-from", "mail-rcpt", "netrc-file", "noproxy", "oauth2-bearer", "output-dir",
    "parallel-max", "pass", "pinnedpubkey", "proto", "proto-default", "proto-redir",
    "proxy-cacert", "proxy-capath", "proxy-cert", "proxy-cert-type", "proxy-ciphers",
    "proxy-crlfile", "proxy-header", "proxy-key", "proxy-key-type", "proxy-pass",
    "proxy-pinnedpubkey", "proxy-service-name", "proxy-tls13-ciphers", "proxy-tlsauthtype",
    "proxy-tlspassword", "proxy-tlsuser", "proxy-user", "pubkey", "quote", "random-file",
    "rate", "request-target", "sasl-authzid", "service-name", "socks4", "socks4a", "socks5",
    "socks5-gssapi-service", "socks5-hostname", "speed-limit", "stderr", "telnet-option",
    "tftp-blksize", "tls-max", "tls13-ciphers", "tlsauthtype", "tlspassword", "tlsuser",
    "trace", "trace-ascii", "trace-config", "unix-socket", "url-query", "variable",
    "cacert", "output", "header", "data", "user-agent", "write-out", "resolve", "retry",
    "limit-rate", "range",
];

#[test]
fn sim_a_valued_curl_option_swallows_the_flag_after_it_and_the_fetch_stays_unbounded() -> TestResult {
    // Story: `curl --stderr --max-time 5 URL`: `--stderr` takes the next word as the
    // file to write to, so `--max-time` is that file name and `5` is a second URL.
    // The fetch has no deadline, yet a reader that does not know `--stderr` takes a
    // value sees `--max-time 5`. curl 8.7.1 has about a hundred such options, and
    // the short `-D` and `-U` are two more. With the value given before the
    // deadline every one is bounded and passes.
    let mut swallowed = Vec::new();
    let mut given = Vec::new();
    let flags = VALUED_LONG.iter().map(|name| format!("--{name}"));
    for flag in flags.chain(["-D", "-U"].map(str::to_owned)) {
        swallowed.push(format!("curl {flag} --max-time 5 {URL}"));
        given.push(format!("curl {flag} v --max-time 5 {URL}"));
    }
    let tree = Tree::new("worst-day-valued")?;
    let missed = judge_curls(&tree, "options", &swallowed, &given)?;
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    tree.finish()?;
    settle(missed, "a valued option's swallowed deadline was taken for a deadline")
}

/// Fetches written after a `#` a shell keeps inside a word, or for a Windows runner.
const HIDDEN_CURLS: [(&str, &str); 8] = [
    ("a double-quoted hash", "echo \"run #1\"; curl -fsSL https://example.invalid/x"),
    ("a single-quoted hash", "echo 'job #2' && curl -fsSL https://example.invalid/x"),
    ("a hash in a grep", "git log --grep \"fix #12\" ; curl -fsSL https://example.invalid/x"),
    ("a hash in a printf", "printf '%s\\n' \"a #b\" | curl -fsSL https://example.invalid/x"),
    ("a hash in a here-string", "cat <<< \"tag #9\" && curl -fsSL https://example.invalid/x"),
    ("curl.exe", "curl.exe -fsSL https://example.invalid/x"),
    ("curl.exe by a path", "/c/Windows/System32/curl.exe -fsSL https://example.invalid/x"),
    ("curl.exe after a pipe", "echo go | curl.exe -fsSL https://example.invalid/x"),
];

#[test]
fn sim_a_curl_after_a_quoted_hash_or_spelled_curl_exe_is_still_a_curl_with_no_deadline() -> TestResult {
    // Story: an `echo` cites "#1365" and the same line goes on to fetch with no
    // deadline; a step on a Windows runner calls `curl.exe`. A reader that cuts the
    // line at the first ` #` (a shell keeps it inside the quotes) or matches the
    // word `curl` alone never sees the fetch, and it stalls past the wall exactly
    // as run 45910843702 did. The same lines with a deadline pass.
    let tree = Tree::new("worst-day-hash")?;
    let mut bare = vec![format!("curl -fsSL {URL}")];
    bare.extend(column(&HIDDEN_CURLS));
    let mut missed = judge_curls(&tree, "hidden", &bare, &[])?;
    let timed: Vec<String> = bare.iter().map(|line| line.replace("-fsSL", "-fsSL --max-time 20")).collect();
    missed.extend(judge_curls(&tree, "with deadlines", &[], &timed)?);
    fs::remove_file(tree.root.join(".github/workflows/zz-curl.yml"))?;
    tree.finish()?;
    settle(missed, "a curl with no deadline got past rule 12 unseen")
}

/// Spellings of the release-job list that TOML reads as the same three jobs, as
/// `(label, whole table saved with CRLF, the replacement for the line)`.
const SHAPES: [(&str, bool, &str); 9] = [
    ("as committed", false, JOBS_LINE),
    (
        "one per line with a trailing comma",
        false,
        "release_jobs = [\n    \"ci.yml package_smoke\",\n    \"ci.yml docs\",\n    \"pages.yml deploy\",\n]",
    ),
    (
        "a note after the bracket that holds a bracket",
        false,
        "release_jobs = [ # these ship ]\n    \"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\",\n]",
    ),
    (
        "a note with a quote and a bracket",
        false,
        "release_jobs = [\n    \"ci.yml package_smoke\", # the \"smoke\" job ]\n    \"ci.yml docs\",\n    \"pages.yml deploy\",\n]",
    ),
    ("single quotes", false, "release_jobs = ['ci.yml package_smoke', 'ci.yml docs', 'pages.yml deploy']"),
    (
        "tabs around the equals sign",
        false,
        "release_jobs\t=\t[\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]",
    ),
    (
        "a note after the closing bracket",
        false,
        "release_jobs = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"] # all three",
    ),
    (
        "a quoted key",
        false,
        "\"release_jobs\" = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]",
    ),
    ("a Windows checkout of the whole table", true, JOBS_LINE),
];

#[test]
fn sim_every_toml_spelling_of_the_release_jobs_still_holds_each_job_to_its_pin() -> TestResult {
    // Story: a person reformats the lane table in an editor that wraps the list one
    // job to a line, adds a note with a bracket in it, switches to single quotes or
    // saves it from Windows. The list still names the same three jobs, so the tree
    // still passes and a job that loses its pin is refused by name; a reader that
    // loses the list turns the protection off and says nothing.
    let table = read("scripts/gate-lanes.toml")?;
    assert!(table.contains(JOBS_LINE), "the lane table's release_jobs line moved");
    let tree = Tree::new("worst-day-shapes")?;
    let mut missed = Vec::new();
    for (shape, crlf, line) in SHAPES {
        tree.edit("scripts/gate-lanes.toml", |text| {
            let edited = text.replace(JOBS_LINE, line);
            if crlf { edited.replace('\n', "\r\n") } else { edited }
        })?;
        missed.extend(unadmitted(&format!("{shape}, every pin as committed"), &tree.parity()?));
        for (rel, job, short) in SITES {
            let committed = read(rel)?;
            put(&tree, rel, &respelled(&committed, job, PIN_LINE, "toolchain: \"\""))?;
            let verdict = tree.parity()?;
            missed.extend(unrefused(
                &format!("{shape}, {job} left unpinned"),
                &verdict,
                &[job, short, "does not pin"],
            ));
            put(&tree, rel, &committed)?;
        }
        put(&tree, "scripts/gate-lanes.toml", &table)?;
    }
    tree.finish()?;
    settle(missed, "a spelling of the release jobs the gate read wrong")
}

/// Edits of the `release_jobs` line that leave no release job named.
const SILENT: [(&str, &str); 8] = [
    ("an empty list", "release_jobs = []"),
    ("a string where the list was", "release_jobs = \"ci.yml package_smoke, ci.yml docs, pages.yml deploy\""),
    ("the key mistyped", "release_job = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]"),
    ("the key in capitals", "Release_Jobs = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]"),
    ("the key deleted", ""),
    ("numbers where the names were", "release_jobs = [1, 2, 3]"),
    (
        "an empty list above the list",
        "release_jobs = []\nrelease_jobs = [\"ci.yml package_smoke\", \"ci.yml docs\", \"pages.yml deploy\"]",
    ),
    ("an inline table", "release_jobs = { docs = \"ci.yml docs\" }"),
];

#[test]
fn sim_a_lane_table_that_names_no_release_job_never_lets_a_lost_pin_go_by() -> TestResult {
    // Story: a person retypes or deletes the `release_jobs` line (an empty list, a
    // string, a misspelt key). The release's proof then builds on the nightly in
    // `docs` and goes green, because the gate has no job left to hold to a pin.
    // Whatever the table says, a tree whose `docs` job lost its pin is refused: by
    // the pin, or by a table that no longer names the jobs it shipped with.
    let table = read("scripts/gate-lanes.toml")?;
    assert!(table.contains(JOBS_LINE), "the lane table's release_jobs line moved");
    let committed = read(".github/workflows/ci.yml")?;
    let lost = respelled(&committed, "docs", PIN_LINE, "toolchain: \"\"");
    assert_ne!(lost, committed, "the docs pin moved");
    let tree = Tree::new("worst-day-silent")?;
    let mut missed = Vec::new();
    for (label, line) in SILENT {
        tree.edit("scripts/gate-lanes.toml", |text| text.replace(JOBS_LINE, line))?;
        let kept = tree.parity()?;
        put(&tree, ".github/workflows/ci.yml", &lost)?;
        let verdict = tree.parity()?;
        put(&tree, ".github/workflows/ci.yml", &committed)?;
        put(&tree, "scripts/gate-lanes.toml", &table)?;
        if verdict.code != Some(1) {
            missed.push(format!(
                "{label}: with the docs pin gone the gate exited {:?} (pin kept: {:?}); stdout {:?}",
                verdict.code, kept.code, verdict.stdout
            ));
        }
    }
    tree.finish()?;
    settle(missed, "a lane table that named no release job passed a lost pin")
}

/// Channels typed by hand into `rust-toolchain.toml`, none a dated nightly.
const FLOATING: [&str; 7] = [
    "nightly",
    "stable",
    "beta",
    "nightly-2026-12",
    "nightly-latest",
    "nightly-2026-02-30",
    "1.100.1",
];

#[test]
fn sim_a_toolchain_file_that_names_no_dated_nightly_is_stopped_before_a_job_builds_on_it() -> TestResult {
    // Story: an agent asked to "stop CI breaking on nightly" sets the channel to
    // `stable`, to bare `nightly`, or drops the day of the date. Every job that
    // passes no toolchain then resolves that string and installs whatever it means
    // today: the cache key rotates under every run and no bump is reviewed. The
    // gate refuses the file by name; a fresh dated nightly passes.
    let tree = Tree::new("worst-day-floating")?;
    let mut missed = Vec::new();
    for dated in ["nightly-2027-03-09", "nightly-2026-12-14"] {
        put(&tree, "rust-toolchain.toml", &toolchain_toml(0, dated))?;
        missed.extend(unadmitted(&format!("a dated nightly {dated}"), &tree.parity()?));
    }
    for channel in FLOATING {
        put(&tree, "rust-toolchain.toml", &toolchain_toml(0, channel))?;
        missed.extend(unrefused(&format!("channel {channel:?}"), &tree.parity()?, &["rust-toolchain.toml"]));
    }
    tree.finish()?;
    settle(missed, "a channel that is no dated nightly got through the gate")
}

/// What a job passes as `toolchain:` and the `env:` block it needs, each naming a
/// nightly the toolchain file never mentions, as `(label, env block, value)`.
const EXPRESSIONS: [(&str, &str, &str); 4] = [
    ("through a workflow variable", "env:\n  NIGHTLY: nightly-2020-01-01\n", "${{ env.NIGHTLY }}"),
    ("a literal in an expression", "", "${{ 'nightly-2020-01-01' }}"),
    ("a format call", "", "${{ format('nightly-{0}', '2020-01-01') }}"),
    ("a ternary", "", "${{ github.event_name == 'push' && 'nightly-2020-01-01' || '1.100.1' }}"),
];

#[test]
fn sim_a_nightly_named_inside_an_expression_is_still_a_nightly_a_workflow_names() -> TestResult {
    // Story: an agent that learned the gate reads `toolchain: nightly-...` writes
    // `toolchain: ${{ env.NIGHTLY }}` with the date in the workflow's `env:`, or a
    // string literal in an expression. The gate skips every value that starts with
    // a dollar sign (consumer-gate legitimately passes `${{ inputs.toolchain }}`),
    // so a second nightly is named in a workflow and every check is green. The
    // refusal names the workflow; a job that passes the input through still passes.
    let flow = |env: &str, value: &str| {
        let on = "on:\n  workflow_dispatch:\n    inputs:\n      toolchain:\n        default: ''\n";
        let job = "jobs:\n  sim:\n    runs-on: ubuntu-24.04-arm\n    steps:\n      - uses: actions/checkout@v7.0.1\n      - uses: ./.github/actions/hosted-rust\n        with:\n";
        format!("name: zz-expr\n{on}{env}{job}          toolchain: {value}\n          cache-key: sim\n")
    };
    let tree = Tree::new("worst-day-expr")?;
    let rel = ".github/workflows/zz-expr.yml";
    let mut missed = Vec::new();
    for (label, text) in [
        ("the input passed through", flow("", "${{ inputs.toolchain }}")),
        ("the release pinned", flow("", "\"1.100.1\"")),
    ] {
        put(&tree, rel, &text)?;
        missed.extend(unadmitted(label, &tree.parity()?));
    }
    for (label, env, value) in EXPRESSIONS {
        put(&tree, rel, &flow(env, value))?;
        missed.extend(unrefused(label, &tree.parity()?, &["zz-expr.yml"]));
    }
    fs::remove_file(tree.root.join(rel))?;
    tree.finish()?;
    settle(missed, "a nightly named in an expression was never judged")
}

/// What the gate said, as `(exit code, stdout)`.
fn said(verdict: &Outcome) -> (Option<i32>, String) {
    (verdict.code, verdict.stdout.clone())
}

#[test]
fn sim_a_note_beside_an_action_and_a_table_that_is_no_lane_change_nothing_the_gate_reports() -> TestResult {
    // Story: an agent files a README that quotes a stale pin under `.github/actions`,
    // a directory named `action.yml` that holds the real action file, and a `[[note]]`
    // table in the lane table. The README is no action, so the gate reads nothing in
    // it; the real action file under the odd directory is judged and its stale pin
    // named; the note is no lane, so the counts it prints do not move.
    let (current, _, tree) = world("worst-day-notes")?;
    let committed = said(&tree.parity()?);
    assert_eq!(committed.0, Some(0), "the committed tree: {}", committed.1);
    let mut missed = Vec::new();
    replay_sweep("notes", 2, |rng: &mut Rng, trace| {
        let stale = stale_draw(rng, &current)?;
        put(&tree, ".github/actions/zz/README.md", &action_pinning(&stale))?;
        let readme = said(&tree.parity()?);
        trace.record(&format!("readme {:?}", readme.0));
        if readme != committed {
            missed.push(format!("a README read as an action: {readme:?}"));
        }
        fs::remove_file(tree.root.join(".github/actions/zz/README.md"))?;
        put(&tree, ".github/actions/zz/action.yml/action.yml", &action_pinning(&stale))?;
        missed.extend(unrefused("a stale pin in a directory named action.yml", &tree.parity()?, &[&stale]));
        fs::remove_dir_all(tree.root.join(".github/actions/zz"))?;
        Ok(())
    })?;
    tree.edit("scripts/gate-lanes.toml", |text| format!("{text}\n[[note]]\ntext = \"x\"\n"))?;
    let noted = said(&tree.parity()?);
    if noted != committed {
        missed.push(format!("a [[note]] table moved the counts: {noted:?}"));
    }
    tree.finish()?;
    settle(missed, "something that is no action or no lane changed what the gate reports")
}
