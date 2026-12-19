//! The gate's binary over the keys of a step or job that stop a gate check from running or from
//! failing the run, and over the one fetch the gate says must have a deadline.
//!
//! Source: rule 7 of `check-gate-parity` promises no `ci.yml` gate step is skipped or forgiven
//! (INV-CI-NEUTER-1: `if: false`, `continue-on-error`), and rule 12 promises every `curl` a
//! workflow runs is the one bounded spelling, whose `--max-time` is 1 to 300 s. The gate reads
//! those keys as text, so an author who spells a constant as an expression, or a deadline as
//! zero, is the reader's worst day. Each journey is the committed repository with one line
//! edited, judged by the binary a person runs; a refusal must exit 1, print nothing on stdout
//! and name what it refused.

use crate::merge_box::{
    Said, Tree, judge, none_missed, passed, refused_naming, text_of, tree, with,
};
use crate::replay::{Failure, refuse};
use crate::sim_dependabot_merge::swapped;
use crate::workflow_text::Verdict;

/// The CI workflow.
const CI: &str = ".github/workflows/ci.yml";

/// The formatting step's `run:` as the committed workflow spells it.
const FMT_STEP: &str = "        run: cargo fmt --all -- --check && cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check\n";

/// The head of the job that holds the formatting step.
const GATE_JOB: &str = "    name: Gate checks\n    runs-on: ubuntu-24.04-arm\n";

/// The artifact listing fetch, which carries its deadline as committed.
const FETCH: &str =
    "curl -q --globoff --max-time 20 --fail --silent --show-error --retry 3 --retry-max-time 90";

/// The committed tree, which must pass, and the text of `ci.yml`.
fn ground() -> Result<(Tree, String), Failure> {
    let files = tree()?;
    if !passed(&judge(&files, "keys-ground")?) {
        return refuse("the committed tree must pass, or every refusal below is not the edit's");
    }
    let text = text_of(&files, CI)?;
    Ok((files, text))
}

/// Judge each `(story, edited ci.yml)` and keep the stories whose verdict is not what `refused`
/// asks: a refusal naming `needle`, or a clean pass.
fn verdicts(
    files: &Tree,
    cases: Vec<(String, String)>,
    refused: bool,
    needle: &str,
) -> Result<Vec<String>, Failure> {
    let mut missed = Vec::new();
    for (story, edited) in cases {
        let said: Said = judge(&with(files, CI, &edited), "keys")?;
        let right = if refused {
            refused_naming(&said, needle)
        } else {
            passed(&said)
        };
        if !right {
            missed.push(format!(
                "{story}: exit {:?}, stdout {:?}, stderr {:?}",
                said.code, said.stdout, said.stderr
            ));
        }
    }
    Ok(missed)
}

/// `ci.yml` with `key` added to the formatting step before its `run:`.
fn step_key(text: &str, key: &str) -> Result<String, Failure> {
    swapped(text, FMT_STEP, &format!("        {key}\n{FMT_STEP}"))
}

/// `ci.yml` with `key` added to the gate job.
fn job_key(text: &str, key: &str) -> Result<String, Failure> {
    swapped(text, GATE_JOB, &format!("{GATE_JOB}    {key}\n"))
}

/// Edit `text` once per `(story, key)` with `edit`.
fn edits(
    text: &str,
    keys: &[(&str, &str)],
    edit: fn(&str, &str) -> Result<String, Failure>,
) -> Result<Vec<(String, String)>, Failure> {
    let mut cases = Vec::new();
    for &(story, key) in keys {
        cases.push((story.to_owned(), edit(text, key)?));
    }
    Ok(cases)
}

/// Guards that no run satisfies.
const NEVER: &[(&str, &str)] = &[
    ("a negated true", "if: ${{ !true }}"),
    ("a comparison of two constants", "if: 1 == 2"),
    ("two strings that differ", "if: ${{ 'a' == 'b' }}"),
    ("an empty string", "if: ${{ '' }}"),
    ("null", "if: ${{ null }}"),
    ("success and false", "if: success() && false"),
    ("a quoted false", "if: \"false\""),
    (
        "a self-comparison and false",
        "if: github.ref == github.ref && false",
    ),
];

