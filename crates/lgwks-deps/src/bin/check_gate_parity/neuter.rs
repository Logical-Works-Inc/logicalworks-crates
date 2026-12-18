//! Rule 7: no neutered lane.
//!
//! Rule 2 reads `||` as `&&` so that `a || b` still shows both of its parts to
//! the lane comparison. That made `cargo clippy ... || true` agree with its
//! lane while the step could no longer fail (#911 item 4). A lane the workflow
//! cannot fail is not enforced, so this rule refuses a step the shell lets exit
//! 0 after its check failed, and an `if:` or `continue-on-error:` key that stops
//! the job or step from running or from failing the run.
//!
//! The body is lexed (`shell`) and each command judged by what it runs
//! (`command`): a `||` after a check whose fallback is not `false` or an `exit`
//! or `return` with a non-zero code (`swallow`), a check inside `$( )`, `<( )`
//! or `>( )` whose status is discarded, a check in any condition but a lone
//! `if !` whose `then` arm ends loudly, a `trap` whose handler exits 0, an
//! `exit` with a code that is not provably the failed status (`verdict`), a
//! nested `sh -c` or `eval` body judged the same way, a final command that
//! cannot fail, `set +e`, any background job (`&` or `coproc`), a
//! check piped with no pipefail, a check errexit ignores with more to run
//! (`errexit`), a shell without errexit or not bash, an `if !` that only
//! reports, and any part of bash outside what the gate reads (`grammar`). What
//! the gate cannot prove safe it refuses.

mod grammar;
mod swallow;
mod verdict;

use std::collections::BTreeMap;

use super::command::{
    Defs, Nested, Status, assigned, command_at, commands, fails_loudly, from, name_of, nested,
    pieces, runs, status, upto,
};
use super::errexit::{list_count, masked, shell_flags, shown, turns_on};
use super::is_gate_step;
use super::reader::{Job, Step};
use super::shell::{self, Op, Token, Word};

/// How many `sh -c` and `eval` bodies deep a body is read.
const MAX_NESTING: usize = 8;

/// Whether `tokens` has a `|` outside the patterns of a `case`.
fn pipes(tokens: &[Token]) -> bool {
    let mut pattern = false;
    let mut cased = false;
    for token in tokens {
        match *token {
            Token::Word(ref word) if word.keyword && word.text == "case" => cased = true,
            Token::Word(ref word) if cased && word.text == "in" => {
                cased = false;
                pattern = true;
            }
            Token::Word(ref word) if word.keyword && word.text == "esac" => pattern = false,
            Token::Op(Op::Close) if pattern => pattern = false,
            Token::Op(Op::CaseEnd) => pattern = true,
            Token::Op(Op::Pipe) if !pattern => return true,
            Token::Word(_) | Token::Op(_) => {}
        }
    }
    false
}

/// Whether `token` is the reserved word `text`.
fn is_keyword(token: &Token, text: &str) -> bool {
    token
        .word()
        .is_some_and(|word| word.keyword && word.text == text)
}

/// Whether `top` has an `if !` or `elif !` that never fails in its block: no
/// `exit` or `return` with a non-zero code and no `false`. A condition that is
/// an assignment its block assigns again is a fallback value, not a check
/// (ci.yml "Classify the change"), and passes. So does a block whose `then`
/// arm sets `record`, the variable the step's final `exit` reads, non-zero.
fn reporting_if(top: &[Token], record: Option<&str>) -> bool {
    top.iter().enumerate().any(|(index, token)| {
        let rest = from(top, index.saturating_add(1));
        let opens = is_keyword(token, "if") || is_keyword(token, "elif");
        if !opens || !rest.first().is_some_and(|next| is_keyword(next, "!")) {
            return false;
        }
        let mut open = 1_usize;
        let end = rest.iter().position(|inner| {
            if is_keyword(inner, "if") {
                open = open.saturating_add(1);
            } else if is_keyword(inner, "fi") {
                open = open.saturating_sub(1);
            }
            open == 0
        });
        let block = match end {
            Some(end) => upto(rest, end),
            None => rest,
        };
        if ends_loudly(block)
            || record.is_some_and(|name| verdict::records(top, index, block, name))
        {
            return false;
        }
        let condition = command_at(from(rest, 1));
        let names: Vec<&str> = condition.iter().filter_map(|word| assigned(word)).collect();
        let refills = !names.is_empty()
            && names.len() == condition.len()
            && from(block, condition.len().saturating_add(1))
                .iter()
                .filter_map(Token::word)
                .any(|word| assigned(word).is_some_and(|name| names.contains(&name)));
        !refills
    })
}

