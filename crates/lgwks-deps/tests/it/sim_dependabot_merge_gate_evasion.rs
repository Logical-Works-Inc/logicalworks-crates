//! The gate's binary over the merge workflow and its neighbours, edited the way a careless agent
//! or a patient attacker would, past what a line-by-line reader of `runs-on:` sees.
//!
//! Source: `check-gate-parity` refuses a self-hosted or run-time runner (rule 5) and a gate
//! step that cannot fail (rule 7). The merge workflow holds a secret that can enqueue a merge on
//! a public repository, so "hosted runners only" is the one promise that keeps a fork's pull
//! request text from running next to it. `sim_dependabot_merge_gate` pins the spellings its
//! author thought of; each test here is a spelling or a place the author's list did not name,
//! and each starts from a hosted control that must pass, so a refusal is the edit's and not the
//! fixture's.
//!
//! Every case is the committed repository with one file edited, judged by the binary a person
//! runs; a refusal must exit 1, print nothing on stdout and name the file it refused.

use std::path::Path;

use crate::merge_box::{
    Said, Tree, judge, judge_then, none_missed, passed, refused_naming, text_of, tree, with,
};
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim_dependabot_merge::{FILE, swapped};
use crate::workflow_text::Verdict;

/// The runner row of the committed merge workflow.
const HOSTED: &str = "runs-on: ubuntu-24.04-arm";

/// The CI workflow whose gate steps the neuter rule reads.
const CI: &str = ".github/workflows/ci.yml";

/// The committed tree and the merge workflow's text, after proving that a hosted runner passes.
fn ground() -> Result<(Tree, String), Failure> {
    let files = tree()?;
    let text = text_of(&files, FILE)?;
    let hosted = swapped(&text, HOSTED, "runs-on: ubuntu-24.04")?;
    let said = judge(&with(&files, FILE, &hosted), "evasion-control")?;
    if !passed(&said) {
        return refuse(format!("the control was refused: {said:?}"));
    }
    Ok((files, text))
}

/// Judge each edited merge workflow in `cases` and refuse with the ones the gate let past.
fn all_refused(files: &Tree, cases: &[(String, String)], label: &str, what: &str) -> Verdict {
    let mut missed = Vec::new();
    for (story, edited) in cases.iter().map(|case| (&case.0, &case.1)) {
        let said = judge(&with(files, FILE, edited), label)?;
        if !refused_naming(&said, "dependabot-merge.yml") {
            missed.push(format!(
                "{story}: exit {:?}, stdout {:?}, stderr {:?}",
                said.code, said.stdout, said.stderr
            ));
        }
    }
    none_missed(&missed, cases.len(), what)
}

/// Every runner row in `rows` swapped into the committed workflow, and the gate's verdict on each.
fn refuse_rows(
    files: &Tree,
    text: &str,
    rows: &[(&str, &str)],
    label: &str,
    what: &str,
) -> Verdict {
    let mut cases = Vec::new();
    for &(story, row) in rows {
        cases.push((story.to_owned(), swapped(text, HOSTED, row)?));
    }
    all_refused(files, &cases, label, what)
}

/// A workflow nobody listed: one scheduled job on `runner`.
fn stray_workflow(runner: &str) -> String {
    format!(
        "name: Stray\n\non:\n  schedule:\n    - cron: \"0 3 * * *\"\n\npermissions: {{}}\n\njobs:\n  sweep:\n    runs-on: {runner}\n    timeout-minutes: 5\n    steps:\n      - run: echo swept\n"
    )
}

#[test]
fn sim_a_new_workflow_file_may_not_run_on_a_self_hosted_runner() -> Verdict {
    // An agent adds `nightly.yml` "for a quick sweep" with `runs-on: self-hosted`, or the
    // Director adds a `.yaml` one: the repository is public, so a fork's pull request text can
    // reach the office box. The gate reads a fixed list of workflow files and never opens the
    // new one, so it must still refuse any workflow file in the directory, naming it.
    let (files, _) = ground()?;
    let mut missed = Vec::new();
    for name in ["nightly.yml", "zz-sweep.yaml", "Release.yml"] {
        let rel = format!(".github/workflows/{name}");
        let hosted = judge(
            &with(&files, &rel, &stray_workflow("ubuntu-24.04")),
            "stray-ok",
        )?;
        if !passed(&hosted) {
            return refuse(format!("the hosted {name} was refused: {hosted:?}"));
        }
        for runner in [
            "self-hosted",
            "[ubuntu-24.04-arm, Self-Hosted]",
            "${{ vars.RUNNER }}",
        ] {
            let said = judge(&with(&files, &rel, &stray_workflow(runner)), "stray-bad")?;
            if !refused_naming(&said, name) {
                missed.push(format!(
                    "{name} on `{runner}`: exit {:?}, stdout {:?}, stderr {:?}",
                    said.code, said.stdout, said.stderr
                ));
            }
        }
    }
    none_missed(&missed, 9, "unlisted workflows got past the runner rule")
}

