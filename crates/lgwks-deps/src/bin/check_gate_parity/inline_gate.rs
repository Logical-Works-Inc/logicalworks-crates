//! The logical_ci job this repository carries inline (ADR 0029): one release
//! named everywhere, an engine set up before it runs, a prebuild of the lane's own
//! targets, and a record kept. The test that holds them is in `workflow_calls.rs`,
//! beside the reusable-workflow call the job replaced.

/// The value of `KEY: value` in `text`, quotes stripped.
fn env_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.trim_start().strip_prefix(key)?.strip_prefix(':'))
        .map(|value| value.trim().trim_matches('\''))
}

/// Where the step that runs the engine starts in `workflow`.
fn engine_step(workflow: &str) -> Option<usize> {
    workflow.find("name: Run ci and keep the sealed record")
}

/// The inline gate names one release everywhere (ADR 0029: a re-pin
/// moves `LCI_RELEASE` and both pins in one commit). The header, the
/// runner comment and the ADR name the tag `LCI_RELEASE` downloads, and
/// both pins are 64 lowercase hex digits, so a half-done re-pin fails here
/// before the job ever downloads.
pub(crate) fn inline_gate_problems(workflow: &str, adr: &str) -> Vec<String> {
    let Some(tag) = env_value(workflow, "LCI_RELEASE") else {
        return vec!["logical_ci.yml sets no LCI_RELEASE".to_owned()];
    };
    let mut problems = release_problems(workflow, adr, tag);
    problems.extend(engine_setup_problems(workflow));
    problems.extend(prebuild_problems(workflow));
    problems.extend(record_and_setup_problems(workflow, adr));
    problems
}

/// The release `tag` named in the header, the runner comment and the ADR,
/// and both pins as 64 lowercase hex digits.
fn release_problems(workflow: &str, adr: &str, tag: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let named = [
        (
            "the header",
            workflow,
            format!("pin the signed {tag} release"),
        ),
        (
            "the runner comment",
            workflow,
            format!("logical_ci {tag} publishes"),
        ),
        (
            "ADR 0029",
            adr,
            format!("the signed logical_ci {tag} release"),
        ),
        // The v0.4.3 re-pin moved the header and missed this one, which
        // told a reader the old release's platforms were the current ones.
        (
            "ADR 0029's runner line",
            adr,
            format!("runs on `ubuntu-24.04-arm`: {tag} ships"),
        ),
    ];
    for (place, text, phrase) in named {
        if !text.contains(&phrase) {
            problems.push(format!("{place} does not name {tag}: no `{phrase}`"));
        }
    }
    for key in ["LCI_RELEASE_PUBKEY", "LCI_VERIFIER_SHA256"] {
        match env_value(workflow, key) {
            Some(hex)
                if hex.len() == 64
                    && hex
                        .bytes()
                        .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')) => {}
            Some(hex) => {
                problems.push(format!("{key} is not 64 lowercase hex digits: `{hex}`"));
            }
            None => problems.push(format!("logical_ci.yml sets no {key}")),
        }
    }
    problems
}

/// What the engine needs installed, downloaded and configured to run cold
/// inside its lane cap.
fn engine_setup_problems(workflow: &str) -> Vec<String> {
    let mut problems = Vec::new();
    // ci/property-and-loom probes nextest first; without it A02 seals
    // UNMEASURED in 142 ms (run 43232168262), and a held one is kept.
    for needle in [
        "\"cargo-nextest 0.9.149\"*) echo \"nextest=held\"",
        "if: steps.tools.outputs.nextest != 'held'",
        "tool: nextest@0.9.149",
    ] {
        if !workflow.contains(needle) {
            problems.push(format!(
                "logical_ci.yml does not install nextest: no `{needle}`"
            ));
        }
    }
    // The seal names every platform's binaries; lci-verify exited 2 on
    // v0.4.1 with the macOS pair alone, so every binary is downloaded.
    for needle in ["--pattern \"logical_ci-*\"", "--pattern \"lci-verify-*\""] {
        if !workflow.contains(needle) {
            problems.push(format!(
                "logical_ci.yml downloads less than the seal names: no `{needle}`"
            ));
        }
    }
    // The engine's own cache directory is held by no rust-cache entry, so
    // A02 compiled cold and ran out at 397.1 s (run 43273499037).
    if !workflow.contains("LOGICAL_CI_TARGET_DIR: ${{ github.workspace }}/target") {
        problems.push(
            "logical_ci.yml lets the engine build outside the cached workspace target".to_owned(),
        );
    }
    // clippy-driver, the config's workspace wrapper, linted every crate
    // the property build compiled; A02 was killed at 394 s (run
    // 43300556873). Lints run once, in ci.yml's Clippy jobs.
    if env_value(workflow, "RUSTC_WORKSPACE_WRAPPER") != Some("\"\"") {
        problems.push("logical_ci.yml lints every crate the engine compiles".to_owned());
    }
    // The test profile builds dependencies at opt-level 3, and A02 was
    // killed cold at 394 s (run 43300556873); ci-it's levels took the
    // cold gate from 264.8 s to 167.5 s.
    if env_value(workflow, "CARGO_PROFILE_TEST_OPT_LEVEL") != Some("\"0\"")
        || !workflow.contains("[profile.test.package.\"*\"]\\nopt-level = 1")
    {
        problems.push(
            "logical_ci.yml builds the property lane at the test profile's opt-levels".to_owned(),
        );
    }
    // The hosted Mac's $CARGO_HOME may not exist, and the append alone
    // failed the job in 30 s (run 43310559327).
    if !workflow.contains("mkdir -p \"$CARGO_HOME\"\n") {
        problems.push(
            "logical_ci.yml writes the opt-levels into a $CARGO_HOME it never creates".to_owned(),
        );
    }
    problems
}