/// Whether a `set` in `all` turns errexit off: `set +e` (alone or in a cluster)
/// or `set +o errexit`.
fn errexit_off(all: &[Vec<&Word>]) -> bool {
    all.iter().filter(|words| runs(words, "set")).any(|words| {
        let named = words.windows(2).any(
            |pair| matches!(*pair, [flag, value] if flag.text == "+o" && value.text == "errexit"),
        );
        let cluster = words.iter().any(|word| {
            word.text.starts_with('+') && !word.text.starts_with("+o") && word.text.contains('e')
        });
        named || cluster
    })
}

/// Why the nested script `body` of `how` can exit 0 after its check failed, if
/// it can: `sh -c` runs it in a shell of its own with its own flags, `eval` in
/// this one.
fn nested_reason(how: &Nested<'_>, shell_name: &str, depth: usize) -> Option<String> {
    let (body, name, dynamic) = match *how {
        Nested::Shell(ref options, script) => (
            script.text.clone(),
            format!("sh {} {{0}}", options.join(" ")),
            script.dynamic,
        ),
        Nested::Eval(ref operands) => {
            let texts: Vec<&str> = operands.iter().map(|word| word.text.as_str()).collect();
            (
                texts.join(" "),
                shell_name.to_owned(),
                operands.iter().any(|word| word.dynamic),
            )
        }
    };
    if dynamic || depth >= MAX_NESTING {
        return Some(
            "it runs a `sh -c` or `eval` script the gate cannot read: filled in at run time or \
             nested too deep"
                .to_owned(),
        );
    }
    judge(&body, &name, depth.saturating_add(1))
        .map(|reason| format!("in a nested script, {reason}"))
}

/// Why the body `run` of a step run by `shell_name` can exit 0 after its check
/// failed, if it can.
fn neutered(run: &str, shell_name: &str) -> Option<String> {
    judge(run, shell_name, 0)
}