#[test]
fn sim_a_runner_picked_at_run_time_off_the_runs_on_row_is_refused() -> Verdict {
    // The merge job's runner becomes a variable the Director can change in a settings page: the
    // expression sits on the line after `runs-on:` or inside a `labels:` or `group:` key, so a
    // check that reads only the `runs-on:` row sees a clean row while the real label arrives at
    // run time. Every spelling must be refused, and the quoted or spaced key is the same key.
    let (files, text) = ground()?;
    let rows = [
        (
            "the expression on the next row",
            "runs-on:\n      ${{ vars.RUNNER }}",
        ),
        (
            "a block list item reads vars",
            "runs-on:\n      - ubuntu-24.04-arm\n      - ${{ vars.RUNNER }}",
        ),
        (
            "a labels key reads vars",
            "runs-on:\n      labels: ${{ vars.LABELS }}",
        ),
        (
            "a group key reads vars",
            "runs-on:\n      group: ${{ vars.GROUP }}\n      labels: ubuntu-24.04-arm",
        ),
        (
            "a folded scalar reads vars",
            "runs-on: >-\n      ${{ vars.RUNNER }}",
        ),
        ("a double-quoted key", "\"runs-on\": ${{ vars.RUNNER }}"),
        ("a single-quoted key", "'runs-on': ${{ vars.RUNNER }}"),
        ("a space before the colon", "runs-on : ${{ vars.RUNNER }}"),
        (
            "the pull request's own branch name",
            "runs-on: ${{ github.head_ref }}",
        ),
        (
            "a flow list with a quoted expression",
            "runs-on: [ubuntu-24.04-arm, \"${{ vars.RUNNER }}\"]",
        ),
    ];
    refuse_rows(
        &files,
        &text,
        &rows,
        "evasion-runtime",
        "run-time runner spellings got past the gate",
    )
}

#[test]
fn sim_a_yaml_escape_or_fold_inside_a_label_does_not_hide_self_hosted() -> Verdict {
    // YAML double quotes spell a hyphen as `\x2d` or `-` and let a line end fold into
    // nothing: GitHub reads all of them as the label `self-hosted`, but a reader that looks for
    // those eleven characters in the text never finds them in the file.
    let (files, text) = ground()?;
    let rows = [
        ("a hex escape", "runs-on: \"self\\x2dhosted\""),
        ("a unicode escape", "runs-on: \"self\\u002dhosted\""),
        ("a capital hex escape", "runs-on: \"SELF\\x2DHOSTED\""),
        (
            "a long unicode escape",
            "runs-on: \"self\\U0000002dhosted\"",
        ),
        ("an escaped line fold", "runs-on: \"self-\\\n      hosted\""),
        (
            "an escaped fold in a flow list",
            "runs-on: [ubuntu-24.04-arm, \"self\\\n      -hosted\"]",
        ),
        ("an escaped letter", "runs-on: \"s\\x65lf-hosted\""),
    ];
    refuse_rows(
        &files,
        &text,
        &rows,
        "evasion-escape",
        "escaped spellings of self-hosted got past the gate",
    )
}

#[test]
fn sim_a_hash_inside_a_quoted_label_does_not_turn_the_rest_of_the_row_into_a_comment() -> Verdict {
    // A label list `["a #b", self-hosted]`: the space-hash sits inside quotes, so it starts no
    // comment, but a reader that cuts every line at the first ` #` throws the real label away.
    // A row that starts with `#` inside an open quote is text too.
    let (files, text) = ground()?;
    let rows = [
        (
            "a double-quoted hash",
            "runs-on: [ubuntu-24.04-arm, \"a #b\", self-hosted]",
        ),
        (
            "a single-quoted hash",
            "runs-on: [ubuntu-24.04-arm, 'a #b', self-hosted]",
        ),
        (
            "a hash opening the next row inside a quote",
            "runs-on: [ubuntu-24.04-arm, \"x\n      #\", self-hosted]",
        ),
        (
            "an expression after a quoted hash",
            "runs-on: [\"a #b\", \"${{ vars.RUNNER }}\"]",
        ),
    ];
    refuse_rows(
        &files,
        &text,
        &rows,
        "evasion-hash",
        "rows that hide self-hosted behind a quoted hash got past the gate",
    )
}

