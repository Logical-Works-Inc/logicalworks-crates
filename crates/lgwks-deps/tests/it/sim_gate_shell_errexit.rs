//! The gate's binary against bash for the bodies where errexit is on, off, or switched by the
//! body: a `set` line, a branch that ends in `else`, a `case` arm, a loop around a check.
//!
//! Source: rule 7 of `check-gate-parity` (INV-CI-NEUTER-1). Same oracle as
//! `sim_gate_shell_adversary`: real bash runs the body with a `cargo` that fails on its n-th
//! call, and the gate must refuse exactly the bodies bash outlives.

use crate::sim_gate_shell_adversary::{BENCH, Case, FMT, bare, hold, plain};
use crate::workflow_text::Verdict;

/// A body of lines, the formatting checks joined by `&&` on one line.
fn both() -> String {
    format!("{FMT} && {BENCH}")
}

#[test]
fn sim_a_set_line_in_a_shell_without_errexit_is_read_for_the_option_it_sets() -> Verdict {
    // A person writes `shell: bash {0}`, which has no errexit, and a `set` line at the top: only
    // the lines that turn errexit on make the first failed check end the step.
    let joined = |set: &str| [set, FMT, BENCH].map(str::to_owned);
    let line = |set: &str, story: &str| {
        let lines = joined(set);
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        bare(story, &refs)
    };
    let bad: Vec<Case> = vec![
        line("set +e", "errexit is switched off, which it already was"),
        line(
            "set -u",
            "nounset is switched on, which says nothing of errexit",
        ),
        line("set -- e", "the positional parameters become `e`"),
        line("set +o errexit", "errexit is switched off by name"),
        line("set -o nounset", "nounset is switched on by name"),
        line("set -f", "globbing is switched off"),
    ];
    let good: Vec<Case> = vec![
        line("set -e", "errexit is switched on"),
        line("set -eu", "errexit and nounset in one cluster"),
        line("set -ue", "the same, the letters the other way"),
        line("set -o errexit", "errexit is switched on by name"),
    ];
    hold(
        bad,
        good,
        "sim_gate_set_line",
        "set lines read by the option they switch",
    )
}

#[test]
fn sim_a_check_left_in_a_branch_with_an_else_is_judged_by_what_runs_after_the_branch() -> Verdict {
    // A person puts the checks in a `then` or an arm and an agent adds an `else` or a nested block
    // after it: only a command that runs after the whole block lets the step end green.
    let both = both();
    let bad = vec![
        plain(
            "the check is in then, an else exists, a command follows the fi",
            &["if true; then", &both, "else", "echo no", "fi", "echo done"],
        ),
        plain(
            "the check is in a case arm, a command follows the esac",
            &[
                "case x in",
                &format!("x) {both} ;;"),
                "*) echo no ;;",
                "esac",
                "echo done",
            ],
        ),
        plain(
            "the check is in an arm of a case inside an arm of a case, a command follows",
            &[
                "case x in",
                &format!("x) case y in y) {both} ;; esac ;;"),
                "*) echo no ;;",
                "esac",
                "echo done",
            ],
        ),
        plain(
            "the check is the last command of a loop body: the next pass hides it",
            &["for x in a b; do", &both, "done"],
        ),
    ];
    let good = vec![
        plain(
            "an if with an else that nests an if and runs a command only inside the else",
            &[
                "if true; then",
                &both,
                "else",
                "if true; then echo a; fi",
                "echo z",
                "fi",
            ],
        ),
        plain(
            "a case arm of the check beside an arm that nests a case and runs a command inside it",
            &[
                "case x in",
                &format!("x) {both} ;;"),
                "*)",
                "case y in y) echo a ;; esac",
                "echo z ;;",
                "esac",
            ],
        ),
        plain(
            "the check ends the then branch and nothing follows the fi",
            &["if true; then", &both, "else", "echo no", "fi"],
        ),
        plain(
            "each check is its own command in a loop body and the loop ends the step",
            &["for x in a b; do", FMT, BENCH, "done"],
        ),
    ];
    hold(
        bad,
        good,
        "sim_gate_branch_end",
        "branches judged by what runs after them",
    )
}

#[test]
fn sim_a_case_arm_that_opens_a_nested_case_after_its_pattern_is_not_refused() -> Verdict {
    // An agent writes the arm and the nested `case` on one line, `*) case y in ... esac`: bash
    // fails on the failed check, and the gate must say so, as it does with the arm split in two.
    let both = both();
    let good = vec![plain(
        "the pattern and the nested case share a line, a command follows the nested case",
        &[
            "case x in",
            &format!("x) {both} ;;"),
            "*) case y in y) echo a ;; esac",
            "echo z ;;",
            "esac",
        ],
    )];
    hold(
        Vec::new(),
        good,
        "sim_gate_nested_arm",
        "a nested case after a pattern on one line",
    )
}