/// [`neutered`] for a body `depth` nested scripts down.
fn judge(run: &str, shell_name: &str, depth: usize) -> Option<String> {
    let Some(flags) = shell_flags(shell_name) else {
        return Some(format!(
            "it runs under `{shell_name}`, which the gate does not read as bash"
        ));
    };
    let lexed = shell::lex(run);
    let top = lexed.scripts.first()?;
    if lexed.too_deep {
        return Some("it nests `$( )` deeper than the gate reads".to_owned());
    }
    if lexed.unreadable {
        return Some(
            "the gate cannot read part of it as bash does: a quote, `$( )`, `${ }`, backtick or \
             here-document it never closes"
                .to_owned(),
        );
    }
    let defs = Defs::of(&lexed.scripts);
    let all = commands(top);
    let passes_status = all.last().is_some_and(|words| match name_of(words) {
        Some(("exit", operands)) => operands.first().is_some_and(|code| code.dynamic),
        Some(_) | None => false,
    });
    if let Some(reason) = lexed
        .scripts
        .iter()
        .find_map(|script| swallow::fallbacks(script, &defs))
        .or_else(|| grammar::refused(&lexed.scripts, &defs))
        .or_else(|| swallow::discarded(&lexed.scripts, &defs))
        .or_else(|| swallow::trapped(&all, &defs))
        .or_else(|| swallow::conditioned(top, &defs))
        .or_else(|| verdict::dynamic_exit(&all, &defs, errexit_off(&all)))
        .or_else(|| {
            lexed
                .scripts
                .iter()
                .flat_map(|script| commands(script))
                .find_map(|words| {
                    nested(&words).and_then(|how| nested_reason(&how, shell_name, depth))
                })
        })
    {
        return Some(reason);
    }
    if let Some(last) = all.last()
        && !passes_status
        && status(last, 0, &defs) == Status::Succeeds
    {
        return Some(format!("a final `{}`", shown(last)));
    }
    if errexit_off(&all) && !passes_status {
        return Some("it turns errexit off with `set +e`".to_owned());
    }
    let errexit = flags.errexit
        || all
            .first()
            .is_some_and(|words| turns_on(words, Some('e'), "errexit"));
    if !errexit && list_count(top) > 1 {
        return Some(format!(
            "its shell `{shell_name}` runs without errexit, so only the last command's status is the step's"
        ));
    }
    if let Some(reason) = unwaited(&lexed.scripts) {
        return Some(reason);
    }
    // A `$( )` in an argument loses its status whatever pipefail says; only an
    // assignment takes it, so only then does a pipe inside it decide the step.
    let assigns = all.iter().any(|words| {
        words.iter().all(|word| assigned(word).is_some())
            && words.iter().any(|word| word.text.contains("$()"))
    });
    let piped =
        pipes(top) || (assigns && from(&lexed.scripts, 1).iter().any(|script| pipes(script)));
    let pipefail = flags.pipefail || all.iter().any(|words| turns_on(words, None, "pipefail"));
    if piped && !pipefail {
        return Some(
            "it pipes a command with `|` and has no pipefail, so the last command's status is the step's"
                .to_owned(),
        );
    }
    if let Some(reason) = masked(top, &defs) {
        return Some(reason);
    }
    // The variable a final `exit "$failed"` reads; an `exit "$?"` reads only
    // the command before it.
    let record = all.last().and_then(|words| match name_of(words) {
        Some(("exit", operands)) => operands
            .first()
            .filter(|code| code.dynamic)
            .and_then(|code| code.text.strip_prefix('$'))
            .map(|name| name.trim_start_matches('{').trim_end_matches('}'))
            .filter(|name| *name != "?"),
        Some(_) | None => None,
    });
    if reporting_if(top, record) {
        return Some("an `if !` in it only reports the failure".to_owned());
    }
    None
}

/// Why a background job's status can miss the step, if it can. Bash hands a
/// job's status only to a `wait` on its own pid that runs after it, before the
/// pid's name is reused: order, reuse and reach are more than the gate reads,
/// so a gate step sends nothing to the background, by `&` or by `coproc`.
fn unwaited(scripts: &[Vec<Token>]) -> Option<String> {
    let mut parts = scripts.iter().flat_map(|script| pieces(script));
    parts
        .find(|piece| {
            piece.1 == Some(Op::Background)
                || swallow::trimmed(&piece.0)
                    .first()
                    .is_some_and(|word| word.text == "coproc")
        })
        .map(|piece| {
            format!(
                "it sends `{}` to the background, and the gate cannot prove a `wait` takes its status",
                shown(&piece.0)
            )
        })
}

