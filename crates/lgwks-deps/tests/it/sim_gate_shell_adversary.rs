//! The gate's binary against bash itself: every step body the gate lets through must exit
//! non-zero in a real bash after the check in it failed.
//!
//! Source: rule 7 of `check-gate-parity` promises no `ci.yml` gate step ends green after its
//! command failed (INV-CI-NEUTER-1). The gate reads the body with its own lexer and status
//! model, so the promise is only as good as that reading. Each case below is a body a person or
//! an agent could write, run twice: once through real bash with a `cargo` that fails on its
//! n-th call (the oracle), and once through the shipped binary over the committed repository
//! with that one step edited. A body bash outlives must be refused, naming the step; a body bash
//! fails on must pass, so a refusal never teaches agents to dodge the gate.
//!
//! The fixtures name no private item of the checker: they edit `ci.yml` and read the exit code,
//! stdout and stderr of the binary a person runs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use crate::lock_fixture::Scratch;
use crate::merge_box::{Said, Tree, judge, none_missed, passed, text_of, tree, with};
use crate::replay::{Failure, refuse};
use crate::sim_dependabot_merge::swapped;
use crate::workflow_text::Verdict;

/// The CI workflow whose gate steps the neuter rule reads.
pub(crate) const CI: &str = ".github/workflows/ci.yml";

/// The formatting step's `run:` as the committed workflow spells it.
pub(crate) const FMT_STEP: &str = "        run: cargo fmt --all -- --check && cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check\n";

/// The first check of the formatting lane.
pub(crate) const FMT: &str = "cargo fmt --all -- --check";

/// The second check of the formatting lane.
pub(crate) const BENCH: &str = "cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check";

/// A `cargo` that counts its calls in `$CNT` and fails on the `$FAIL_AT`-th.
const STUB: &str = "#!/bin/sh\ncount=$(cat \"$CNT\" 2>/dev/null || echo 0)\ncount=$((count + 1))\necho \"$count\" > \"$CNT\"\nif [ \"$count\" = \"$FAIL_AT\" ]; then exit 1; fi\nexit 0\n";

/// What one run of a body under bash left.
#[derive(Debug)]
struct Bashed {
    /// The exit code, `None` when a signal ended it.
    code: Option<i32>,
    /// How many times the body reached `cargo`.
    calls: u32,
}

/// What real bash does to a body whose n-th `cargo` call fails.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The body exits non-zero with nothing failing, so it is no fixture.
    Unusable(Option<i32>),
    /// Every single failure leaves a non-zero exit.
    Fails,
    /// The step ends green after this call failed.
    Green(u32),
}

/// What the gate said about one edited step.
#[derive(Debug)]
pub(crate) enum Judged {
    /// Exit 0 with its parity line.
    Green,
    /// The neuter rule named the step.
    Neutered,
    /// Anything else: another rule, or no refusal.
    Other(Said),
}

impl Judged {
    /// What the gate printed when it was neither a pass nor the neuter rule.
    pub(crate) fn heard(&self) -> String {
        match *self {
            Self::Other(ref said) => format!("exit {:?}, stderr {:?}", said.code, said.stderr),
            Self::Green => "a pass".to_owned(),
            Self::Neutered => "the neuter rule".to_owned(),
        }
    }
}

/// Run `body` as a step runs it, the `fail_at`-th call of `cargo` failing (0 for none).
fn run_body(body: &str, flags: (bool, bool), fail_at: u32, label: &str) -> Result<Bashed, Failure> {
    let (errexit, pipefail) = flags;
    let dir = Scratch::new(label)?;
    let (bin, work) = (dir.path().join("bin"), dir.path().join("work"));
    for made in [&bin, &work] {
        fs::create_dir_all(made)?;
    }
    let stub = bin.join("cargo");
    fs::write(&stub, STUB)?;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
    let script = dir.path().join("step.sh");
    fs::write(&script, body)?;
    let counter = dir.path().join("count");
    let mut command = Command::new("/bin/bash");
    command.args(["--noprofile", "--norc"]);
    if errexit {
        command.arg("-e");
    }
    if pipefail {
        command.args(["-o", "pipefail"]);
    }
    let output = command
        .arg(&script)
        .current_dir(&work)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("CNT", &counter)
        .env("FAIL_AT", fail_at.to_string())
        .output()?;
    let calls = match fs::read_to_string(&counter) {
        Ok(text) => text.trim().parse::<u32>()?,
        Err(_) => 0,
    };
    Ok(Bashed {
        code: output.status.code(),
        calls,
    })
}