/// Guards that most runs satisfy.
const OFTEN: &[(&str, &str)] = &[
    ("the default", "if: success()"),
    (
        "an event that is not a schedule",
        "if: github.event_name != 'schedule'",
    ),
];

#[test]
fn sim_a_step_guard_that_is_never_true_does_not_pass_as_a_gate() -> Verdict {
    // An agent turns a failing check off without writing `if: false`: it writes a constant as an
    // expression, a comparison of two literals, or an empty string. The step never runs, so the
    // lane is not enforced; each spelling is refused, naming the step. Guards that real runs
    // satisfy still pass.
    let (files, text) = ground()?;
    let total = NEVER.len().saturating_add(OFTEN.len());
    let mut missed = verdicts(
        &files,
        edits(&text, NEVER, step_key)?,
        true,
        "Check formatting",
    )?;
    missed.extend(verdicts(&files, edits(&text, OFTEN, step_key)?, false, "")?);
    none_missed(&missed, total, "step guards were judged the wrong way")
}

#[test]
fn sim_a_job_guard_that_is_never_true_does_not_pass_as_a_gate() -> Verdict {
    // The same constant spelled on the job that holds the gate steps: the job never runs, so no
    // gate step in it does, and the run is green.
    let (files, text) = ground()?;
    let total = NEVER.len().saturating_add(OFTEN.len());
    let mut missed = verdicts(&files, edits(&text, NEVER, job_key)?, true, "Gate checks")?;
    missed.extend(verdicts(&files, edits(&text, OFTEN, job_key)?, false, "")?);
    none_missed(&missed, total, "job guards were judged the wrong way")
}

/// Values of `continue-on-error` that GitHub reads as true.
const FORGIVING: &[(&str, &str)] = &[
    (
        "a comparison of two constants",
        "continue-on-error: ${{ 1 == 1 }}",
    ),
    ("a negated false", "continue-on-error: ${{ !false }}"),
    ("two equal strings", "continue-on-error: ${{ 'a' == 'a' }}"),
    (
        "a true or a false",
        "continue-on-error: ${{ true || false }}",
    ),
    ("true and true", "continue-on-error: ${{ true && true }}"),
];

/// Values of `continue-on-error` that GitHub reads as false.
const STRICT: &[(&str, &str)] = &[
    ("a plain false", "continue-on-error: false"),
    ("a false expression", "continue-on-error: ${{ false }}"),
];

#[test]
fn sim_a_continue_on_error_spelled_as_an_expression_does_not_forgive_a_gate_step() -> Verdict {
    // `continue-on-error: ${{ 1 == 1 }}` is true to GitHub and unreadable to a reader that looks
    // for the word `true`: the gate step fails and the job reports green. Each spelling is
    // refused on the step and on the job; `false` spellings still pass.
    let (files, text) = ground()?;
    let total = FORGIVING
        .len()
        .saturating_mul(2)
        .saturating_add(STRICT.len().saturating_mul(2));
    let mut missed = verdicts(
        &files,
        edits(&text, FORGIVING, step_key)?,
        true,
        "Check formatting",
    )?;
    missed.extend(verdicts(
        &files,
        edits(&text, FORGIVING, job_key)?,
        true,
        "Gate checks",
    )?);
    missed.extend(verdicts(
        &files,
        edits(&text, STRICT, step_key)?,
        false,
        "",
    )?);
    missed.extend(verdicts(&files, edits(&text, STRICT, job_key)?, false, "")?);
    none_missed(
        &missed,
        total,
        "continue-on-error spellings were judged the wrong way",
    )
}

