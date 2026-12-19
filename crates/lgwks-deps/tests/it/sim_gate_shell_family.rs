//! The gate's binary over the `run:` spellings YAML folds, over bodies drawn from a seed, and
//! over steps too big to read.
//!
//! Source: rule 7 of `check-gate-parity` (INV-CI-NEUTER-1). `sim_gate_shell_adversary` holds the
//! hand-picked bodies; these journeys hold what a person would not think to write down: a
//! `run:` the runner folds into one line, a thousand bodies a seed draws from the statements
//! around a failing check, and a step with thousands of wrappers. The oracle is the same real
//! bash with a `cargo` that fails on its n-th call.

use std::collections::BTreeMap;

use crate::merge_box::{Tree, judge, judge_each, none_missed, passed, text_of, tree, with};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_dependabot_merge::swapped;
use crate::sim_gate_shell_adversary::{
    BENCH, CI, FMT, FMT_STEP, Judged, Outcome, classify, fmt_step, indented, outlived, shell_key,
};
use crate::workflow_text::Verdict;

/// The unwrap-scan step's `run:`, a lane the gate's builtin comparison only reads by `contains`.
const SCAN_STEP: &str =
    "        run: cargo run --locked -p lgwks_deps --bin ci-local -- --lane unwrap-scan\n";

/// The unwrap-scan command.
const SCAN: &str = "cargo run --locked -p lgwks_deps --bin ci-local -- --lane unwrap-scan";

/// One `run:` as the YAML spells it, and the script the runner hands bash after YAML folds it.
#[derive(Debug)]
struct Spelling {
    /// What the author wrote.
    story: &'static str,
    /// The step's `run:` key and its value, in the workflow's indentation.
    yaml: String,
    /// The script the runner executes.
    script: String,
}

/// A spelling of `run:` whose YAML value is `script` once the lines are folded.
fn spelled(story: &'static str, yaml: String, script: &str) -> Spelling {
    Spelling {
        story,
        yaml,
        script: format!("{script}\n"),
    }
}

/// `run:` spellings of `command || true`, which YAML folds into one line.
fn folded_swallows(command: &str) -> Vec<Spelling> {
    let swallow = format!("{command} || true");
    vec![
        spelled(
            "a plain scalar continued on the next line",
            format!("        run: {command}\n          || true\n"),
            &swallow,
        ),
        spelled(
            "a double-quoted scalar",
            format!("        run: \"{command} || true\"\n"),
            &swallow,
        ),
        spelled(
            "a single-quoted scalar",
            format!("        run: '{command} || true'\n"),
            &swallow,
        ),
        spelled(
            "a double-quoted scalar continued on the next line",
            format!("        run: \"{command}\n          || true\"\n"),
            &swallow,
        ),
    ]
}

/// Sound `run:` spellings of `command`.
fn folded_sound(command: &str) -> Vec<Spelling> {
    vec![
        spelled(
            "a block with a comment after the bar",
            format!("        run: | # why this step exists\n          {command}\n"),
            command,
        ),
        spelled(
            "a block with an indentation indicator",
            format!("        run: |2\n          {command}\n"),
            command,
        ),
        spelled(
            "a folded block",
            format!("        run: >-\n          {command}\n"),
            command,
        ),
        spelled(
            "a quoted scalar",
            format!("        run: \"{command}\"\n"),
            command,
        ),
    ]
}

/// Judge `spellings` as the `run:` of the step named `step`, whose committed `run:` is `at`.
fn judge_spellings(
    files: &Tree,
    step: &str,
    at: &str,
    spellings: Vec<Spelling>,
    refused: bool,
) -> Result<Vec<String>, Failure> {
    let text = text_of(files, CI)?;
    let mut missed = Vec::new();
    for spelling in spellings {
        let outcome = outlived(&spelling.script, false, "adv-yaml")?;
        if matches!(outcome, Outcome::Green(_)) != refused {
            return refuse(format!(
                "{}: bash says {outcome:?} to {:?}, the case is filed the other way",
                spelling.story, spelling.script
            ));
        }
        let said = judge(
            &with(files, CI, &swapped(&text, at, &spelling.yaml)?),
            "adv-yaml",
        )?;
        let verdict = classify(said, &format!("step {step:?}"));
        let right = if refused {
            matches!(verdict, Judged::Neutered)
        } else {
            matches!(verdict, Judged::Green)
        };
        if !right {
            missed.push(format!(
                "{} on {step:?}: the gate said {} to {:?}",
                spelling.story,
                verdict.heard(),
                spelling.yaml
            ));
        }
    }
    Ok(missed)
}