/// A prebuild names its packages and its targets: one that names neither
/// compiles every test binary in the workspace.
fn names_its_targets(command: &str) -> bool {
    command.contains(" -p ") && (command.contains(" --lib") || command.contains(" --test "))
}

/// The call that prints what the engine's compile lanes start from.
const PRINTED_BUILDS: &str = "plan --builds --tenant \"$LCI_TENANT\" --json";
/// The line that runs each printed build.
const RUN_PRINTED: &str = "sh -e \"$RUNNER_TEMP/lci-builds.sh\"";

/// The prebuild steps: each written one scoped to its packages and
/// targets, and the engine's printed builds run before the engine.
fn prebuild_problems(workflow: &str) -> Vec<String> {
    let mut problems = Vec::new();
    // A `nextest --no-run` naming no target compiles every test binary
    // whatever the filter: it built all 51 and outlasted the job's 10
    // minutes (run 43282569391). One naming the lane's targets is what the
    // cold lane needs: v0.4.3's compile alone ran past its 392.8 s cap on
    // a 3-slot hosted Mac (run 43315235672). The loom probe's release
    // prebuild names `-p lgwks_std --lib`, the one target it runs (run
    // 44733566537), so a scoped prebuild passes and an unscoped one fails.
    let prebuilds: Vec<(usize, &str)> = workflow
        .match_indices("run:")
        .filter_map(|(at, _)| {
            let command = workflow.get(at..)?.strip_prefix("run:")?.lines().next()?;
            command.contains("--no-run").then_some((at, command))
        })
        .collect();
    if prebuilds
        .iter()
        .any(|&(_, command)| !names_its_targets(command))
    {
        problems.push(
            "logical_ci.yml prebuilds every test binary the engine's property lane skips"
                .to_owned(),
        );
    }
    // A list written here went stale: v0.4.9's A02 selected 12 targets,
    // the 5 listed warmed nothing, and A02 and A11 were killed at 396 s
    // (run 45392276274). The job runs what the engine prints instead
    // (logical_ci#549), and it must run it before the engine.
    let engine = engine_step(workflow);
    let before_engine = |needle: &str| {
        workflow
            .find(needle)
            .is_some_and(|at| engine.is_some_and(|engine| at < engine))
    };
    if !before_engine(PRINTED_BUILDS) || !before_engine(RUN_PRINTED) {
        problems.push(
            "logical_ci.yml leaves the compile lanes' cold builds inside their lane cap".to_owned(),
        );
    }
    problems
}

/// The show step's record guard, the ADR's account of the prebuild, and the
/// hosted-rust setup that must precede the engine.
fn record_and_setup_problems(workflow: &str, adr: &str) -> Vec<String> {
    let mut problems = Vec::new();
    // The show step runs if: always(); with no record jq exited 2 and
    // named a second failure that was not one (run 43296258554).
    if !workflow.contains("test -f \"$RUNNER_TEMP/logical_ci-record.json\" || exit 0") {
        problems
            .push("logical_ci.yml shows lane output without checking a record exists".to_owned());
    }
    // ADR 0029 states why the whole prebuild went and why the selected
    // one came back, each with its run.
    if !adr.contains("(run 43282569391)") || !adr.contains("(run 43315235672)") {
        problems.push(
            "ADR 0029 does not record why the job prebuilds only the lane's targets".to_owned(),
        );
    }
    // The engine compiles this repository, whose `.cargo/config.toml`
    // links macOS with ld64.lld; a bare runner failed every compile in
    // 30 s (run 43242590489), so the repository's own setup runs first.
    let setup = workflow.find("uses: ./.github/actions/hosted-rust");
    if !matches!((setup, engine_step(workflow)), (Some(setup), Some(engine)) if setup < engine) {
        problems.push(
            "logical_ci.yml runs the engine before this repository's hosted-rust setup".to_owned(),
        );
    }
    problems
}