/// The merge workflow with a job `strategy:` whose matrix is `lines` and a runner read from it.
fn with_matrix(text: &str, lines: &str) -> Result<String, Failure> {
    let stepped = swapped(
        text,
        "    timeout-minutes: 5\n",
        &format!("    timeout-minutes: 5\n    strategy:\n      matrix:{lines}"),
    )?;
    swapped(&stepped, HOSTED, "runs-on: ${{ matrix.os }}")
}

#[test]
fn sim_a_matrix_fed_from_outside_the_file_is_refused_and_a_literal_one_is_not() -> Verdict {
    // `runs-on: ${{ matrix.os }}` is allowed because the file shows the values; a matrix whose
    // values come from a repository variable or a `fromJSON` of an input is the same row with
    // the label hidden elsewhere. The literal matrix is the control and must pass.
    let (files, text) = ground()?;
    let literal = with_matrix(&text, "\n        os: [ubuntu-24.04-arm]\n")?;
    let said = judge(&with(&files, FILE, &literal), "evasion-matrix-ok")?;
    if !passed(&said) {
        return refuse(format!("a literal matrix was refused: {said:?}"));
    }
    let mut cases = Vec::new();
    for (story, lines) in [
        (
            "the whole axis from fromJSON of a variable",
            "\n        os: ${{ fromJSON(vars.OS) }}\n",
        ),
        (
            "one value from a variable",
            "\n        os: [ubuntu-24.04-arm, \"${{ vars.RUNNER }}\"]\n",
        ),
        (
            "includes from a variable",
            "\n        os: [ubuntu-24.04-arm]\n        include: ${{ fromJSON(vars.INCLUDE) }}\n",
        ),
        (
            "an axis value spelled self-hosted in capitals",
            "\n        os: [ubuntu-24.04-arm, SELF-HOSTED]\n",
        ),
        (
            "the whole matrix from a variable",
            " ${{ fromJSON(vars.MATRIX) }}\n",
        ),
    ] {
        cases.push((story.to_owned(), with_matrix(&text, lines)?));
    }
    all_refused(
        &files,
        &cases,
        "evasion-matrix",
        "matrices fed from outside the file got past the gate",
    )
}

/// A row that must be refused, and the same spelling on a hosted runner.
const BAD_AND_GOOD: [(&str, &str, &str); 7] = [
    ("a scalar", "runs-on: self-hosted", "runs-on: ubuntu-24.04"),
    (
        "a flow list",
        "runs-on: [ubuntu-24.04-arm, self-hosted]",
        "runs-on: [ubuntu-24.04-arm, ubuntu-24.04]",
    ),
    (
        "a block list",
        "runs-on:\n      - self-hosted\n      - linux",
        // Not `ubuntu-24.04` beside `linux`: a self-hosted runner holding both labels takes it.
        "runs-on:\n      - ubuntu-24.04",
    ),
    (
        "a labels key",
        "runs-on:\n      labels: [self-hosted]",
        "runs-on:\n      labels: [ubuntu-24.04]",
    ),
    ("capitals", "runs-on: Self-Hosted", "runs-on: Ubuntu-24.04"),
    (
        "a run-time label",
        "runs-on: ${{ vars.RUNNER }}",
        "runs-on: ubuntu-24.04-arm",
    ),
    (
        "a quoted label",
        "runs-on: 'self-hosted'",
        "runs-on: 'ubuntu-24.04'",
    ),
];

/// The file dressed one of the ways an editor, a Windows checkout or a careful author does.
fn dressed(text: &str, mask: u64) -> Result<String, Failure> {
    let mut out = text.to_owned();
    if mask & 1 != 0 {
        out = swapped(
            &out,
            "runs-on:",
            "# self-hosted would be faster, so do not\n    # ${{ vars.RUNNER }} is not used either\n    runs-on:",
        )?;
    }
    if mask & 2 != 0 {
        out = out.replace('\n', "  \n");
    }
    if mask & 4 != 0 {
        out = out.replace("runs-on: ", "runs-on:\t");
    }
    if mask & 8 != 0 {
        out = out.replace('\n', "\r\n");
    }
    Ok(out)
}