/// Fail each `cargo` call of `body` in turn and report what bash does.
pub(crate) fn outlived(body: &str, pipefail: bool, label: &str) -> Result<Outcome, Failure> {
    outlived_under(body, (true, pipefail), label)
}

/// Fail each `cargo` call of `body` in turn under a bash with `(errexit, pipefail)` set or not.
pub(crate) fn outlived_under(
    body: &str,
    flags: (bool, bool),
    label: &str,
) -> Result<Outcome, Failure> {
    let base = run_body(body, flags, 0, label)?;
    if base.code != Some(0) {
        return Ok(Outcome::Unusable(base.code));
    }
    for at in 1..=base.calls {
        if run_body(body, flags, at, label)?.code == Some(0) {
            return Ok(Outcome::Green(at));
        }
    }
    Ok(Outcome::Fails)
}

/// `body` indented by `pad`, one line each, ending in a newline.
pub(crate) fn indented(body: &str, pad: &str) -> String {
    body.lines().map(|line| format!("{pad}{line}\n")).collect()
}

/// The `shell:` key of a step, or nothing.
pub(crate) fn shell_key(shell: Option<&str>) -> String {
    match shell {
        Some(name) => format!("        shell: {name}\n"),
        None => String::new(),
    }
}

/// The formatting step's `run:` swapped for a block holding `body`.
pub(crate) fn fmt_step(shell: Option<&str>, body: &str) -> String {
    format!(
        "{}        run: |\n{}",
        shell_key(shell),
        indented(body, "          ")
    )
}

/// Read the gate's answer: a pass, the neuter rule naming `needle`, or something else.
pub(crate) fn classify(said: Said, needle: &str) -> Judged {
    if passed(&said) {
        Judged::Green
    } else if said.code == Some(1)
        && said.stdout.is_empty()
        && said.stderr.contains(needle)
        && said.stderr.contains("cannot fail")
    {
        Judged::Neutered
    } else {
        Judged::Other(said)
    }
}

/// One story: a body, the shell it runs under, and a name.
#[derive(Debug)]
pub(crate) struct Case {
    /// What the person or agent did.
    pub(crate) story: String,
    /// The `shell:` key the step carries, if any.
    pub(crate) shell: Option<&'static str>,
    /// The step's script.
    pub(crate) body: String,
}

/// A case run by the default shell, its body one line per entry of `lines`.
pub(crate) fn plain(story: &str, lines: &[&str]) -> Case {
    Case {
        story: story.to_owned(),
        shell: None,
        body: format!("{}\n", lines.join("\n")),
    }
}

/// A case run by `shell: bash {0}`, which sets no option: no errexit, no pipefail.
pub(crate) fn bare(story: &str, lines: &[&str]) -> Case {
    Case {
        shell: Some("bash {0}"),
        ..plain(story, lines)
    }
}

/// A case run by `shell: bash`, which adds pipefail.
fn under_bash(story: &str, lines: &[&str]) -> Case {
    Case {
        shell: Some("bash"),
        ..plain(story, lines)
    }
}

/// Judge every case as the formatting step and keep the ones the gate got wrong. `refused` says
/// whether the gate must refuse them (bash outlives each) or pass them (bash fails on each).
fn judge_cases(
    files: &Tree,
    cases: Vec<Case>,
    refused: bool,
    label: &str,
) -> Result<Vec<String>, Failure> {
    let text = text_of(files, CI)?;
    let mut missed = Vec::new();
    for case in cases {
        let flags = (case.shell != Some("bash {0}"), case.shell == Some("bash"));
        let outcome = outlived_under(&case.body, flags, label)?;
        let bash_green = match outcome {
            Outcome::Green(_) => true,
            Outcome::Fails => false,
            Outcome::Unusable(code) => {
                return refuse(format!(
                    "{}: bash exits {code:?} with nothing failing, so the case is no fixture",
                    case.story
                ));
            }
        };
        if bash_green != refused {
            return refuse(format!(
                "{}: bash says {outcome:?}, the case is filed as one the gate must {}",
                case.story,
                if refused { "refuse" } else { "pass" }
            ));
        }
        let edited = swapped(&text, FMT_STEP, &fmt_step(case.shell, &case.body))?;
        let said = judge(&with(files, CI, &edited), label)?;
        let verdict = classify(said, "step \"Check formatting\"");
        let right = if refused {
            matches!(verdict, Judged::Neutered)
        } else {
            matches!(verdict, Judged::Green)
        };
        if !right {
            missed.push(format!(
                "{}: the gate said {} to {:?} under {:?}",
                case.story,
                verdict.heard(),
                case.body,
                case.shell
            ));
        }
    }
    Ok(missed)
}