/// A tag moved alone, an ADR line left behind, and a malformed pin.
pub(crate) fn release_controls(gate: &str, adr: &str) {
    let (gate, adr) = (gate.to_owned(), adr.to_owned());
    let half = gate.replacen("LCI_RELEASE: v", "LCI_RELEASE: v9", 1);
    assert_ne!(
        half, gate,
        "the fixture text the control mutates must exist"
    );
    assert_eq!(
        inline_gate_problems(&half, &adr).len(),
        4,
        "a tag moved without its header, comment and both ADR lines is named four times"
    );
    let stale = adr.replacen("arm`: v", "arm`: v9", 1);
    assert_ne!(stale, adr, "the ADR text the control mutates must exist");
    assert_eq!(
        inline_gate_problems(&gate, &stale).len(),
        1,
        "an ADR runner line left on another release is named"
    );
    let swapped = gate.replacen("LCI_VERIFIER_SHA256: '", "LCI_VERIFIER_SHA256: 'X", 1);
    let swapped_problems = inline_gate_problems(&swapped, &adr);
    assert_eq!(swapped_problems.len(), 1, "only the verifier pin is wrong");
    assert!(
        swapped_problems
            .iter()
            .all(|problem| problem.starts_with("LCI_VERIFIER_SHA256 is not 64")),
        "a malformed verifier pin is named: {swapped_problems:?}"
    );
}

/// A copy that drops the nextest install, the hosted-rust setup, a download,
/// the cached target, or the selected prebuild.
pub(crate) fn engine_controls(gate: &str, adr: &str) {
    let (gate, adr) = (gate.to_owned(), adr.to_owned());
    let bare = gate.replacen("tool: nextest@0.9.149", "tool: cargo-hack", 1);
    assert_eq!(
        inline_gate_problems(&bare, &adr),
        vec!["logical_ci.yml does not install nextest: no `tool: nextest@0.9.149`".to_owned()],
        "a copy that drops the nextest install is named"
    );
    let unprepared = gate.replacen(
        "uses: ./.github/actions/hosted-rust",
        "uses: ./.github/actions/none",
        1,
    );
    assert_eq!(
        inline_gate_problems(&unprepared, &adr),
        vec![
            "logical_ci.yml runs the engine before this repository's hosted-rust setup".to_owned()
        ],
        "a copy that runs the engine on a bare runner is named"
    );
    let partial = gate.replacen(
        "--pattern \"lci-verify-*\"",
        "--pattern \"lci-verify-macos-arm64\"",
        1,
    );
    assert_eq!(
        inline_gate_problems(&partial, &adr),
        vec![
            "logical_ci.yml downloads less than the seal names: no `--pattern \"lci-verify-*\"`"
                .to_owned()
        ],
        "a copy that downloads one platform's verifier alone is named"
    );
    let uncached = gate.replacen(
        "LOGICAL_CI_TARGET_DIR: ${{ github.workspace }}/target",
        "LOGICAL_CI_TARGET_DIR: /tmp/elsewhere",
        1,
    );
    assert_eq!(
        inline_gate_problems(&uncached, &adr),
        vec!["logical_ci.yml lets the engine build outside the cached workspace target".to_owned()],
        "a copy whose engine builds outside the cached target is named"
    );
    prebuild_controls(&gate, &adr);
}