/// Whether `block`, an `if !` from its condition to its `fi`, is one the gate
/// can prove fails: a lone `then` arm (no `elif`, `else`, branch or loop) of
/// data commands that cannot leave (`echo`, `printf`...) and then `exit N`,
/// `return N` or `false` on its own. Anything else could skip the loud end.
fn ends_loudly(block: &[Token]) -> bool {
    let branches = block.iter().filter_map(Token::word).any(|word| {
        word.keyword
            && matches!(
                word.text.as_str(),
                "if" | "elif" | "else" | "case" | "for" | "while" | "until" | "select"
            )
    });
    let mut parts = pieces(block);
    parts.retain(|piece| !piece.0.is_empty());
    let joined = |op: Option<Op>| matches!(op, Some(Op::And | Op::Or | Op::Pipe | Op::Background));
    let Some((last, before)) = parts.split_last() else {
        return false;
    };
    let quiet = before
        .iter()
        .skip(1)
        .all(|piece| !joined(piece.1) && swallow::is_data(swallow::trimmed(&piece.0)));
    !branches
        && quiet
        && before.first().is_some_and(|condition| !joined(condition.1))
        && !joined(last.1)
        && fails_loudly(swallow::trimmed(&last.0))
}

/// The shell `step` runs under: its own `shell:`, else its job's default.
fn shell_of<'job>(step: &'job Step, job: &'job Job) -> &'job str {
    if step.shell.is_empty() {
        &job.shell
    } else {
        &step.shell
    }
}

