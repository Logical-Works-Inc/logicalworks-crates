//! The gate's binary over the shapes the #1360 risk review found: a gate step that bash lets
//! end green after its check failed, and a runner label that only starts like a hosted one.
//!
//! Source: rule 7 of `check-gate-parity` promises no gate step of `ci.yml` ends green after
//! its command failed (INV-CI-NEUTER-1), and rule 5 promises hosted runners only
//! (INV-CI-RUNNER-CLASS-1). Each refused case below is a step bash runs green over a failed
//! `cargo fmt --check`, or a label GitHub does not host; each passing case is one bash fails
//! on, or one GitHub hosts, so the fix is the shell's reading and not a ban on the spelling.
//!
//! Every case is the committed repository with one file edited, judged by the binary a person
//! runs; a refusal must exit 1, print nothing on stdout and name what it refused.

use crate::merge_box::{
    Said, Tree, judge, none_missed, passed, refused_naming, text_of, tree, with,
};
use crate::replay::Failure;
use crate::sim_dependabot_merge::{FILE, swapped};
use crate::workflow_text::Verdict;

/// The CI workflow whose gate steps the neuter rule reads.
const CI: &str = ".github/workflows/ci.yml";

/// The formatting step as the committed CI workflow spells it.
const FMT_STEP: &str = "        run: cargo fmt --all -- --check && cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check\n";

/// One `cargo fmt` check, the gate command each case wraps.
const FMT: &str = "cargo fmt --all -- --check";

/// The lane's second check, kept as every body's last line so the step still runs both
/// and only the neuter rule can refuse it.
const BENCH: &str = "cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check";

/// The head of the job that holds the formatting step.
const GATE_JOB: &str = "    name: Gate checks\n    runs-on: ubuntu-24.04-arm\n";

/// The runner row of the committed merge workflow.
const HOSTED: &str = "runs-on: ubuntu-24.04-arm";