#[test]
fn sim_a_yaml_spelling_of_run_that_folds_in_a_swallow_is_read_as_the_runner_reads_it() -> Verdict {
    // A `run:` is a YAML scalar: the runner folds a continued plain scalar and a quoted one into
    // one line, so `|| true` on the next line, or inside quotes, is part of the script. The gate
    // must read the folded script, on a lane step the comparison only reads by `contains` and on
    // the formatting step alike; and a block with a comment after its bar is still a block.
    let files = tree()?;
    if !passed(&judge(&files, "adv-yaml")?) {
        return refuse("the committed tree must pass, or every refusal below is not the edit's");
    }
    let both = format!("{FMT} && {BENCH}");
    let mut missed = Vec::new();
    let mut total = 0_usize;
    for (step, at, command) in [
        ("Forbid unwrap outside tests", SCAN_STEP, SCAN),
        ("Check formatting", FMT_STEP, both.as_str()),
    ] {
        let bad = folded_swallows(command);
        let good = folded_sound(command);
        total = total.saturating_add(bad.len()).saturating_add(good.len());
        missed.extend(judge_spellings(&files, step, at, bad, true)?);
        missed.extend(judge_spellings(&files, step, at, good, false)?);
    }
    none_missed(&missed, total, "run spellings were judged the wrong way")
}

/// The formatting step kept, and a loose `- run:` step holding `body` after it.
fn loose_step(shell: Option<&str>, body: &str) -> String {
    format!(
        "{FMT_STEP}      - run: |\n{}{}",
        indented(body, "          "),
        shell_key(shell)
    )
}