/// A copy that brings back an unscoped prebuild, never asks the engine for
/// its builds, never runs them, or runs them after the engine.
fn prebuild_controls(gate: &str, adr: &str) {
    let (gate, adr) = (gate.to_owned(), adr.to_owned());
    let prebuilt = gate.replacen(
        "      - name: Run ci and keep the sealed record",
        "      - name: Build the property lane's test targets\n        \
         run: cargo nextest run --locked -E 'test(/property/)' --no-tests fail --no-run\n      \
         - name: Run ci and keep the sealed record",
        1,
    );
    assert_ne!(prebuilt, gate, "the step the control precedes must exist");
    assert_eq!(
        inline_gate_problems(&prebuilt, &adr),
        vec![
            "logical_ci.yml prebuilds every test binary the engine's property lane skips"
                .to_owned()
        ],
        "a copy that brings back the 51-binary prebuild is named"
    );
    let step = "      - name: Run ci and keep the sealed record";
    for unscoped in [
        "run: cargo test --locked --release --lib --no-run",
        "run: cargo test --locked --release -p lgwks_std --no-run",
    ] {
        let added = gate.replacen(
            step,
            &format!("      - name: A release prebuild\n        {unscoped}\n{step}"),
            1,
        );
        assert_eq!(
            inline_gate_problems(&added, &adr),
            vec![
                "logical_ci.yml prebuilds every test binary the engine's property lane skips"
                    .to_owned()
            ],
            "a release prebuild that drops its package or its target is named: {unscoped}"
        );
    }
    let in_cap = "logical_ci.yml leaves the compile lanes' cold builds inside their lane cap";
    for (dropped, why) in [
        (
            PRINTED_BUILDS,
            "a copy that never asks the engine for its builds",
        ),
        (
            RUN_PRINTED,
            "a copy that asks for the builds and never runs them",
        ),
    ] {
        let unbuilt = gate.replacen(dropped, "true", 1);
        assert_ne!(unbuilt, gate, "the text the control drops must exist");
        assert_eq!(
            inline_gate_problems(&unbuilt, &adr),
            vec![in_cap.to_owned()],
            "{why} is named"
        );
    }
    // The engine runs first, so the printed builds come after its lanes.
    let builds = "      - name: Build what the compile lanes start from";
    let late = gate.replacen(builds, &format!("{step}\n{builds}"), 1);
    assert_ne!(late, gate, "the step the control moves must exist");
    assert_eq!(
        inline_gate_problems(&late, &adr),
        vec![in_cap.to_owned()],
        "a copy that builds after the engine ran is named"
    );
}

/// A copy that loses the record guard, lints the build, builds optimised,
/// has no `CARGO_HOME`, drops an ADR run, or clobbers a held nextest.
pub(crate) fn record_controls(gate: &str, adr: &str) {
    let (gate, adr) = (gate.to_owned(), adr.to_owned());
    let unguarded = gate.replacen(
        "test -f \"$RUNNER_TEMP/logical_ci-record.json\" || exit 0\n",
        "",
        1,
    );
    assert_ne!(unguarded, gate, "the guard the control removes must exist");
    assert_eq!(
        inline_gate_problems(&unguarded, &adr),
        vec!["logical_ci.yml shows lane output without checking a record exists".to_owned()],
        "a show step that fails on a missing record is named"
    );
    let linting = gate.replacen("      RUSTC_WORKSPACE_WRAPPER: \"\"\n", "", 1);
    assert_ne!(linting, gate, "the line the control removes must exist");
    assert_eq!(
        inline_gate_problems(&linting, &adr),
        vec!["logical_ci.yml lints every crate the engine compiles".to_owned()],
        "a copy that lets clippy-driver wrap the property build is named"
    );
    let optimised = gate.replacen("      CARGO_PROFILE_TEST_OPT_LEVEL: \"0\"\n", "", 1);
    assert_ne!(optimised, gate, "the line the control removes must exist");
    assert_eq!(
        inline_gate_problems(&optimised, &adr),
        vec!["logical_ci.yml builds the property lane at the test profile's opt-levels".to_owned()],
        "a copy that builds the lane at opt-level 3 is named"
    );
    let homeless = gate.replacen("          mkdir -p \"$CARGO_HOME\"\n", "", 1);
    assert_ne!(homeless, gate, "the line the control removes must exist");
    assert_eq!(
        inline_gate_problems(&homeless, &adr),
        vec!["logical_ci.yml writes the opt-levels into a $CARGO_HOME it never creates".to_owned()],
        "a copy that appends to a missing $CARGO_HOME is named"
    );
    let unrecorded = adr.replacen("(run 43282569391)", "", 1);
    assert_ne!(
        unrecorded, adr,
        "the ADR text the control mutates must exist"
    );
    assert_eq!(
        inline_gate_problems(&gate, &unrecorded),
        vec!["ADR 0029 does not record why the job prebuilds only the lane's targets".to_owned()],
        "an ADR that drops the run the prebuild outlasted is named"
    );
    let clobbering = gate.replacen("if: steps.tools.outputs.nextest != 'held'", "", 1);
    assert_eq!(
        inline_gate_problems(&clobbering, &adr).len(),
        1,
        "a copy that writes over a held nextest is named"
    );
}