/// A block `run:` for the formatting step, one line per entry of `lines`, then [`BENCH`].
fn block(lines: &[&str]) -> String {
    let mut text = String::from("        run: |\n");
    for line in lines.iter().chain([&BENCH]) {
        text.push_str("          ");
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// The committed CI workflow with the formatting step's `run:` swapped for `step`.
fn with_step(files: &Tree, step: &str) -> Result<Tree, Failure> {
    let text = text_of(files, CI)?;
    Ok(with(files, CI, &swapped(&text, FMT_STEP, step)?))
}

/// Whether `said` is the neuter rule refusing the formatting step, or the job that holds it;
/// a parity refusal naming the step is not one.
fn refused_fmt(said: &Said) -> bool {
    (refused_naming(said, "Check formatting") || refused_naming(said, "Gate checks"))
        && said.stderr.contains("cannot fail")
        && !said.stderr.contains("is not a command of")
}

/// Judge every `(story, tree)` and keep the stories whose verdict is not `want`.
fn judged(
    cases: Vec<(String, Tree)>,
    label: &str,
    want: fn(&Said) -> bool,
) -> Result<Vec<String>, Failure> {
    let mut missed = Vec::new();
    for (story, files) in cases {
        let said = judge(&files, label)?;
        if !want(&said) {
            missed.push(format!(
                "{story}: exit {:?}, stderr {:?}",
                said.code, said.stderr
            ));
        }
    }
    Ok(missed)
}

/// The step bodies bash runs to exit 0 after `cargo fmt --check` failed.
fn swallowing_bodies() -> Vec<(&'static str, String)> {
    vec![
        // A quote bash does not read as one must not hide what follows it.
        (
            "a here-doc body holding an apostrophe",
            block(&["cat <<EOF", "don't", "EOF", &format!("{FMT} || true")]),
        ),
        (
            "an indented here-doc",
            block(&[
                "cat <<-'EOF'",
                "\tdon't",
                "\tEOF",
                &format!("{FMT} || true"),
            ]),
        ),
        (
            "an ANSI-C quote with an escaped quote",
            block(&["echo $'it\\'s'", &format!("{FMT} || true")]),
        ),
        (
            "an unterminated single quote",
            block(&[&format!("{FMT} || true"), "echo 'open"]),
        ),
        (
            "an unterminated double quote",
            block(&["echo \"open", &format!("{FMT} || true")]),
        ),
        (
            "an unterminated `${`",
            block(&["echo ${open", &format!("{FMT} || true")]),
        ),
        (
            "an unterminated backtick",
            block(&["echo `open", &format!("{FMT} || true")]),
        ),
        (
            "an unterminated `$(`",
            block(&["echo $(open", &format!("{FMT} || true")]),
        ),
        // Under `bash -e` only the last element of an and-or list, and no `!` pipeline, exits.
        (
            "an `&&` list then a command",
            block(&[&format!("{FMT} && {FMT}"), "echo done"]),
        ),
        (
            "a `!` pipeline then a command",
            block(&[&format!("! {FMT}"), "echo done"]),
        ),
        (
            "an `&&` list then `;` and a command",
            block(&[&format!("{FMT} && echo ok; echo done")]),
        ),
        // A backtick body is a script like a `$( )` one.
        (
            "a swallow inside backticks",
            block(&[&format!("out=`{FMT} || true`")]),
        ),
        (
            "a swallow inside backticks inside `$( )`",
            block(&[&format!("out=$(echo `{FMT} || true`)")]),
        ),
        // A function the body defines is judged by what it runs.
        (
            "a function that runs `true`",
            block(&["ok() { true; }", &format!("{FMT} || ok")]),
        ),
        (
            "a `function` keyword definition",
            block(&["function ok { :; }", &format!("{FMT} || ok")]),
        ),
        (
            "a function in a subshell body",
            block(&["ok() ( exit 0 )", &format!("{FMT} || ok")]),
        ),
        (
            "a function that calls a swallowing one",
            block(&["ok() { :; }", "quiet() { ok; }", &format!("{FMT} || quiet")]),
        ),
    ]
}

/// The step keys that take errexit or pipefail away from a body bash would otherwise fail.
fn shells_without_errexit() -> Vec<(&'static str, String)> {
    let two = [FMT, "echo checked"];
    let pipe = format!("{FMT} | tee fmt.log");
    let piped = [pipe.as_str()];
    vec![
        (
            "`bash {0}`",
            format!("        shell: bash {{0}}\n{}", block(&two)),
        ),
        (
            "`sh {0}`",
            format!("        shell: sh {{0}}\n{}", block(&two)),
        ),
        ("`pwsh`", format!("        shell: pwsh\n{}", block(&two))),
        (
            "a shell after the run",
            format!("{}        shell: bash --noprofile {{0}}\n", block(&two)),
        ),
        (
            "pipefail named but not set",
            format!("        shell: bash -e {{0}} nopipefail\n{}", block(&piped)),
        ),
        (
            "`-o errexit` named but not set",
            format!("        shell: bash {{0}} -o errexit\n{}", block(&two)),
        ),
    ]
}

#[test]
fn sim_a_gate_step_the_review_showed_could_pass_after_failing_is_refused() -> Verdict {
    // An agent makes a flaky check "stable" in a way the gate's reader does not see: the swallow
    // sits after a quote bash does not open, inside backticks or a function, or the shell drops
    // `-e`. Each runs green over a failed check, so each is refused, naming the step.
    let files = tree()?;
    let mut cases = Vec::new();
    for (story, body) in swallowing_bodies()
        .into_iter()
        .chain(shells_without_errexit())
    {
        cases.push((story.to_owned(), with_step(&files, &body)?));
    }
    let total = cases.len();
    let missed = judged(cases, "review-neuter", refused_fmt)?;
    none_missed(
        &missed,
        total,
        "gate steps that end green after a failed check got past the gate",
    )
}

#[test]
fn sim_a_shell_the_step_does_not_name_is_still_read() -> Verdict {
    // The shell that drops `-e` is set where the step does not show it: on a `- run:` step after
    // its body, in the job's or the workflow's `defaults`, or by a Windows runner, whose default
    // is PowerShell and stops at no failed native command but the last.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let loose = format!(
        "{FMT_STEP}      - run: |\n          {FMT}\n          echo checked\n        shell: bash {{0}}\n"
    );
    let job_default = format!("{GATE_JOB}    defaults:\n      run:\n        shell: bash {{0}}\n");
    let windows = "    name: Gate checks\n    runs-on: windows-latest\n";
    // Each shell below is set off the step, and the step runs two commands, so the first
    // one's failure is lost when the shell drops `-e`.
    let two = swapped(&text, FMT_STEP, &block(&[FMT, "echo checked"]))?;
    let edits = [
        ("a loose step's shell", swapped(&text, FMT_STEP, &loose)?),
        ("the job's defaults", swapped(&two, GATE_JOB, &job_default)?),
        (
            "the workflow's defaults",
            swapped(
                &two,
                "\njobs:\n",
                "\ndefaults:\n  run:\n    shell: bash {0}\n\njobs:\n",
            )?,
        ),
        ("a Windows runner", swapped(&two, GATE_JOB, windows)?),
    ];
    let total = edits.len();
    let cases = edits
        .into_iter()
        .map(|(story, edited)| (story.to_owned(), with(&files, CI, &edited)))
        .collect();
    let missed = judged(cases, "review-shell", refused_fmt)?;
    none_missed(&missed, total, "shells set off the step got past the gate")
}

#[test]
fn sim_what_bash_fails_on_still_passes_the_gate() -> Verdict {
    // The fix reads the shell; it does not ban the spellings. Each body here exits non-zero
    // when the check fails, so each passes: a refusal would teach agents to dodge the gate.
    let files = tree()?;
    let bodies = [
        (
            "a here-doc with an apostrophe",
            block(&["cat <<EOF", "don't", "EOF", FMT]),
        ),
        ("a here-string", block(&["cat <<< \"don't\"", FMT])),
        ("an ANSI-C quote", block(&["echo $'it\\'s'", FMT])),
        (
            "a test before `&&`",
            block(&[&format!("[ -f Cargo.toml ] && {FMT}"), "echo done"]),
        ),
        (
            "an `&&` list that ends the step",
            format!("        run: |\n          echo start\n          {FMT} && {BENCH}\n"),
        ),
        (
            "an `if` condition list",
            block(&[&format!("if [ -f a ] && [ -f b ]; then {FMT}; fi")]),
        ),
        (
            "a fallback that fails",
            block(&[
                "fail() { echo \"$1\" >&2; exit 1; }",
                &format!("{FMT} || fail bad"),
            ]),
        ),
        (
            "backticks that keep the status",
            block(&[&format!("out=`{FMT}`")]),
        ),
        (
            "`bash -e {0}`",
            format!(
                "        shell: bash -e {{0}}\n{}",
                block(&[FMT, "echo checked"])
            ),
        ),
        (
            "`bash -eo pipefail {0}`",
            format!(
                "        shell: bash -eo pipefail {{0}}\n{}",
                block(&[&format!("{FMT} | tee fmt.log")])
            ),
        ),
        (
            "`sh`",
            format!("        shell: sh\n{}", block(&[FMT, "echo checked"])),
        ),
    ];
    let total = bodies.len();
    let mut cases = Vec::new();
    for (story, body) in bodies {
        cases.push((story.to_owned(), with_step(&files, &body)?));
    }
    let missed = judged(cases, "review-control", passed)?;
    none_missed(
        &missed,
        total,
        "steps that fail with their check were refused",
    )
}

#[test]
fn sim_a_runner_label_that_only_starts_like_a_hosted_one_is_refused() -> Verdict {
    // A self-hosted runner can carry any label, so `ubuntu-24.04-gpu` or a hosted label beside
    // a custom one selects a machine the repository does not own. GitHub's own images pass.
    let files = tree()?;
    let text = text_of(&files, FILE)?;
    let refused = [
        "runs-on: ubuntu-24.04-gpu",
        "runs-on: ubuntu-latest-big",
        "runs-on: macos-15-studio",
        "runs-on: windows-latest-gpu",
        "runs-on: ubuntu-custom",
        "runs-on: [ubuntu-24.04-arm, gpu]",
        "runs-on:\n      - ubuntu-24.04\n      - linux",
    ];
    let hosted = [
        "runs-on: ubuntu-latest",
        "runs-on: ubuntu-24.04",
        "runs-on: ubuntu-22.04-arm",
        "runs-on: ubuntu-slim",
        "runs-on: macos-15",
        "runs-on: macos-15-intel",
        "runs-on: macos-latest-xlarge",
        "runs-on: macos-26",
        "runs-on: windows-2025",
        "runs-on: windows-11-arm",
        "runs-on: windows-latest",
    ];
    let mut missed = Vec::new();
    for row in refused {
        let said = judge(
            &with(&files, FILE, &swapped(&text, HOSTED, row)?),
            "review-runner",
        )?;
        if !refused_naming(&said, "dependabot-merge.yml") {
            missed.push(format!("{row:?} passed: {said:?}"));
        }
    }
    for row in hosted {
        let said = judge(
            &with(&files, FILE, &swapped(&text, HOSTED, row)?),
            "review-hosted",
        )?;
        if !passed(&said) {
            missed.push(format!("{row:?} was refused: {said:?}"));
        }
    }
    none_missed(
        &missed,
        refused.len().saturating_add(hosted.len()),
        "runner labels were misjudged",
    )
}
