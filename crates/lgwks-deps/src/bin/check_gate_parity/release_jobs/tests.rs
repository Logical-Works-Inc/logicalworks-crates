use super::{job_block, release_job_problems};
use crate::lanes::{Manifest, read_manifest};
use crate::pins::pin_problems;

/// Both rules over one workflow, as `committed_problems` runs them.
fn problems(manifest: &Manifest, name: &str, text: &str) -> Vec<String> {
    let mut found = pin_problems(manifest, name, text);
    found.extend(release_job_problems(manifest, name, text, &entries()));
    found
}

/// The names at a test repository's root.
fn entries() -> Vec<String> {
    [
        "crates",
        "docs",
        "bench",
        ".git",
        ".github",
        "scripts",
        "target",
        "Cargo.toml",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// A release job may name only the trees the gate reads and the build's output:
/// a repository path past them, however spelled (relative, under the workspace
/// variable or expression, behind `cd`, `working-directory`, `BASH_ENV`, a
/// matrix value or a checkout's `path`, split by quotes, `..`, a glob or a
/// brace), and a name built at run time (`$(..)`, a backtick, any variable but
/// the runner's own) is refused, in a step and in the workflow's top-level
/// `env:` or `defaults:`. The runner's variables, `/dev/null`, a step's name and
/// a hosted-rust input pass.
#[test]
fn a_release_job_names_only_the_trees_the_gate_reads() {
    let steps = [
        "      - run: bash crates/x/doc.sh\n",
        "      - run: ./crates/x.sh\n",
        "      - run: $GITHUB_WORKSPACE/crates/x.sh\n",
        "      - run: ${{ github.workspace }}/crates/x.sh\n",
        "      - run: cd crates && ./doc.sh\n",
        "      - run: ./doc.sh\n        working-directory: crates/x\n",
        "      - run: x\n        env:\n          BASH_ENV: crates/x.sh\n",
        "      - run: bash .github/workflows/x.sh\n",
        "      - run: bash .github/actions/../workflows/x.sh\n",
        "      - run: bash scripts/../crates/x.sh\n",
        "      - run: bash crat'es'/x.sh\n",
        "      - run: bash \"cra\"tes/x.sh\n",
        "      - run: bash c*s/x.sh\n",
        "      - run: bash [c]rates/x.sh\n",
        "      - run: bash {c,}rates/x.sh\n",
        "      - run: d=x; bash $d/doc.sh\n",
        "      - run: bash ${D}/doc.sh\n",
        "      - run: bash $(printf cr)ates/x.sh\n",
        "      - run: bash `printf cr`ates/x.sh\n",
        "      - run: |\n          echo\n          bash crates/x.sh\n",
        "      - run: >\n          bash\n          crates/x.sh\n",
        "      - run: bash .git/hooks/x\n",
        "      - uses: actions/checkout@v6\n        with:\n          path: crates\n",
        "      - run: cargo doc # ok\n        shell: bash crates/x.sh {0}\n",
    ];
    let mut texts: Vec<String> = steps.iter().map(|step| before_proof(step)).collect();
    texts.push(GOOD.replace(
        "      A: b\n",
        "      A: b\n    strategy:\n      matrix:\n        file: [crates/x.sh]\n",
    ));
    for text in &texts {
        let found = refused(text);
        assert!(
            found
                .iter()
                .any(|problem| problem.starts_with("ci.yml job \"ship\" names {")
                    && problem.contains("a file the gate never read")),
            "{text}\n{found:?}"
        );
    }
    for top in [
        "env:\n  BASH_ENV: crates/x.sh\n",
        "defaults:\n  run:\n    working-directory: crates\n",
        "env:\n  X: ${{ format('{0}/x', 'crates') }}\n",
    ] {
        let text = format!("{top}{GOOD}");
        let found = refused(&text);
        assert!(
            found
                .iter()
                .any(|problem| problem.starts_with("ci.yml names {")
                    && problem.contains("top-level `env:` or `defaults:`")),
            "{text}\n{found:?}"
        );
        let other = problems(&read_manifest(MANIFEST), "pages.yml", &text);
        assert!(
            other.iter().all(|problem| !problem.contains("top-level")),
            "{other:?}"
        );
    }
    let passing = [
        "      - run: ./scripts/x.sh all-features\n",
        "      - run: cargo run -- target/site >/dev/null 2>&1\n",
        "      - name: Is crates/x published?\n        run: echo \"x=1\" >> \"$GITHUB_OUTPUT\"\n",
        "      - run: gh api \"repos/${GITHUB_REPOSITORY}/pages\" -q .x # crates\n",
        "      - run: ./.github/actions/x/run.sh ${{ matrix.lane }} \"$RUNNER_TEMP\"\n",
        "      - uses: actions/upload-pages-artifact@v5\n        with:\n          path: target/site\n",
    ];
    for step in passing {
        assert_eq!(refused(&before_proof(step)), Vec::<String>::new(), "{step}");
    }
    let matrix = GOOD.replace(
        "      A: b\n",
        "      A: b\n    strategy:\n      matrix:\n        lane: [all-features, default]\n",
    );
    assert_eq!(refused(&matrix), Vec::<String>::new());
}

const MANIFEST: &str = "[toolchain]\nrelease = \"1.2.3\"\nrelease_jobs = [\"ci.yml ship\"]\n";

/// The problems of `text` as the release job `ship` of `ci.yml`.
fn refused(text: &str) -> Vec<String> {
    problems(&read_manifest(MANIFEST), "ci.yml", text)
}

/// The proof step that ends a release job's build, pinned with single quotes so
/// a replace of the hosted-rust pin never touches it.
const PROOF: &str =
    "      - uses: ./.github/actions/one-toolchain\n        with:\n          toolchain: '1.2.3'\n";

/// A release job with its one hosted-rust step pinning the release, its build,
/// and its one proof step.
const GOOD: &str = "jobs:\n  ship:\n    env:\n      A: b\n    steps:\n      - uses: actions/checkout@v6\n\
                    \x20       with:\n          fetch-depth: 1\n      - name: Pin\n\
                    \x20       uses: ./.github/actions/hosted-rust\n        with:\n\
                    \x20         toolchain: \"1.2.3\"\n          cache-key: docs\n      - run: cargo doc\n\
                    \x20     - uses: ./.github/actions/one-toolchain\n        with:\n          toolchain: '1.2.3'\n\
                    \x20 other:\n    steps: []\n";

const UNPINNED: &str = "ci.yml job \"ship\" runs a hosted-rust step whose own `with:` does not \
                        pin toolchain.release \"1.2.3\", so it builds the release's proof on the nightly";

/// `GOOD` with `step` written right after its proof.
fn after_proof(step: &str) -> String {
    GOOD.replace(PROOF, &format!("{PROOF}{step}"))
}

/// `GOOD` with `step` written between its build and its proof.
fn before_proof(step: &str) -> String {
    GOOD.replace(PROOF, &format!("{step}{PROOF}"))
}

/// A job's block ends at the next job, and a missing job is `None`.
#[test]
fn a_job_block_ends_at_the_next_job() {
    let text = "jobs:\n  ship:\n    steps:\n      - run: a\n\n  next:\n    steps: []\n";
    assert_eq!(
        job_block(text, "ship"),
        Some(vec!["    steps:", "      - run: a", ""])
    );
    assert_eq!(job_block(text, "gone"), None);
}

/// A release job that loses its pin, a pin of the nightly in any job, and a
/// release job the workflow lacks are each refused by name.
#[test]
fn a_release_job_without_its_pin_is_refused() {
    let manifest = read_manifest(MANIFEST);
    assert!(GOOD.contains(PROOF));
    assert_eq!(problems(&manifest, "ci.yml", GOOD), Vec::<String>::new());
    let lost = GOOD.replace("          toolchain: \"1.2.3\"\n", "");
    assert_eq!(problems(&manifest, "ci.yml", &lost), [UNPINNED]);
    let nightly = GOOD.replace(
        "other:\n    steps: []",
        "other:\n    with:\n      toolchain: nightly-2026-01-01",
    );
    assert_eq!(
        problems(&manifest, "ci.yml", &nightly),
        [
            "ci.yml pins {\"nightly-2026-01-01\"}, but a workflow may pin only toolchain.release \
          \"1.2.3\"; the nightly is named in rust-toolchain.toml alone"
        ]
    );
    assert_eq!(
        problems(&manifest, "ci.yml", "jobs:\n  other: {}\n"),
        ["ci.yml has no single job \"ship\" under one `jobs:` key, which release_jobs names"]
    );
    for twice in [
        "jobs:\n  ship:\n    steps: []\n  ship:\n    steps: []\n",
        "jobs:\n  ship:\n    steps: []\njobs:\n  ship:\n    steps: []\n",
    ] {
        assert_eq!(
            problems(&manifest, "ci.yml", twice),
            ["ci.yml has no single job \"ship\" under one `jobs:` key, which release_jobs names"],
            "{twice}"
        );
    }
    assert_eq!(
        problems(&manifest, "pages.yml", &lost),
        Vec::<String>::new()
    );
}

/// The pin counts only in the hosted-rust step's own `with:`: one moved to
/// another step, to the step's or the job's `env:`, under a `with:` that opens
/// the step, inside a block scalar, behind a nested `with:` in a block scalar,
/// or a second hosted-rust step with none
/// (however its `uses:` is commented) leaves an input that resolves to the nightly.
#[test]
fn a_release_pin_counts_only_in_the_hosted_rust_with() {
    let pin = "          toolchain: \"1.2.3\"\n";
    let lost = GOOD.replace(pin, "");
    let elsewhere = [
        lost.replace("          fetch-depth: 1\n", &format!("          fetch-depth: 1\n{pin}")),
        lost.replace("      A: b\n", "      A: b\n      toolchain: \"1.2.3\"\n"),
        lost.replace(
            "        with:\n          cache-key",
            "        env:\n          toolchain: \"1.2.3\"\n        with:\n          cache-key",
        ),
        GOOD.replace(
            "      - run: cargo doc\n",
            "      - uses: ./.github/actions/hosted-rust\n        with:\n          cache-key: x\n      - run: cargo doc\n",
        ),
        GOOD.replace("          toolchain: \"1.2.3\"", "          toolchain: \"1.2.4\""),
        GOOD.replace(
            "      - name: Pin\n        uses: ./.github/actions/hosted-rust\n        with:\n\
             \x20         toolchain: \"1.2.3\"\n          cache-key: docs\n",
            "      - with:\n          cache-key: docs\n        env:\n          toolchain: \"1.2.3\"\n\
             \x20       uses: ./.github/actions/hosted-rust\n",
        ),
        lost.replace("          cache-key: docs\n", "          cache-key: |\n            toolchain: \"1.2.3\"\n"),
        GOOD.replace(
            "      - run: cargo doc\n",
            "      - uses: ./.github/actions/hosted-rust # note\n        with:\n          cache-key: x\n\
             \x20     - run: cargo doc\n",
        ),
        lost.replace(
            "        with:\n          cache-key: docs\n",
            "        env:\n          NOTE: |\n            with:\n              toolchain: \"1.2.3\"\n\
             \x20       with:\n          cache-key: docs\n",
        ),
        lost.replace("cache-key: docs", "cache-key: \"docs,toolchain: 1.2.3\""),
        lost.replace("cache-key: docs", "cache-key: \"docs{toolchain: 1.2.3\""),
        lost.replace(
            "        with:\n          cache-key: docs\n",
            "        with: { cache-key: \"a,toolchain: 1.2.3\" }\n",
        ),
    ];
    for (case, text) in elsewhere.iter().enumerate() {
        assert!(
            refused(text).iter().any(|problem| problem == UNPINNED),
            "case {case} must be refused: {text}"
        );
    }
    let quoted = GOOD.replace(
        "      - run: cargo doc\n",
        "      - run: cargo doc\n        env:\n          NOTE: |\n\
         \x20           uses: ./.github/actions/hosted-rust\n",
    );
    assert_eq!(
        refused(&quoted),
        Vec::<String>::new(),
        "a `uses:` inside a block scalar is text, not the step's own key"
    );
    let no_step = GOOD.replace(
        "./.github/actions/hosted-rust",
        "dtolnay/rust-toolchain@stable",
    );
    let found = refused(&no_step);
    assert_eq!(
        found.first().map(String::as_str),
        Some(
            "ci.yml job \"ship\" runs no hosted-rust step, so nothing pins toolchain.release \"1.2.3\""
        )
    );
    // Only hosted-rust's `with:` is exempt, so the replaced step's
    // `cache-key: docs` now names a tree the gate never reads.
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("uses {\"dtolnay/rust-toolchain@stable\"}")),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|problem| problem.starts_with("ci.yml job \"ship\" names {\"docs\"}")),
        "{found:?}"
    );
}