/// The rule-7 violations of a workflow's jobs. Empty means no lane is neutered.
///
/// A job's own keys and every `- run:` body are read whatever they are named.
/// A named step is read when the gate runs it or a lane claims it, so a
/// setup step may end `|| true` (the sccache statistics do).
pub(super) fn problems(jobs: &[Job], claimed: &BTreeMap<String, String>) -> Vec<String> {
    let mut found = Vec::new();
    for job in jobs {
        for finding in &job.findings {
            found.push(format!("ci.yml job {:?}: {finding}", job.name));
        }
        for step in &job.steps {
            let gate = is_gate_step(step) || claimed.contains_key(step.name.as_str());
            if gate && let Some(reason) = neutered(&step.run, shell_of(step, job)) {
                found.push(format!(
                    "ci.yml step {:?} (job {:?}) cannot fail: {reason}",
                    step.name, job.name
                ));
            }
        }
        for step in &job.loose_runs {
            if let Some(reason) = neutered(&step.run, shell_of(step, job)) {
                found.push(format!(
                    "ci.yml job {:?} has a `- run:` step that cannot fail: {reason}",
                    job.name
                ));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::check_parity;
    use super::neutered;

    /// An `if !` whose `then` arm sets a failure record in plain commands, on
    /// one line or many, at top level or in a function, fails the step through
    /// a final `exit "$failed"`: the shape of ci.yml's grammar-matrix step.
    #[test]
    fn a_record_the_then_arm_sets_fails_the_step() {
        for run in [
            "failed=0\nif ! cargo fmt --check; then failed=1; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then\n  echo bad\n  failed=1\nfi\nexit \"$failed\"",
            "failed=0\nx() {\n  if ! \"$@\"; then\n    failed=1\n  fi\n  echo end\n}\nx cargo fmt --check\nexit \"$failed\"",
            "set -u\nfailed=0\nexecute() {\n  echo \"::group::$*\"\n  if ! \"$@\"; then\n    echo \"::error::m failed: $*\"\n    failed=1\n  fi\n  echo \"::endgroup::\"\n}\nexecute cargo fmt --check\nexit \"$failed\"",
        ] {
            assert_eq!(neutered(run, ""), None, "{run:?}");
        }
    }

    /// A one-lane table: `cargo fmt --all -- --check` is the `Check formatting`
    /// step, local and in CI.
    const MANIFEST: &str = "[[lane]]\nid = \"format\"\nsurfaces = \"local ci\"\n\
                            command = \"cargo fmt --all -- --check\"\n\
                            ci_step = \"Check formatting\"\n";

    /// The workflow of that lane: `job_keys` sit on the job at four spaces and
    /// `steps` is the list under `steps:` at six, written by the test.
    fn workflow(job_keys: &str, steps: &str) -> String {
        format!(
            "jobs:\n  gate:\n    name: Gate checks\n    runs-on: ubuntu-24.04-arm\n{job_keys}    steps:\n{steps}"
        )
    }

    /// The format step with `step_keys` (eight spaces each) and `run` as its
    /// `run:` value.
    fn format_step(step_keys: &str, run: &str) -> String {
        format!(
            "      - uses: actions/checkout@v7\n      - name: Check formatting\n{step_keys}        run: {run}\n"
        )
    }

    /// The problems parity finds in the one-lane workflow.
    fn refusals(job_keys: &str, steps: &str) -> Vec<String> {
        check_parity(MANIFEST, &workflow(job_keys, steps))
    }

    /// Asserts exactly one problem and that it contains `needle`.
    fn assert_refused(problems: &[String], needle: &str) {
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems.iter().all(|problem| problem.contains(needle)),
            "{problems:?} should name {needle}"
        );
    }

    /// #911 item 4, the control: the clean workflow agrees, so each refusal
    /// below comes from the evasion and not from the fixture.
    #[test]
    fn a_clean_lane_agrees_with_its_workflow() {
        let clean = format_step("", "cargo fmt --all -- --check");
        assert_eq!(refusals("", &clean), Vec::<String>::new());
    }

    /// #911 item 4: `line.replace("||", "&&")` made `cmd || true` agree with its
    /// lane. Rule 7 refuses it by name, the segment comparison being unchanged.
    #[test]
    fn a_command_ending_or_true_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check || true");
        assert_refused(&refusals("", &step), "|| true");
    }

    /// #911 item 4: `|| :` is `|| true` in the shell's other spelling.
    #[test]
    fn a_command_ending_or_colon_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check || :");
        assert_refused(&refusals("", &step), "|| :");
    }

    /// #911 item 4: `|| exit 0` leaves the step green after a failed command.
    #[test]
    fn a_command_ending_or_exit_zero_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check || exit 0");
        assert_refused(&refusals("", &step), "|| exit 0");
    }

    /// #911 item 4: a trailing `; true` replaces the step's status with its own.
    /// On one line rule 2 also sees a segment that is not the lane's command, so
    /// the test asks for rule 7's own report among the problems.
    #[test]
    fn a_trailing_semicolon_true_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check; true");
        let problems = refusals("", &step);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("a final `true`")),
            "{problems:?}"
        );
    }

    /// #911 item 4: the same, on a line of its own in a block `run: |`, and
    /// with a trailing semicolon after it.
    #[test]
    fn a_final_true_line_of_a_block_is_refused() {
        let block = "      - name: Check formatting\n        run: |\n          \
                     cargo fmt --all -- --check\n          true;\n";
        assert_refused(&refusals("", block), "a final `true`");
    }

    /// #911 item 4: `|| echo ...` prints the failure and exits 0, so the step is
    /// green; a group is judged by its last command, so `{ echo; true; }` and
    /// `( exit 0 )` are refused too.
    #[test]
    fn a_failure_that_is_only_printed_or_grouped_away_is_refused() {
        for (tail, named) in [
            ("|| echo clippy failed", "|| echo clippy failed"),
            ("|| printf 'bad\\n' >&2", "|| printf"),
            ("|| { echo bad >&2; true; }", "|| true"),
            ("|| { exit 0; }", "|| exit 0"),
            ("|| ( exit 0 )", "|| exit 0"),
        ] {
            let step = format_step("", &format!("cargo fmt --all -- --check {tail}"));
            assert_refused(&refusals("", &step), named);
        }
    }

    /// #911 item 4: `continue-on-error: true` on the step reports the job green
    /// whatever the step did.
    #[test]
    fn a_step_that_continues_on_error_is_refused() {
        let step = format_step(
            "        continue-on-error: true\n",
            "cargo fmt --all -- --check",
        );
        assert_refused(&refusals("", &step), "continue-on-error: true");
    }

    /// #911 item 4: the key comes after `run:` as readily as before it, and a
    /// quoted or `${{ }}` spelling of true is still true.
    #[test]
    fn a_continue_on_error_after_the_run_or_quoted_is_refused() {
        let after = "      - name: Check formatting\n        run: cargo fmt --all -- --check\n        \
                     continue-on-error: ${{ true }}\n";
        assert_refused(&refusals("", after), "continue-on-error: true");
        let quoted = "      - name: Check formatting\n        run: |\n          \
                      cargo fmt --all -- --check\n        continue-on-error: 'true'\n";
        assert_refused(&refusals("", quoted), "continue-on-error: true");
    }

    /// #911 item 4: the same key on the job.
    #[test]
    fn a_job_that_continues_on_error_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check");
        assert_refused(
            &refusals("    continue-on-error: true\n", &step),
            "continue-on-error: true",
        );
    }

    /// #911 item 4: `if: false` on the step means the lane never runs.
    #[test]
    fn a_step_with_an_if_false_is_refused() {
        let step = format_step("        if: false\n", "cargo fmt --all -- --check");
        assert_refused(&refusals("", &step), "always false");
    }

    /// #911 item 4: `if: false` on the job; the quoted and `${{ }}` spellings and
    /// `false && ...` are the same condition.
    #[test]
    fn a_job_with_an_if_false_is_refused() {
        let step = format_step("", "cargo fmt --all -- --check");
        for condition in [
            "false",
            "${{ false }}",
            "'false'",
            "false && github.event_name",
        ] {
            let keys = format!("    if: {condition}\n");
            assert_refused(&refusals(&keys, &step), "always false");
        }
    }

    /// #911 item 4: a step that opens with `- if: false` is read like one that
    /// carries the key on a later line.
    #[test]
    fn a_step_opening_with_an_if_false_is_refused() {
        let steps = "      - if: false\n        name: Skipped\n        uses: actions/checkout@v7\n      \
                     - name: Check formatting\n        run: cargo fmt --all -- --check\n";
        assert_refused(&refusals("", steps), "always false");
    }

    /// #911 item 4: a `- run:` step has no name for a lane to claim, and was
    /// invisible to the reader; its `|| true` is refused all the same.
    #[test]
    fn an_unnamed_run_step_ending_or_true_is_refused() {
        let steps = format!(
            "{}      - run: cargo test --locked || true\n",
            format_step("", "cargo fmt --all -- --check")
        );
        assert_refused(&refusals("", &steps), "`- run:` step");
    }

    /// #911 item 4, the controls: conditions that can be true, a failure that is
    /// reported (`|| { ...; exit 1; }`, `|| exit 1`), and a setup step that ends
    /// `|| true` as `Cache hit rate` does in ci.yml, all stay in agreement.
    #[test]
    fn real_conditions_reported_failures_and_setup_steps_still_agree() {
        let steps = "      - uses: actions/checkout@v7\n      - name: Check formatting\n        \
                     if: ${{ always() && github.event_name != 'never' }}\n        \
                     continue-on-error: false\n        \
                     run: cargo fmt --all -- --check || { echo bad >&2; exit 1; }\n      \
                     - name: Cache hit rate\n        if: ${{ always() }}\n        \
                     run: command -v sccache >/dev/null 2>&1 && sccache --show-stats || true\n";
        let job = "    if: needs.changes.outputs.code == 'true'\n";
        assert_eq!(refusals(job, steps), Vec::<String>::new());
        let exit_one = format_step("", "cargo fmt --all -- --check || exit 1");
        assert_eq!(refusals("", &exit_one), Vec::<String>::new());
    }

    /// The shapes ci.yml uses that still fail the step pass: a pipe under
    /// pipefail, a waited background job, `set +e` with the status passed on,
    /// a fallback value, an `if !` that exits, a `case` pattern list, a test of
    /// a run-time value, and a fallback that is a real program.
    #[test]
    fn the_shapes_that_still_fail_the_step_pass() {
        for (run, shell_name) in [
            ("set -euo pipefail\ncargo fmt --check | tee fmt.log", ""),
            ("cargo fmt --check | tee fmt.log", "bash"),
            (
                "x=$(cargo metadata --no-deps | jq -r .x)\ntest \"$x\" = y",
                "bash",
            ),
            (
                "set +e\ncargo fmt --check\nstatus=$?\necho done\nexit \"$status\"",
                "",
            ),
            (
                "if ! files=\"$(gh api x)\"; then echo warn; files=\"\"; fi",
                "",
            ),
            ("if ! cargo fmt --check; then echo bad >&2; exit 1; fi", ""),
            (
                "case \"$f\" in\n  a|b) kind=x ;;\n  *) kind=y ;;\nesac\ncargo fmt --check",
                "",
            ),
            ("test \"$LEGS\" = success || test \"$LEGS\" = skipped", ""),
            (
                "command -v sqlite3 >/dev/null || { sudo apt-get install -y sqlite3; }",
                "",
            ),
            ("date -u 2>/dev/null || date -j", ""),
            ("x=$(git rev-parse HEAD) || exit 1", ""),
            ("if ! cargo fmt --check; then exit 1; fi", ""),
            (
                "if ! cargo fmt --check; then\n  echo \"::error::fmt\"\n  exit 1\nfi\ncargo test",
                "",
            ),
            ("test \"$(uname)\" = Linux\ncargo fmt --check", ""),
            (
                "while IFS= read -r file; do cargo fmt --check -- \"$file\"; done < files.txt",
                "",
            ),
        ] {
            assert_eq!(neutered(run, shell_name), None, "{run:?}");
        }
    }

    /// The spellings a list of forms missed are judged by what they run: a
    /// wrapper, a shell's `-c`, `eval`, an exit code that wraps to 0 or is read
    /// at run time, a compound fallback, a swallow inside `$( )`, `|&`,
    /// `set +o errexit`, an `elif !` that only reports and an `exit "$?"` that
    /// carries only the command before it.
    #[test]
    fn a_swallow_in_any_spelling_is_refused() {
        for run in [
            "cargo fmt --check || nice -n 5 /bin/true",
            "cargo fmt --check || sudo -u root true",
            "cargo fmt --check || bash -o pipefail -c 'exit 256'",
            "cargo fmt --check || eval 'echo x; :'",
            "cargo fmt --check || exit \"$code\"",
            "cargo fmt --check || if true; then :; fi",
            "x=\"$(cargo fmt --check || true)\"",
            "x=\"$(cargo fmt --check | cat)\"",
            "cargo fmt --check |& cat",
            "set +o errexit\ncargo fmt --check\necho done",
            "if cargo x; then :; elif ! cargo fmt --check; then echo bad; fi",
            "if ! cargo fmt --check; then echo bad; fi\ncargo test\nexit \"$?\"",
            "cargo fmt --check && echo ok\ncat <<'EOF'\n\"\nEOF\nexit \"$?\"",
            "failed=0\nif ! cargo fmt --check; then echo bad; fi\nif ! cargo test; then failed=1; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=256; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then echo failed=1; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=1; fi\nfailed=0\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then (failed=1); fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=1 true; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then f() { failed=1; }; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=1; failed=0; fi\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=1; fi\nunset failed\nexit \"$failed\"",
            "for x in a b; do failed=0; if ! cargo fmt --check; then failed=1; fi; done\nexit \"$failed\"",
            "f() { local failed; if ! cargo fmt --check; then failed=1; fi; }\nf\nexit \"$failed\"",
            "failed=0\nif ! cargo fmt --check; then failed=0; else failed=1; fi\nexit \"$failed\"",
            "! cargo fmt --check\nexit \"$?\"",
        ] {
            assert!(neutered(run, "").is_some(), "{run:?}");
        }
    }

    /// A check whose status bash drops on the way to the step's: a condition
    /// that only picks a branch or ends a loop, a process substitution, a
    /// `$( )` a test reads, and a background job no `wait` names alone.
    #[test]
    fn a_check_whose_status_bash_discards_is_refused() {
        for run in [
            "if cargo fmt --check; then echo ok; fi",
            "if cargo fmt --check; then :; fi\necho done",
            "if cargo x; then :; elif cargo fmt --check; then :; else exit 1; fi",
            "if ! cargo fmt --check && cargo test; then exit 1; fi",
            "while cargo fmt --check; do break; done",
            "until cargo fmt --check; do break; done",
            "while ! cargo fmt --check; do exit 0; done",
            "until cargo fmt --check; do sleep 1; done",
            "cat <(cargo fmt --check)",
            "tee >(cargo fmt --check) </dev/null",
            "x=<(cargo fmt --check)",
            "test -z \"$(cargo fmt --check >/dev/null)\"",
            "[ -z \"$(cargo fmt --check)\" ]",
            "cargo fmt --check &\nsleep 0 &\nwait $!",
            "cargo fmt --check &\npid=$!\nsleep 0 &\nwait $!",
            "cargo fmt --check & a=$!\ncargo test & b=$!\nwait $a $b",
            "cargo fmt --check &\nwait",
            "cargo fmt --check &\npid=$!\nwait \"$pid\"",
            "cargo fmt --check & a=$!\ncargo test & a=$!\nwait $a",
            "wait $a\ncargo fmt --check & a=$!\ncargo test",
            "cargo fmt --check & a=$!\n[ -n \"\" ] && wait $a\ncargo test",
            "if cargo fmt --check; then :; else exit 1; fi",
            "if cargo fmt --check; then :; else echo failed || exit 1; fi",
            "if cargo fmt --check && cargo test; true; then :; else exit 1; fi",
            "if ! cargo fmt --check; then echo bad || exit 1; fi",
            "if ! cargo fmt --check; then [ -n \"\" ] && exit 1; fi\ncargo test",
            "if ! cargo fmt --check; then if [ -z \"\" ]; then :; else exit 1; fi; fi",
            "x=$(cargo fmt --check && cargo test; echo)",
            "x=$(cargo fmt --check\necho)",
            "if ! cargo fmt --check; then echo bad; elif true; then :; else exit 1; fi\ncargo test",
            "if ! cargo fmt --check; then echo bad; else exit 1; fi\ncargo test",
            "if ! cargo fmt --check; then exit 0; exit 1; fi\ncargo test",
            "if ! cargo fmt --check; then exec true; exit 1; fi",
            "for i in 1; do if ! cargo fmt --check; then break; exit 1; fi; done\ncargo test",
            "f() { cargo fmt --check; true; }\nx=$(f)\ncargo test",
            "coproc cargo fmt --check\ncargo test",
            "{ cargo fmt --check; } && x=1; { cargo test; }",
            "cargo fmt --check && x=1\ncargo test",
            "{ cargo fmt --check; } && x=${y:-\"}\"}; { cargo test; }",
        ] {
            assert!(neutered(run, "").is_some(), "{run:?}");
        }
    }

    /// Rule 2 finds a lane's command anywhere the shell runs it, so a lane run
    /// as an `if` condition agrees with its lane; rule 7 must refuse the step.
    #[test]
    fn a_lane_run_only_as_a_condition_is_refused() {
        for run in [
            "if cargo fmt --all -- --check; then echo ok; fi",
            "until cargo fmt --all -- --check; do break; done",
            "cat <(cargo fmt --all -- --check)",
        ] {
            let step = format_step("", run);
            assert!(
                refusals("", &step)
                    .iter()
                    .any(|problem| problem.contains("cannot fail")),
                "{run:?}"
            );
        }
    }
}
