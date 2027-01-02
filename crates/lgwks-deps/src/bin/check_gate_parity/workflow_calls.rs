//! Rule 7: no workflow calls another repository's reusable workflow.
//!
//! Source: `logical_ci.yml` called `Logical-Works-Inc/logical_ci`'s private
//! `gate.yml`. GitHub refuses a public repository's call to a private reusable
//! workflow before any job starts, so all 30 runs since #865 failed in 0 s and
//! the verdict never ran (ADR 0029).

/// The rule-7 violations of one workflow: every `uses:` line that calls a
/// reusable workflow of another repository, by line number. A `./` path is this
/// repository's own and an action is not a workflow call.
pub(crate) fn foreign_workflow_problems(workflow: &str, text: &str) -> Vec<String> {
    text.lines()
        .zip(1_usize..)
        .filter(|&(line, _)| {
            line.trim_start()
                .strip_prefix("uses:")
                .is_some_and(|called| {
                    let called = called.trim_start();
                    !called.starts_with("./") && called.contains("/.github/workflows/")
                })
        })
        .map(|(_, number)| {
            format!(
                "{workflow}:{number} calls another repository's reusable workflow, which a \
                 public repository cannot reach (ADR 0029)"
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::{Path, PathBuf};

    use super::foreign_workflow_problems;
    use crate::inline_gate::{
        engine_controls, inline_gate_problems, record_controls, release_controls,
    };
    use crate::{MANIFEST_REL, OTHER_WORKFLOWS_REL, WORKFLOW_REL, check_parity, execute};

    type TestResult = Result<(), Box<dyn Error>>;

    /// The repository this crate sits in.
    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// The call that failed every run is named by its line, the committed
    /// workflows make none, and this repository's own workflow and an action are
    /// not such a call. The inline gate the call became names one release in its
    /// header, its runner comment and ADR 0029, and a half-done re-pin is named.
    #[test]
    fn a_call_to_another_repositorys_reusable_workflow_is_refused() -> TestResult {
        let gate = std::fs::read_to_string(root().join(".github/workflows/logical_ci.yml"))?;
        let adr = std::fs::read_to_string(
            root().join("docs/adr/0029-the-logical-ci-verdict-runs-in-this-repository.md"),
        )?;
        assert_eq!(
            inline_gate_problems(&gate, &adr),
            Vec::<String>::new(),
            "the committed inline gate names one release"
        );
        release_controls(&gate, &adr);
        engine_controls(&gate, &adr);
        record_controls(&gate, &adr);
        every_workflow_is_checked()
    }

    /// Every committed workflow passes the checker, and a call to another
    /// repository's workflow is named by its line.
    fn every_workflow_is_checked() -> TestResult {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            execute(&root(), &mut out, &mut err)?,
            0,
            "every committed workflow passes: {}",
            String::from_utf8_lossy(&err)
        );
        for rel in OTHER_WORKFLOWS_REL {
            let text = std::fs::read_to_string(root().join(rel))?;
            assert_eq!(
                foreign_workflow_problems(rel, &text),
                Vec::<String>::new(),
                "{rel} calls no other repository's workflow"
            );
        }
        let failed = "jobs:\n  gate:\n    uses: Logical-Works-Inc/logical_ci/.github/workflows/gate.yml@v0.1.0\n";
        assert_eq!(
            foreign_workflow_problems("logical_ci.yml", failed),
            vec![
                "logical_ci.yml:3 calls another repository's reusable workflow, which a public \
                 repository cannot reach (ADR 0029)"
                    .to_owned()
            ],
            "the call that failed every run is named by its line"
        );
        let own = "jobs:\n  gate:\n    uses: ./.github/workflows/consumer-gate.yml\n    steps:\n      \
                   - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4\n";
        assert_eq!(
            foreign_workflow_problems("ci.yml", own),
            Vec::<String>::new(),
            "this repository's own workflow and an action are not another repository's"
        );
        Ok(())
    }

    /// `ci.yml` is held to rule 8 through `check_parity`, and the repository's
    /// root fails when one of the other workflows makes the call.
    #[test]
    fn every_workflow_the_checker_reads_is_held_to_rule_8() -> TestResult {
        let manifest = std::fs::read_to_string(root().join(MANIFEST_REL))?;
        let workflow = std::fs::read_to_string(root().join(WORKFLOW_REL))?;
        let routed = workflow.replacen(
            "jobs:\n",
            "jobs:\n  verdict:\n    uses: Logical-Works-Inc/logical_ci/.github/workflows/gate.yml@v0.2.0\n",
            1,
        );
        assert_ne!(
            routed, workflow,
            "the fixture text the control mutates must exist"
        );
        assert!(
            check_parity(&manifest, &routed)
                .iter()
                .any(|problem| problem.starts_with("ci.yml:") && problem.contains("ADR 0029")),
            "ci.yml is held to rule 8"
        );
        Ok(())
    }

    /// The paths rust-cache saves, in its order: a restore naming any other
    /// set computes another cache version and finds none of its entries. The
    /// target is the job's workspace's own (`inputs.workspace`).
    const RUST_CACHE_PATHS: &str = "for leaf in bin .crates.toml .crates2.json registry git; \
        do norm \"${home}/${leaf}\"; done; norm \"${root}/target\"";

    /// The target rust-cache saves for a job's workspace, the root's or a
    /// nested one's.
    const WORKSPACE_TARGET: &str = "root=\"${GITHUB_WORKSPACE}/${WORKSPACE}\"";

    /// The one save beside rust-cache's: the toolchain main installed (#1475),
    /// under the condition that keeps every other ref from writing it.
    const TOOLCHAIN_SAVE: &str = "      if: github.ref == 'refs/heads/main' && \
        steps.kept.outputs.key != '' && steps.baked.outputs.toolchain != 'true'\n      \
        uses: actions/cache/save@v6\n      with:\n        \
        path: ${{ steps.kept.outputs.path }}\n";

    /// What keeps a pull request whose lockfile moved off a cold build (ADR
    /// 0036): after rust-cache's step, a read-only restore of main's newest
    /// entry for the group, on a miss only, over rust-cache's own paths. Run
    /// 43311128730 walled at 312 s with it absent, and main's own run 53191320632
    /// at 566 s while main started empty (ADR 0137).
    fn base_build_problems(action: &str) -> Vec<String> {
        let mut problems = Vec::new();
        let builds = action.replacen(TOOLCHAIN_SAVE, "", 1);
        if builds.contains("uses: actions/cache@") || builds.contains("uses: actions/cache/save@") {
            problems.push("hosted-rust saves a second cache beside rust-cache".to_owned());
        }
        let (Some(cache), Some(base)) = (
            action.find("id: rust-cache\n"),
            // By its id: the workspace layer (ADR 0128) is a second restore.
            action.find("id: base-build\n      uses: actions/cache/restore@"),
        ) else {
            problems.push("hosted-rust restores no base build after rust-cache".to_owned());
            return problems;
        };
        if base < cache {
            problems.push("hosted-rust restores its base build before rust-cache".to_owned());
        }
        if !action.contains(
            "steps.rust-cache.outputs.cache-hit != 'true' && (github.ref != 'refs/heads/main' || (github.workflow == 'ci' && startsWith(steps.pin.outputs.toolchain, 'nightly-') && steps.warm.outputs.toolchain == ''))",
        ) {
            problems.push(
                "hosted-rust restores a base build where rust-cache already hit, or where main could not trim it"
                    .to_owned(),
            );
        }
        if !action.contains(
            "BASE_SHA: ${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha || github.event.before || '' }}\n",
        ) {
            problems.push("hosted-rust reads no lockfile of the commit a run builds on".to_owned());
        }
        if ["also-cache", "also-cache-2"].iter().any(|second| {
            !action.contains(&format!(
                "v0-rust-${{{{ inputs.{second} }}}}-kache-${{{{ steps.deps-key.outputs.also }}}}-\n"
            ))
        }) {
            problems.push("main may read a second build of an older lockfile".to_owned());
        }
        if !action.contains(RUST_CACHE_PATHS) || !action.contains(WORKSPACE_TARGET) {
            problems.push("hosted-rust's base build names other paths than rust-cache".to_owned());
        }
        // Main's kache build of this same lock first, then its build from
        // before kache (ADR 0086), then the group's newest of each.
        if !action.contains(
            "restore-keys: |\n          v0-rust-${{ inputs.cache-key }}-kache-${{ steps.deps-key.outputs.base }}-\n          v0-rust-${{ inputs.cache-key }}-${{ steps.deps-key.outputs.base }}-\n",
        ) {
            problems.push(
                "hosted-rust's base build does not look for main's entry of its own build first"
                    .to_owned(),
            );
        }
        if !action.contains("\n          v0-rust-${{ inputs.cache-key }}-\n") {
            problems.push("hosted-rust's base build is not main's entry for its group".to_owned());
        }
        if !action.contains("lock=\"${WORKSPACE}/Cargo.lock\"\n        hash=\"$(key \"${lock}\")\"")
            || !action.contains("base=\"$(key \"${base_lock}\")\"")
        {
            problems.push("hosted-rust keys main's entry by another hash than its own".to_owned());
        }
        problems
    }

    /// The committed action holds the base build, and each way of losing it
    /// is named on its own.
    #[test]
    fn a_moved_lockfile_restores_mains_nearest_build() -> TestResult {
        let action =
            std::fs::read_to_string(root().join(".github/actions/hosted-rust/action.yml"))?;
        assert_eq!(base_build_problems(&action), Vec::<String>::new());
        let controls = [
            (
                "      id: base-build\n      uses: actions/cache/restore@v6\n",
                "      id: base-build\n",
                "hosted-rust restores no base build after rust-cache",
            ),
            (
                " && steps.rust-cache.outputs.cache-hit != 'true'",
                "",
                "hosted-rust restores a base build where rust-cache already hit, or where main could not trim it",
            ),
            (
                " || github.event.before",
                "",
                "hosted-rust reads no lockfile of the commit a run builds on",
            ),
            (
                "inputs.also-cache-2 }}-kache-${{ steps.deps-key.outputs.also }}",
                "inputs.also-cache-2 }}-kache-${{ steps.deps-key.outputs.base }}",
                "main may read a second build of an older lockfile",
            ),
            (
                "github.workflow == 'ci' && ",
                "",
                "hosted-rust restores a base build where rust-cache already hit, or where main could not trim it",
            ),
            (
                "startsWith(steps.pin.outputs.toolchain, 'nightly-') && ",
                "",
                "hosted-rust restores a base build where rust-cache already hit, or where main could not trim it",
            ),
            (
                "registry git; do",
                "git registry; do",
                "hosted-rust's base build names other paths than rust-cache",
            ),
            // Run 45426215266: the bench's own target was never cached.
            (
                "root=\"${GITHUB_WORKSPACE}/${WORKSPACE}\"",
                "root=\"${GITHUB_WORKSPACE}\"",
                "hosted-rust's base build names other paths than rust-cache",
            ),
            (
                "hash=\"$(key \"${lock}\")\"",
                "hash=\"$(key Cargo.lock)\"",
                "hosted-rust keys main's entry by another hash than its own",
            ),
            // Run 45084656634: the group's newest entry was another job's
            // build, and every workspace slice compiled its 217 crates.
            (
                "          v0-rust-${{ inputs.cache-key }}-${{ steps.deps-key.outputs.base }}-\n",
                "",
                "hosted-rust's base build does not look for main's entry of its own build first",
            ),
            (
                "          v0-rust-${{ inputs.cache-key }}-kache-${{ steps.deps-key.outputs.base }}-\n",
                "",
                "hosted-rust's base build does not look for main's entry of its own build first",
            ),
            (
                "\n          v0-rust-${{ inputs.cache-key }}-\n",
                "\n          v0-rust-\n",
                "hosted-rust's base build is not main's entry for its group",
            ),
            (
                "base=\"$(key \"${base_lock}\")\"",
                "base=\"$(key Cargo.lock)\"",
                "hosted-rust keys main's entry by another hash than its own",
            ),
            (
                "uses: actions/cache/restore@v6",
                "uses: actions/cache@v6",
                "hosted-rust saves a second cache beside rust-cache",
            ),
            (
                "if: github.ref == 'refs/heads/main' && steps.kept.outputs.key",
                "if: steps.kept.outputs.key",
                "hosted-rust saves a second cache beside rust-cache",
            ),
        ];
        for (from, to, named) in controls {
            let broken = action.replacen(from, to, 1);
            assert_ne!(
                broken, action,
                "the text the control mutates must exist: {from}"
            );
            assert!(
                base_build_problems(&broken)
                    .iter()
                    .any(|problem| problem == named),
                "{named}: {:?}",
                base_build_problems(&broken)
            );
        }
        Ok(())
    }

    /// The `it` group rows share one dependency build (ADR 0037). A group cfg
    /// in RUSTFLAGS reaches every dependency, and the 11 Linux rows saved 11
    /// copies of one build: 18.3 GB on main past the 10 GB cap, whose LRU
    /// eviction dropped logical_ci's entry (run 43340940282).
    fn group_build_problems(ci: &str) -> Vec<String> {
        let mut problems = Vec::new();
        if ci.lines().any(|line| {
            line.trim_start()
                .strip_prefix("RUSTFLAGS:")
                .is_some_and(|flags| flags.contains("lwc_it_group"))
        }) {
            problems.push("ci.yml sets the it group cfg in RUSTFLAGS".to_owned());
        }
        if !ci.contains("cache-key: ${{ matrix.it_group && 'bot-it' || matrix.archive }}") {
            problems.push("ci.yml keys each Linux it group to its own entry".to_owned());
        }
        let wrapped_runs = ci
            .matches(
                "        env:\n          RUSTC_WORKSPACE_WRAPPER: ${{ env.RUST_IT_GROUP_RUSTC }}\n        run: cargo nextest run ${NEXTEST_BUILD:--p lgwks_runtime --all-targets",
            )
            .count();
        if !ci.contains("RUST_IT_GROUP_RUSTC: ${{ matrix.it_group && '/tmp/it-group-rustc' || '' }}")
            || !ci.contains(
                "then rustc --edition 2024 -O -o \"$RUST_IT_GROUP_RUSTC\" scripts/it_group_rustc.rs; fi",
            )
            || wrapped_runs != 1
        {
            problems.push("ci.yml's Linux it group rows build without the group wrapper".to_owned());
        }
        problems
    }

    /// The committed ci.yml shares the group build, and each way of losing
    /// it is named.
    #[test]
    fn the_it_group_rows_share_one_dependency_build() -> TestResult {
        let ci = std::fs::read_to_string(root().join(WORKFLOW_REL))?;
        assert_eq!(group_build_problems(&ci), Vec::<String>::new());
        let controls = [
            (
                "      LWC_IT_GROUP: ${{ matrix.it_group }}\n",
                "      RUSTFLAGS: ${{ matrix.it_group && format('--cfg lwc_it_group --cfg lwc_it_group=\"{0}\"', matrix.it_group) || '' }}\n",
                "ci.yml sets the it group cfg in RUSTFLAGS",
            ),
            (
                "cache-key: ${{ matrix.it_group && 'bot-it' || matrix.archive }}",
                "cache-key: ${{ matrix.archive }}",
                "ci.yml keys each Linux it group to its own entry",
            ),
            (
                "then rustc --edition 2024 -O -o \"$RUST_IT_GROUP_RUSTC\" scripts/it_group_rustc.rs; fi",
                "then true; fi",
                "ci.yml's Linux it group rows build without the group wrapper",
            ),
            (
                "        env:\n          RUSTC_WORKSPACE_WRAPPER: ${{ env.RUST_IT_GROUP_RUSTC }}\n        run: cargo nextest run ${NEXTEST_BUILD:--p lgwks_runtime --all-targets",
                "        run: cargo nextest run ${NEXTEST_BUILD:--p lgwks_runtime --all-targets",
                "ci.yml's Linux it group rows build without the group wrapper",
            ),
        ];
        for (from, to, named) in controls {
            let broken = ci.replacen(from, to, 1);
            assert_ne!(
                broken, ci,
                "the text the control mutates must exist: {from}"
            );
            assert_eq!(
                group_build_problems(&broken),
                vec![named.to_owned()],
                "{named}"
            );
        }
        Ok(())
    }

    /// The value of `field = "…"` of the lane `id` in the lane table, with no
    /// escape in it.
    fn lane_field<'a>(lanes: &'a str, id: &str, field: &str) -> Option<&'a str> {
        let (_, lane) = lanes.split_once(&format!("\nid = \"{id}\"\n"))?;
        let lane = lane.split("[[lane]]").next()?;
        let start = format!("{field} = \"");
        lane.lines()
            .find_map(|line| line.strip_prefix(start.as_str())?.strip_suffix('"'))
    }

    /// No step of ci.yml runs lane `windows-sandbox`, so rule 1 cannot compare it:
    /// the workflow that runs it carries the lane's command as its last step.
    #[test]
    fn the_sandbox_workflow_runs_its_lanes_command() -> TestResult {
        let lanes = std::fs::read_to_string(root().join(MANIFEST_REL))?;
        let workflow =
            std::fs::read_to_string(root().join(".github/workflows/windows-sandbox.yml"))?;
        let command = lane_field(&lanes, "windows-sandbox", "command")
            .ok_or("no lane `windows-sandbox` with a command")?;
        assert!(
            command.starts_with("cargo nextest run "),
            "the lane was read: {command}"
        );
        assert_eq!(
            workflow.trim_end().lines().last().map(str::trim),
            Some(format!("run: {command}").as_str()),
            "windows-sandbox.yml runs another command than its lane"
        );
        Ok(())
    }
}