const NO_PROOF: &str = "ci.yml job \"ship\" runs 0 ./.github/actions/one-toolchain steps, and needs \
                        exactly one to prove that toolchain.release \"1.2.3\" alone built it";
const TWO_PROOFS: &str = "ci.yml job \"ship\" runs 2 ./.github/actions/one-toolchain steps, and needs \
                          exactly one to prove that toolchain.release \"1.2.3\" alone built it";
const SKIPPABLE: &str = "ci.yml job \"ship\" runs ./.github/actions/one-toolchain under `if:` or \
                         `continue-on-error:`, so its proof may never fail the job";
const WRONG_PROOF: &str = "ci.yml job \"ship\" runs a ./.github/actions/one-toolchain step whose own \
                           `with:` does not pin toolchain.release \"1.2.3\", so it proves another toolchain";
const LATE: &str = "ci.yml job \"ship\" runs a command or a hosted-rust step after \
                    ./.github/actions/one-toolchain, so that step builds past the proof";

/// A release job proves its build with exactly one unconditional proof step,
/// pinned to the release in its own `with:`, after which no step runs a command
/// or a hosted-rust. A report step after the proof, even under `if:`, passes.
#[test]
fn a_release_job_ends_in_one_proof_of_its_toolchain() {
    assert_eq!(refused(&GOOD.replace(PROOF, "")), [NO_PROOF]);
    assert_eq!(refused(&after_proof(PROOF)), [TWO_PROOFS]);
    for gate in [
        "        if: always()\n",
        "        continue-on-error: true\n",
    ] {
        let skippable = GOOD.replace(PROOF, &format!("{PROOF}{gate}"));
        assert_eq!(refused(&skippable), [SKIPPABLE], "{gate}");
    }
    let wrong = [
        GOOD.replace("toolchain: '1.2.3'", "toolchain: '1.2.4'"),
        GOOD.replace("toolchain: '1.2.3'", "toolchain: ${{ env.PIN }}"),
        GOOD.replace(PROOF, "      - uses: ./.github/actions/one-toolchain\n"),
        GOOD.replace(
            PROOF,
            "      - uses: ./.github/actions/one-toolchain\n        env:\n          toolchain: '1.2.3'\n",
        ),
        GOOD.replace(
            PROOF,
            "      - uses: ./.github/actions/one-toolchain\n        with:\n          toolchain: '1.2.3'\n\
             \x20         other: x\n          toolchain: '1.2.4'\n",
        ),
    ];
    for (case, text) in wrong.iter().enumerate() {
        assert!(
            refused(text).iter().any(|problem| problem == WRONG_PROOF),
            "case {case} must be refused: {text}"
        );
    }
    let late = [
        "      - run: cargo build\n",
        "      - name: Build\n        run: cargo build\n",
        "      - uses: ./.github/actions/hosted-rust\n        with:\n          toolchain: \"1.2.3\"\n",
    ];
    for step in late {
        assert!(
            refused(&after_proof(step))
                .iter()
                .any(|problem| problem == LATE),
            "{step}"
        );
    }
    let report =
        after_proof("      - uses: ./.github/actions/kache-report\n        if: ${{ always() }}\n");
    assert_eq!(refused(&report), Vec::<String>::new());
    let pages = after_proof(
        "      - uses: actions/configure-pages@v6\n      - uses: actions/upload-pages-artifact@v5\n\
         \x20       with:\n          path: site\n      - uses: actions/deploy-pages@v5\n        if: a\n",
    );
    assert_eq!(refused(&pages), Vec::<String>::new());
}