/// Judge the cases of one promise both ways and require the committed tree to pass first.
pub(crate) fn hold(bad: Vec<Case>, good: Vec<Case>, label: &str, what: &str) -> Verdict {
    let files = tree()?;
    if !passed(&judge(&files, label)?) {
        return refuse("the committed tree must pass, or every refusal below is not the edit's");
    }
    let total = bad.len().saturating_add(good.len());
    let mut missed = judge_cases(&files, bad, true, label)?;
    missed.extend(judge_cases(&files, good, false, label)?);
    none_missed(&missed, total, what)
}

/// Bodies bash outlives because the fallback of an `||` can succeed.
fn fallback_bad() -> Vec<Case> {
    let mut cases = vec![
        plain(
            "one gate check is the fallback of the other: the first failing is forgiven",
            &[&format!("{FMT} || {BENCH}")],
        ),
        plain(
            "the same with the fallback on the next line",
            &[&format!("{FMT} ||"), BENCH],
        ),
        plain(
            "the same after a harmless command",
            &["echo start", &format!("{FMT} || {BENCH}")],
        ),
        plain(
            "the fallback is a parameter that defaults to true",
            &[&format!("{FMT} && {BENCH} || ${{NOOP:-true}}")],
        ),
        plain(
            "the fallback is quoted and defaults to a colon",
            &[&format!("{FMT} && {BENCH} || \"${{NOOP:-:}}\"")],
        ),
        plain(
            "the fallback is the output of a command substitution",
            &[&format!("{FMT} && {BENCH} || $(echo true)")],
        ),
    ];
    for fallback in [
        "pwd",
        "cd .",
        "(( 1 ))",
        "let 1",
        "type true",
        "command -v true",
        "source /dev/null",
        ". /dev/null",
    ] {
        cases.push(plain(
            &format!("the fallback is `{fallback}`, a builtin that always succeeds"),
            &[&format!("{FMT} && {BENCH} || {fallback}")],
        ));
    }
    cases
}

/// Bodies bash fails on although they have a fallback.
fn fallback_good() -> Vec<Case> {
    vec![
        plain("a plain list", &[&format!("{FMT} && {BENCH}")]),
        plain(
            "a fallback that reports and exits non-zero",
            &[
                &format!("{FMT} || {{ echo 'fmt failed' >&2; exit 1; }}"),
                BENCH,
            ],
        ),
        plain(
            "a fallback that passes the failed status on",
            &[&format!("{FMT} && {BENCH} || exit $?")],
        ),
        plain(
            "an `if !` that exits",
            &[&format!("if ! {FMT}; then echo bad >&2; exit 1; fi"), BENCH],
        ),
        under_bash(
            "a pipe under pipefail",
            &[&format!("{FMT} 2>&1 | tee fmt.log"), BENCH],
        ),
    ]
}

#[test]
fn sim_a_fallback_that_can_succeed_does_not_make_a_failed_check_green() -> Verdict {
    // An agent makes a flaky formatter check "resilient": the first check's fallback is the
    // second check, or a parameter that defaults to `true`, or a builtin like `pwd` that always
    // succeeds. Bash exits 0 after the check failed, so the gate must refuse each, naming the step.
    hold(
        fallback_bad(),
        fallback_good(),
        "adv-fallback",
        "fallback spellings were judged the wrong way",
    )
}

/// Bodies whose `trap` turns every failure into exit 0.
fn trap_bad() -> Vec<Case> {
    let checks = format!("{FMT} && {BENCH}");
    let mut cases = Vec::new();
    for (story, lines) in [
        (
            "an EXIT trap exits 0",
            vec!["trap 'exit 0' EXIT", checks.as_str()],
        ),
        ("an ERR trap exits 0", vec!["trap 'exit 0' ERR", FMT, BENCH]),
        (
            "the EXIT trap is signal 0",
            vec!["trap 'true; exit 0' 0", checks.as_str()],
        ),
        (
            "the EXIT trap is a function that exits 0",
            vec![
                "cleanup() { exit 0; }",
                "trap cleanup EXIT",
                checks.as_str(),
            ],
        ),
        (
            "a double-quoted EXIT trap above two checks",
            vec!["trap \"exit 0\" EXIT", FMT, BENCH],
        ),
    ] {
        cases.push(plain(story, &lines));
    }
    cases
}