#[test]
fn sim_dressing_the_file_never_changes_what_the_runner_rule_decides() -> Result<(), Failure> {
    // A Windows checkout writes CRLF, an editor strips or adds trailing spaces, an author puts a
    // tab after the colon and a comment that mentions self-hosted above the row: none of it may
    // turn a refused runner into a pass, nor a hosted one into a refusal, and the same seed must
    // say the same thing twice.
    let (files, text) = ground()?;
    replay_sweep("dressed runner rows", 20, |rng, trace| {
        let (story, bad, good) = *rng.pick_named("bad and good rows", &BAD_AND_GOOD)?;
        let mask = rng.next_u64() & 15;
        let refused = dressed(&swapped(&text, HOSTED, bad)?, mask)?;
        let said = judge(&with(&files, FILE, &refused), "evasion-dressed-bad")?;
        if !refused_naming(&said, "dependabot-merge.yml") {
            return refuse(format!("{story} dressed {mask:#06b} got past: {said:?}"));
        }
        let allowed = dressed(&swapped(&text, HOSTED, good)?, mask)?;
        let said = judge(&with(&files, FILE, &allowed), "evasion-dressed-good")?;
        if !passed(&said) {
            return refuse(format!(
                "a hosted {story} dressed {mask:#06b} was refused: {said:?}"
            ));
        }
        trace.record_number("mask", mask);
        trace.record(story);
        Ok(())
    })
}

/// Judge `files` after `prepare` broke the merge workflow's place in the copy, and require the
/// refusal to name the file.
fn require_closed(files: &Tree, story: &str, prepare: impl FnOnce(&Path) -> Verdict) -> Verdict {
    let said: Said = judge_then(files, "evasion-closed", prepare)?;
    if refused_naming(&said, "dependabot-merge.yml") {
        Ok(())
    } else {
        refuse(format!(
            "{story}: the gate did not stop on the file: exit {:?}, stdout {:?}, stderr {:?}",
            said.code, said.stdout, said.stderr
        ))
    }
}