/// Any action outside the release set is refused by its full `uses:` value, a
/// name that only starts like a known one included; a known one at any ref passes.
#[test]
fn a_release_job_uses_only_known_actions() {
    for foreign in [
        "actions/cache@v4",
        "actions/checkout-evil@v1",
        "actions/checkout",
        "./.github/actions/hosted-rust-evil",
        "./.github/actions/one-toolchain/../evil",
        "docker://rust:1",
        "evil/actions/checkout@v1",
    ] {
        let text = before_proof(&format!("      - uses: {foreign}\n"));
        let wanted = format!("uses {{{foreign:?}}}");
        assert!(
            refused(&text)
                .iter()
                .any(|problem| problem.contains(&wanted)),
            "{foreign}: {:?}",
            refused(&text)
        );
    }
    let pinned = GOOD.replace("actions/checkout@v6", "actions/checkout@v7.0.1");
    assert_eq!(refused(&pinned), Vec::<String>::new());
}

/// A key the line reader cannot place is refused, whether in a step (quoted,
/// a flow mapping, an anchor, written twice, a bare `-` with its keys below, or
/// a line shallower than the step's keys) or in the job (`container:`,
/// `services:`, a job-level `uses:`, `continue-on-error:`).
#[test]
fn a_release_job_holds_plain_keys_alone() {
    let steps = [
        "      - \"run\": x\n",
        "      - 'uses': ./x\n",
        "      - {run: x}\n",
        "      - &a run: x\n",
        "      - *a\n",
        "      - run: x\n        run: y\n",
        "      - uses: ./.github/actions/kache-report\n        uses: ./x\n",
        "      -\n        run: x\n",
        "      - run: x\n     shell: sh\n",
        "      - run: x\n        <<: *a\n",
        "      - run: x\n        secrets: inherit\n",
    ];
    let jobs = [
        "    container: rust:1\n",
        "    services:\n      db:\n        image: x\n",
        "    uses: ./.github/workflows/x.yml\n",
        "    continue-on-error: true\n",
        "    \"steps\": []\n",
        "    defaults:\n      run:\n        shell: x\n",
    ];
    let mut texts: Vec<String> = steps.iter().map(|step| before_proof(step)).collect();
    texts.extend(
        jobs.iter()
            .map(|key| GOOD.replace("      A: b\n", &format!("      A: b\n{key}"))),
    );
    for text in texts {
        assert!(
            refused(&text)
                .iter()
                .any(|problem| problem.contains("holds a key outside the plain set")),
            "{text}"
        );
    }
}