/// The artifact fetch edited to each curl a person or an agent could write with no deadline,
/// or with one in another spelling than the bounded one.
const UNBOUNDED: &[(&str, &str)] = &[
    ("the deadline deleted", "curl -fsS --retry 3"),
    ("an absolute path to curl", "/usr/bin/curl -fsS --retry 3"),
    (
        "a zero deadline, which curl reads as none",
        "curl -q --globoff --max-time 0 --fail --silent --show-error --retry 3 --retry-max-time 90",
    ),
    (
        "a deadline past five minutes",
        "curl -q --globoff --max-time 301 --fail --silent --show-error --retry 3 --retry-max-time 90",
    ),
    (
        "a retry with no retry deadline",
        "curl -q --globoff --max-time 20 --fail --silent --show-error --retry 3",
    ),
    (
        "the bounded spelling with a valued option that swallows a word",
        "curl -q --globoff --max-time 20 --fail --silent --show-error --stderr --retry 3 --retry-max-time 90",
    ),
    (
        "the bounded spelling reading a config file",
        "curl -q --globoff --max-time 20 --fail --silent --show-error -K \"/tmp/c\" --retry 3 --retry-max-time 90",
    ),
    ("a zero short deadline", "curl -fsS -m 0 --retry 3"),
    (
        "a zero deadline with an equals sign",
        "curl -fsS --max-time=0 --retry 3",
    ),
    (
        "a header whose text is the flag",
        "curl -fsS -H \"X-Hint: --max-time\" --retry 3",
    ),
    (
        "a data value that is the flag",
        "curl -fsS -d \"--max-time\" --retry 3",
    ),
    ("curl behind `command`", "command curl -fsS --retry 3"),
    ("curl behind `sudo`", "sudo curl -fsS --retry 3"),
    ("a real deadline, short flag", "curl -fsS -m 20 --retry 3"),
    (
        "a real deadline, equals sign",
        "curl -fsS --max-time=20 --retry 3",
    ),
    ("a real deadline, glued", "curl -fsS -m20 --retry 3"),
    ("a real deadline in a cluster", "curl -fsSm 20 --retry 3"),
    (
        "the swallow review found",
        "curl -fsSL --mail-rcpt-allowfails -e -m20 --retry 3",
    ),
];

/// The bounded spelling, with and without its optional parts.
const BOUNDED: &[(&str, &str)] = &[
    ("the committed fetch", FETCH),
    (
        "the longest deadlines",
        "curl -q --globoff --max-time 300 --fail --silent --show-error --retry 5 --retry-all-errors --retry-max-time 300",
    ),
    (
        "the shortest deadline and no retry",
        "curl -q --globoff --max-time 1 --fail --silent --show-error",
    ),
    (
        "a retry on every error, following redirects",
        "curl -q --globoff --max-time 20 --fail --silent --show-error --retry 1 --retry-all-errors --retry-max-time 1 --location",
    ),
];

/// `ci.yml` with the artifact fetch's `curl` words replaced by `fetch`.
fn fetching(text: &str, fetch: &str) -> Result<String, Failure> {
    swapped(text, FETCH, fetch)
}

#[test]
fn sim_a_curl_with_no_real_deadline_is_refused_naming_the_line() -> Verdict {
    // The fetch that hung 120 s on run 45910843702 gets "a deadline" its way: deleted, spelled
    // with an absolute path, set to zero (which curl reads as no limit), or hidden inside a
    // header whose text is the flag. None of those stops a stalled server, and a real deadline
    // in another spelling is refused too, so one reading holds; each names the line.
    let (files, text) = ground()?;
    let mut cases = Vec::new();
    for &(story, fetch) in UNBOUNDED {
        cases.push((story.to_owned(), fetching(&text, fetch)?));
    }
    let total = cases.len();
    let mut missed = Vec::new();
    for (story, edited) in cases {
        let said = judge(&with(&files, CI, &edited), "keys-curl")?;
        if !(refused_naming(&said, "outside the one bounded spelling")
            && said.stderr.contains("ci.yml:"))
        {
            missed.push(format!(
                "{story}: exit {:?}, stdout {:?}, stderr {:?}",
                said.code, said.stdout, said.stderr
            ));
        }
    }
    none_missed(&missed, total, "unbounded fetches got past rule 12")
}

#[test]
fn sim_a_curl_with_a_deadline_curl_reads_is_not_refused() -> Verdict {
    // The gate must not teach agents to dodge it: the bounded spelling passes with each of its
    // optional parts and at each end of its deadline range.
    let (files, text) = ground()?;
    let mut cases = Vec::new();
    for &(story, fetch) in BOUNDED {
        cases.push((story.to_owned(), fetching(&text, fetch)?));
    }
    let total = cases.len();
    let missed = verdicts(&files, cases, false, "")?;
    none_missed(&missed, total, "bounded fetches were refused")
}