#[test]
fn sim_a_merge_workflow_the_gate_cannot_read_stops_it_naming_the_file() -> Verdict {
    // The agent that was rewriting the workflow is killed halfway and leaves bytes that are not
    // UTF-8, or a checkout leaves a directory where the file was, or a restore from backup
    // leaves a dangling link: the gate must stop on the file it could not read, never pass over
    // a tree whose merge workflow it did not judge.
    let (files, _) = ground()?;
    let mut bytes = files;
    bytes.insert(FILE.to_owned(), b"name: x\nruns-on: \xff\xfe\n".to_vec());
    require_closed(&bytes, "not UTF-8", |_root| Ok(()))?;
    let mut gone = bytes;
    gone.remove(FILE);
    require_closed(&gone, "a directory", |root| {
        std::fs::create_dir_all(root.join(FILE))?;
        Ok(())
    })?;
    #[cfg(unix)]
    {
        require_closed(&gone, "a dangling link", |root| {
            let at = root.join(FILE);
            if let Some(parent) = at.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::os::unix::fs::symlink("/nonexistent/dependabot-merge.yml", at)?;
            Ok(())
        })?;
        let files = tree()?;
        require_closed(&files, "a file nobody may read", |root| {
            use std::os::unix::fs::PermissionsExt;
            let at = root.join(FILE);
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o000))?;
            if std::fs::read(&at).is_ok() {
                // A user the mode does not bind: build the case another way, a directory,
                // which no user can read as text.
                std::fs::remove_file(&at)?;
                std::fs::create_dir(&at)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn sim_an_assignment_or_option_before_a_succeeding_command_does_not_hide_the_swallow() -> Verdict {
    // An agent writes `|| LC_ALL=C true` or `|| env -i true` so the tail "looks like real work":
    // it still exits 0 after a failed check, and the gate must say the step cannot fail, in those
    // words, whatever the prefix. An empty `${{ matrix. }}` in a runner row is not a key the file
    // shows, so it is refused like a run-time value and a literal one stays allowed.
    let files = tree()?;
    let ci = text_of(&files, CI)?;
    let mut missed = Vec::new();
    let tails = ["|| LC_ALL=C true", "|| env -i true", "|| command -p :"];
    for tail in tails {
        let edited = swapped(
            &ci,
            FMT_STEP,
            &format!("        run: {FMT_COMMAND} {tail}\n"),
        )?;
        let said = judge(&with(&files, CI, &edited), "evasion-prefix")?;
        let named = names_neutered_step(&said) && said.stderr.contains("cannot fail");
        if !named {
            missed.push(format!(
                "`{tail}`: exit {:?}, said {:?}",
                said.code, said.stderr
            ));
        }
    }
    let (merge_files, merge_text) = ground()?;
    let hollow = swapped(&merge_text, HOSTED, "runs-on: ${{ matrix. }}")?;
    let said = judge(&with(&merge_files, FILE, &hollow), "evasion-hollow-key")?;
    if !refused_naming(&said, "dependabot-merge.yml") {
        missed.push(format!("an empty matrix key got past: {said:?}"));
    }
    none_missed(
        &missed,
        tails.len().saturating_add(1),
        "prefixed swallows or hollow matrix keys got past the gate",
    )
}

/// The formatting step the neuter rule reads, as the committed CI workflow spells it.
const FMT_STEP: &str = "        run: cargo fmt --all -- --check && cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check\n";

/// The command of that step, without its key.
const FMT_COMMAND: &str = "cargo fmt --all -- --check && cargo fmt --manifest-path bench/async/Cargo.toml --all -- --check";

/// Whether `said` is the gate refusing the formatting step by name, whichever rule saw it.
fn names_neutered_step(said: &Said) -> bool {
    said.code == Some(1) && said.stdout.is_empty() && said.stderr.contains("Check formatting")
}

#[test]
fn sim_a_gate_step_whose_failure_is_swallowed_by_any_other_spelling_is_refused() -> Verdict {
    // An agent makes the flaky format check "stable" with `|| nice true`, `|| time true`,
    // `|| sh -c true`, `|| ! false` or a redirect glued to `true`: each exits 0 after a failed
    // check exactly as `|| true` does, and the gate's own list of spellings must not be the
    // thing that decides whether a lane is enforced. A command that can fail stays allowed.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let mut missed = Vec::new();
    let tails = [
        "|| nice true",
        "|| time true",
        "|| timeout 9 true",
        "|| sh -c true",
        "|| bash -c 'exit 0'",
        "|| ! false",
        "|| [ 1 ]",
        "|| test 1 -eq 1",
        "|| exit 00",
        "|| eval true",
        "|| true>/dev/null",
        "|| :>/dev/null",
        "|| >/dev/null",
    ];
    for tail in tails {
        let edited = swapped(
            &text,
            FMT_STEP,
            &format!("        run: {FMT_COMMAND} {tail}\n"),
        )?;
        let said = judge(&with(&files, CI, &edited), "evasion-neuter")?;
        if !names_neutered_step(&said) {
            missed.push(format!(
                "`{tail}`: exit {:?}, said {:?}",
                said.code, said.stderr
            ));
        }
    }
    let real = swapped(
        &text,
        FMT_STEP,
        &format!("        run: {FMT_COMMAND} || exit 1\n"),
    )?;
    let said = judge(&with(&files, CI, &real), "evasion-neuter-real")?;
    if said.stderr.contains("cannot fail") {
        missed.push(format!(
            "a command that can fail was called neutered: {said:?}"
        ));
    }
    none_missed(
        &missed,
        tails.len().saturating_add(1),
        "swallowing spellings got past the gate",
    )
}

#[test]
fn sim_a_gate_step_that_cannot_fail_because_of_what_follows_or_surrounds_it_is_refused() -> Verdict
{
    // The failure is not swallowed by `||` but by the shape of the block: `set +e` before the
    // check and an `echo` after it, the check sent to the background, or its status taken from
    // the `cat` it is piped into (a runner's default shell has no pipefail). The step goes green
    // whatever the check says.
    let files = tree()?;
    let text = text_of(&files, CI)?;
    let mut missed = Vec::new();
    let blocks = [
        (
            "set +e then echo",
            format!(
                "        run: |\n          set +e\n          {FMT_COMMAND}\n          echo checked\n"
            ),
        ),
        (
            "backgrounded",
            format!("        run: |\n          {FMT_COMMAND} &\n"),
        ),
        (
            "piped to cat",
            format!("        run: |\n          {FMT_COMMAND} | cat\n"),
        ),
        (
            "piped to tee",
            format!("        run: |\n          {FMT_COMMAND} | tee fmt.log\n"),
        ),
        (
            "an if that only reports",
            format!("        run: |\n          if ! {FMT_COMMAND}; then echo bad; fi\n"),
        ),
    ];
    for (story, block) in blocks.iter().map(|pair| (pair.0, &pair.1)) {
        let edited = swapped(&text, FMT_STEP, block)?;
        let said = judge(&with(&files, CI, &edited), "evasion-neuter-block")?;
        if !names_neutered_step(&said) {
            missed.push(format!(
                "{story}: exit {:?}, said {:?}",
                said.code, said.stderr
            ));
        }
    }
    none_missed(&missed, blocks.len(), "swallowing blocks got past the gate")
}