/// Statements of one line; each `C` is one call of `cargo`.
const SIMPLE: &[&str] = &[
    "C",
    "C",
    "C",
    "! C",
    "( C )",
    "( C; true )",
    "{ C; }",
    "{ C; echo x; }",
    "x=$(C)",
    "x=$(C || true)",
    "echo $(C)",
    "x=`C`",
    "C || true",
    "C || :",
    "C || echo bad",
    "C || exit 0",
    "C || exit 1",
    "C || C",
    "C && C",
    "C && true",
    "C && echo ok",
    "C || { echo bad >&2; exit 1; }",
    "C || { echo bad >&2; true; }",
    "C || ( exit 0 )",
    "C || ${NOOP:-true}",
    "C || pwd",
    "C || exit $?",
    "C || exit \"${X:-0}\"",
    "if C; then :; else exit 1; fi",
    "if ! C; then exit 1; fi",
    "if ! C; then echo bad; fi",
    "if C; then :; fi",
    "if C; then echo ok; fi",
    "if true; then :; elif C; then :; else exit 1; fi",
    "while C; do break; done",
    "until C; do break; done",
    "until C; do sleep 0; done",
    "cat <(C)",
    "tee >(C) </dev/null",
    "test -z \"$(C >/dev/null)\"",
    "[ -z \"$(C)\" ]",
    "C & sleep 0 & wait $!",
    "C & p=$!; wait \"$p\"",
    "C &",
    "C & a=$!; true & a=$!; wait $a",
    "wait $a; C & a=$!; true",
    "if C; then :; else echo x || exit 1; fi",
    "if C; true; then :; else exit 1; fi",
    "if ! C; then [ -n \"\" ] && exit 1; fi; true",
    "x=$(C && true; echo)",
    "x=$(C; echo)",
    "if ! C; then echo x; elif true; then :; else exit 1; fi; true",
    "if ! C; then echo x; else exit 1; fi; true",
    "if ! C; then exit 0; exit 1; fi; true",
    "if ! C; then exec true; exit 1; fi",
    "for i in 1; do if ! C; then break; exit 1; fi; done; true",
    "g() { C; true; }; x=$(g); true",
    "coproc C; true",
    "{ C; } >/dev/null && x=1",
    "[ -n \"\" ] || { C; } && x=1",
    "x=$(eval 'C; echo')",
    "g() { C; true; }; x=$(eval g); true",
    "g() { C; true; }; cmd=g; x=$($cmd); true",
    "echo() { exit 0; }; if ! C; then echo bad; exit 1; fi; true",
    "find . -maxdepth 0 -exec C \\;",
    "setsid -f C",
    "f() { C; true; }; export -f f; bash -c f",
    "e() { if ! \"$@\"; then exit 1; fi; }; e eval 'C; true'",
    "e() { set -- true; if ! \"$@\"; then exit 1; fi; }; e C",
    "g() { C; true; }; e() { if ! \"$@\"; then exit 1; fi; }; e g",
    "e() { if ! \"$@\"; then exit 1; fi; }; e C",
    "g() if true; then C; true; fi; g; true",
    "g() for item in 1; do C; true; done; g; true",
    "g() case x in x) C; true;; esac; g; true",
    "hash -p /bin/true cargo; C",
    "BASH_ENV=/dev/null bash -c 'C'",
    "f() { C && x=1; y=2; }; f",
    "! C; exit \"$?\"",
    "for item in 1 2; do C && echo ok; done",
    "failed=0; if ! C; then echo bad; fi; if ! true; then failed=1; fi; exit \"$failed\"",
    "x=ENV; export \"BASH_$x=/dev/null\"; bash -c 'C'",
    "declare -n r=item; r=1; C",
    "failed=0; if ! C; then echo failed=1; fi; exit \"$failed\"",
    "failed=0; if ! C; then failed=1; fi; failed=0; exit \"$failed\"",
    "failed=0; if ! C; then (failed=1); fi; exit \"$failed\"",
    "failed=0; if ! C; then failed=1 true; fi; exit \"$failed\"",
    "x=EN; env \"BASH_${x}V=/dev/null\" bash -c 'C'",
    "y=item; : \"${!y:=1}\"; C",
    "case x in x) C;; esac",
    "for item in 1 2; do C; done",
    "C | cat",
    "C | tee /dev/null",
    "eval 'C'",
    "sh -c 'C'",
    "sh -c 'C || true'",
    "nice C",
    "env C",
    "command C",
    "echo ok",
    "true",
    ":",
    "set +e",
    "set -e",
    "set +o errexit",
    "trap 'exit 0' EXIT",
    "trap 'exit 0' ERR",
    "trap - EXIT",
    "trap 'echo bye' EXIT",
    "cd .",
    "rc=$?",
    "exit \"$?\"",
    "exit $?",
    "exit \"${NOPE:-0}\"",
    "exit 0",
    "wait",
    "x=${y:-\"}\"}",
    "# \"",
];

/// Statements that span lines.
const BLOCKS: &[&str] = &[
    "f() { C; }\nf",
    "f() { C; }\nf || true",
    "f() { C || return 0; }\nf",
    "f() { C; true; }\nf",
    "g() { exit 0; }\nC || g",
    "cat <<EOF\nit's\nEOF",
    "cat <<'EOF'\n\"\nEOF",
];

/// What joins two one-line statements.
const JOINS: &[&str] = &["\n", "\n", "\n", "; ", " && ", " || "];

/// One statement of a body, and whether it spans lines.
fn piece(rng: &mut Rng) -> Result<(String, bool), Failure> {
    let block = rng.chance(150);
    let table = if block { BLOCKS } else { SIMPLE };
    let text = rng.pick_named("statements", table)?;
    Ok((text.replace('C', FMT), block))
}

/// A body of one to four statements, drawn from the seed.
fn generated_body(rng: &mut Rng) -> Result<String, Failure> {
    let count = rng.below(4).saturating_add(1);
    let mut body = String::new();
    let mut before_block = true;
    for index in 0..count {
        let (text, block) = piece(rng)?;
        if index > 0 {
            let join = if block || before_block {
                "\n"
            } else {
                rng.pick_named("joins", JOINS)?
            };
            body.push_str(join);
        }
        body.push_str(&text);
        before_block = block;
    }
    body.push('\n');
    Ok(body)
}