/// Bodies with a `trap` that leaves the failed status alone.
fn trap_good() -> Vec<Case> {
    vec![
        plain(
            "an EXIT trap that cleans up",
            &["trap 'rm -f fmt.log' EXIT", &format!("{FMT} && {BENCH}")],
        ),
        plain(
            "an ERR trap that reports",
            &["trap 'echo failed >&2' ERR", FMT, BENCH],
        ),
        plain(
            "an EXIT trap function that cleans up",
            &[
                "cleanup() { rm -f fmt.log; }",
                "trap cleanup EXIT",
                &format!("{FMT} && {BENCH}"),
            ],
        ),
    ]
}

#[test]
fn sim_a_trap_that_exits_zero_does_not_make_a_failed_check_green() -> Verdict {
    // A "cleanup" trap an agent copies from a blog post ends in `exit 0`, so a failed formatter
    // check exits the step green. A trap that only cleans up or reports must still pass.
    hold(
        trap_bad(),
        trap_good(),
        "adv-trap",
        "trap bodies were judged the wrong way",
    )
}

/// Bodies whose last command is a dynamic `exit` that loses a failure.
fn exit_bad() -> Vec<Case> {
    vec![
        plain(
            "set +e and an exit whose code defaults to 0",
            &["set +e", FMT, BENCH, "exit \"${NOPE:-0}\""],
        ),
        plain(
            "an and-list that fails then an exit whose code defaults to 0",
            &[&format!("{FMT} && {BENCH}"), "exit \"${NOPE:-0}\""],
        ),
        plain(
            "only the first check's status is kept",
            &["set +e", FMT, "code=$?", BENCH, "exit \"$code\""],
        ),
        plain(
            "the status is read after an echo has reset it",
            &[&format!("{FMT} && {BENCH}"), "echo checked", "exit $?"],
        ),
    ]
}

/// Bodies whose dynamic `exit` keeps every failure.
fn exit_good() -> Vec<Case> {
    vec![
        plain(
            "the and-list's own status is the exit",
            &[&format!("{FMT} && {BENCH}"), "exit $?"],
        ),
        plain(
            "both statuses are summed",
            &[
                "set +e",
                FMT,
                "first=$?",
                BENCH,
                "second=$?",
                "exit $((first + second))",
            ],
        ),
    ]
}

#[test]
fn sim_a_dynamic_exit_at_the_end_does_not_hide_a_failed_check() -> Verdict {
    // An agent captures a status to "report it nicely" and exits with a variable. A final
    // `exit "$var"` is how a status is passed on, so the gate cannot ban it, but it must not
    // be a master key: the variable may hold 0 after a check failed.
    hold(
        exit_bad(),
        exit_good(),
        "adv-exit",
        "dynamic exits were judged the wrong way",
    )
}

/// Bodies where a quote inside `${ }` hides a swallow from the gate's lexer.
fn desync_bad() -> Vec<Case> {
    let swallow = format!("{FMT} && {BENCH} || true");
    let mut cases = Vec::new();
    for (story, setup, closer) in [
        (
            "a double-quoted brace in a default",
            "x=${y:-\"}\"}",
            "# \"",
        ),
        ("a single-quoted brace in a default", "x=${y:-'}'}", "# '"),
        ("a double-quoted brace in a trim", "x=${y#\"}\"}", "# \""),
        (
            "a double-quoted brace in a replace",
            "x=${y//\"}\"/z}",
            "# \"",
        ),
    ] {
        cases.push(plain(
            &format!("{story}, the swallow, then a comment that closes the lexer's guess"),
            &[setup, &swallow, closer, "echo done"],
        ));
    }
    cases
}

/// The same lines with no swallow in them.
fn desync_good() -> Vec<Case> {
    let checks = format!("{FMT} && {BENCH}");
    vec![
        plain(
            "a double-quoted brace in a default with no swallow",
            &["x=${y:-\"}\"}", &checks, "# \""],
        ),
        plain(
            "a single-quoted brace in a default with no swallow",
            &["x=${y:-'}'}", &checks, "# '"],
        ),
    ]
}

#[test]
fn sim_a_quote_inside_a_parameter_default_does_not_hide_a_swallow() -> Verdict {
    // A person writes `${y:-"}"}` for a literal brace. Bash honours the quotes inside the
    // default; a reader that counts braces alone sees a quote open, treats the next lines as
    // text, and misses the `|| true` the shell runs. The same lines without it must pass.
    hold(
        desync_bad(),
        desync_good(),
        "adv-desync",
        "quotes inside `${ }` were judged the wrong way",
    )
}