#[test]
fn sim_no_generated_body_the_gate_passes_ends_green_after_a_failed_check() -> Verdict {
    // Strange step bodies, drawn from a seed out of the statements an agent or a person might
    // write around a failing check: traps, `set +e`, groups, functions, fallbacks, here-docs,
    // `eval`. The gate may refuse a body bash fails on, but every body it passes must exit
    // non-zero in real bash after each single failure of its checks.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let control = swapped(&text, FMT_STEP, &loose_step(None, &format!("{FMT}\n")))?;
    if !passed(&judge(&with(&files, CI, &control), "adv-family")?) {
        return refuse("a loose step with a plain check must pass, or the family judges nothing");
    }
    let mut unsound: BTreeMap<String, u32> = BTreeMap::new();
    let mut greens = 0_u32;
    replay_sweep("generated step bodies", 30, |rng, trace| {
        let mut drawn = Vec::new();
        let mut trees = Vec::new();
        for _ in 0..8 {
            let body = generated_body(rng)?;
            let shell = rng.coin().then_some("bash");
            let edited = swapped(&text, FMT_STEP, &loose_step(shell, &body))?;
            trees.push(with(&files, CI, &edited));
            drawn.push((body, shell));
        }
        for ((body, shell), said) in drawn.into_iter().zip(judge_each(&trees, "adv-family")?) {
            let green = passed(&said);
            trace.record(&body);
            trace.record(if green { "green" } else { "refused" });
            if !green {
                continue;
            }
            greens = greens.saturating_add(1);
            if let Outcome::Green(at) = outlived(&body, shell.is_some(), "adv-family")? {
                unsound.insert(format!("{shell:?}: {body:?}"), at);
            }
        }
        Ok(())
    })?;
    if greens < 20 {
        return refuse(format!(
            "only {greens} generated bodies passed the gate, the family judges too little"
        ));
    }
    let mut worst: Vec<String> = unsound
        .iter()
        .map(|(body, at)| format!("exit 0 after call {at} failed: {body}"))
        .collect();
    worst.sort_by_key(String::len);
    worst.truncate(10);
    none_missed(
        &worst,
        unsound.len(),
        "generated bodies passed the gate and end green after a failed check (shortest shown)",
    )
}

/// A body that is `unit` repeated `times`, then both checks, and `closer` repeated the same.
fn nested(unit: &str, times: usize, closer: &str) -> String {
    format!(
        "{}{FMT} && {BENCH}{}\n",
        unit.repeat(times),
        closer.repeat(times)
    )
}

#[test]
fn sim_a_step_nested_or_long_beyond_reason_is_answered_and_never_crashes_the_gate() -> Verdict {
    // An agent that retries "make it parse" generates a step with thousands of wrappers or lines.
    // The gate may pass or refuse it, but it must answer with an exit code 0 or 1 and, when it
    // refuses, say why on stderr with nothing on stdout; a stack overflow or an abort is a gate
    // that is red with no reason a person can read.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let lines = format!("{}{FMT} && {BENCH}\n", "echo x\n".repeat(30000));
    let bodies = [
        ("nice wrappers", nested("nice ", 4000, "")),
        ("brace groups", nested("{ ", 4000, "; }")),
        ("subshells", nested("( ", 4000, " )")),
        ("`if` blocks", nested("if true; then ", 3000, "; fi")),
        ("lines", lines),
    ];
    let mut missed = Vec::new();
    let total = bodies.len();
    for (story, body) in bodies {
        let edited = swapped(&text, FMT_STEP, &fmt_step(None, &body))?;
        let said = judge(&with(&files, CI, &edited), "adv-deep")?;
        let answered = match said.code {
            Some(0) => passed(&said),
            Some(1) => said.stdout.is_empty() && said.stderr.contains("gate parity refused"),
            _ => false,
        };
        if !answered {
            missed.push(format!(
                "{story}: exit {:?}, stdout {} bytes, stderr {:?}",
                said.code,
                said.stdout.len(),
                said.stderr.chars().take(200).collect::<String>()
            ));
        }
    }
    none_missed(
        &missed,
        total,
        "oversized steps were not answered by exit 0 or a named refusal",
    )
}
