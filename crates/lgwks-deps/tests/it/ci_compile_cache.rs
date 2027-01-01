//! The compile cache of every hosted job (ADR 0086): rustc runs through kache,
//! whose one content-addressed store lives in GHCR.
//!
//! Source: the Director, 2026-11-24: "Crates NEEDS to use Kache". GitHub holds
//! 10 GiB of cache per repository, and the per-group rust-cache entries already
//! fill 9 GiB (ADR 0041), so the clippy, docs, timing and feature lanes save
//! nothing and compile cold on every pull request. kache keys each rustc output
//! by its inputs, so one entry serves every job that builds the same unit.
//! Requirement proved: every job that compiles reads that store, a pull request
//! never writes it, the binary is the checksum-pinned release, and each job
//! ends by flushing its uploads and printing its hit rate.

use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// The kache release the action installs. 2.3.0 forced every `merge_group`
/// build read-only whatever `KACHE_GITHUB_WRITES` said, so the queue uploaded
/// nothing (runs 50267775609 and 50273048504: "Uploaded 0 B"); 2.3.1 reads it.
const VERSION: &str = "2.3.1";

/// Each release asset and its SHA-256, from the release's own `.sha256` files.
const ASSETS: [(&str, &str); 6] = [
    (
        "kache-aarch64-unknown-linux-musl.tar.gz",
        "fdd3a658844ce57c391d23073d250e54a1fc164f291736c8d18775644438475f",
    ),
    (
        "kache-x86_64-unknown-linux-musl.tar.gz",
        "6f1ff3f9faf5a9bb0e38501c5bfe9ab5b4a980834f1c835d09ad5b0fdf9b6ab9",
    ),
    (
        "kache-aarch64-apple-darwin.tar.gz",
        "be22d302c40238b3a75f9695ad18022e5a3ae328300c274a1386c46ba0e6b8d1",
    ),
    (
        "kache-x86_64-apple-darwin.tar.gz",
        "6fba60e6d43ccdf44a7304504289548816f7201c9e913fed06879111dd35ccbf",
    ),
    (
        "kache-x86_64-pc-windows-msvc.zip",
        "daf0f08e3b624e77c8e85a92261d7be6f382596c43dc065e8aafc2fe6f1aedcb",
    ),
    (
        "kache-aarch64-pc-windows-msvc.zip",
        "c27cfe13fdbfcc1c3ee14b8ecdff0b981163fd040a9e55fe8c59aa247b7589c0",
    ),
];

/// The repository root.
fn repo() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// Each job of `text` with its body, a key two spaces under `jobs:`. The one
/// job reader of the workflow tests; `ci_changes` calls it too.
pub(crate) fn jobs(text: &str) -> Vec<(&str, String)> {
    let mut found: Vec<(&str, String)> = Vec::new();
    let mut in_jobs = false;
    for line in text.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_jobs = line == "jobs:";
            continue;
        }
        let key = line
            .strip_prefix("  ")
            .filter(|rest| !rest.starts_with([' ', '#']));
        match key.and_then(|rest| rest.strip_suffix(':')) {
            Some(id) if in_jobs => found.push((id, String::new())),
            _ => {
                if let Some(job) = found.last_mut() {
                    job.1.push_str(line);
                    job.1.push('\n');
                }
            }
        }
    }
    found
}

/// Every way the action, the report and the workflow can lose the cache, by
/// name. Empty means every compiling job reads the one store.
fn problems(action: &str, report: &str, workflow: &str) -> Vec<String> {
    let mut found = Vec::new();
    if action.contains("sccache") || workflow.contains("sccache") {
        found.push("a second compile cache, sccache, is still wired".to_owned());
    }
    if !action.contains(&format!("KACHE_VERSION: \"{VERSION}\"")) {
        found.push(format!("hosted-rust does not pin kache {VERSION}"));
    }
    for (asset, sum) in ASSETS {
        if !action.contains(&format!("asset={asset}; sum={sum}")) {
            found.push(format!("hosted-rust does not pin {asset} to its checksum"));
        }
    }
    // Each text a file must hold, and the problem its absence is.
    let required = [
        // Hashed from stdin: Git Bash printed `\` before a path's (run 45522616196).
        (
            action,
            "sha256sum < \"${dir}/${asset}\")\"; else got=\"$(shasum -a 256 < \"${dir}/${asset}\")\"; fi\n        got=\"${got%% *}\"\n        if [ \"${got}\" != \"${sum}\" ]; then",
            "hosted-rust runs a kache it never checked",
        ),
        (
            action,
            "echo \"RUSTC_WRAPPER=${bin}\"",
            "hosted-rust installs kache but never makes it the wrapper",
        ),
        // `cc` takes a wrapper named `kache` for C too: aws-lc's 343 files
        // took 300 s through it, and under 43 s without (issue 1481).
        (
            action,
            "        bin=\"${dir}/bin/rustc-kache\"\n",
            "every C file goes through kache, one process each",
        ),
        (
            action,
            "type = \"oci\"\n        repository = \"ghcr.io/logical-works-inc/kache-cache\"\n",
            "hosted-rust's kache has no shared store",
        ),
        // Run 45441661494: kache's layout advice left a marker file in each
        // test's TMPDIR, and the residue census failed 17 Linux rows.
        (
            action,
            "        storage_layout_advice = false\n",
            "kache leaves its layout-advice marker in a test's TMPDIR",
        ),
        (
            action,
            "case \"${PARTITION:-}\" in \"\" | *:1/*) slice=first ;; *) slice=later ;; esac\n          if [ \"${GITHUB_EVENT_NAME}\" = pull_request ] || [ \"${slice}\" = later ]; then\n            echo \"KACHE_REMOTE_READONLY=1\"\n          else\n            echo \"KACHE_S3_CONCURRENCY=4\"\n          fi\n",
            "a pull request or a repeated slice can write the shared store",
        ),
        (
            action,
            "echo \"KACHE_GITHUB_WRITES=merge_group\"",
            "the merge queue cannot write the shared store",
        ),
        // Run 45504674831: 125 s against 76 s for 8 crates (hosted-rust).
        (
            action,
            "echo \"KACHE_SCHEDULER=0\"",
            "kache's scheduler halves the one build a hosted job runs",
        ),
        // Run 45471907504: a pull request restored main's build from before
        // kache, then compiled 399 of 399 crates through the empty store.
        (
            action,
            "shared-key: ${{ inputs.cache-key }}-kache-${{ steps.deps-key.outputs.hash }}\n",
            "a build compiled through kache is not marked as one",
        ),
        (
            action,
            "if [ \"${EXACT}\" != true ] && [ -n \"${BASE}\" ] && [[ \"${BASE}\" != *-kache-* ]]; then",
            "kache runs in front of a build it did not compile, or is off where it did",
        ),
        (
            report,
            "\"${kache}\" daemon stop",
            "a job ends before kache's uploads drain",
        ),
        (
            report,
            "if ! \"${kache}\" stats --full --since 6h; then\n          echo \"::warning::kache stats failed\"\n        fi\n",
            "a job never prints its hit rate",
        ),
        (
            report,
            "{ grep -iE 'warn|error' \"${log}\" || true; } | tail -n 40",
            "a job never says why kache's remote failed",
        ),
        (
            workflow,
            "permissions:\n  contents: read\n  packages: write\n",
            "the workflow's token cannot write the shared store",
        ),
    ];
    for (text, needle, problem) in required {
        if !text.contains(needle) {
            found.push(problem.to_owned());
        }
    }
    // Run 45441661494: `stats` after the stop started a second daemon.
    if report.find("daemon stop") < report.rfind("\"${kache}\" stats") {
        found.push("the report starts a daemon after it drained the first".to_owned());
    }
    found.extend(job_problems(workflow));
    found
}

/// Each compiling job of `workflow` that skips the report or narrows its token.
fn job_problems(workflow: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (id, body) in jobs(workflow) {
        // A job that turns kache off starts no daemon, so it has no cache to report. One that
        // takes the workspace layer or a second build still ends in the report: it saves the
        // layer and puts the job's own build back.
        let ends_in_report =
            body.contains("workspace-cache: \"true\"") || body.contains("also-cache: ");
        if !body.contains("uses: ./.github/actions/hosted-rust")
            || (body.contains("kache: \"false\"") && !ends_in_report)
        {
            continue;
        }
        if !body.contains(
            "      - name: Upload the compile cache\n        if: ${{ always() }}\n        uses: ./.github/actions/kache-report\n",
        ) {
            found.push(format!("job {id} compiles but never reports its cache"));
        }
        if body.contains("    permissions:\n") && !body.contains("      packages: write\n") {
            found.push(format!("job {id} narrows its token below the shared store"));
        }
    }
    found
}

/// Each way of losing decisions 1 to 3: the file, the text a careless edit
/// replaces, what it leaves, and the problem [`problems`] must name.
const CONTROLS: [(&str, &str, &str, &str); 20] = [
    (
        "action",
        "bin=\"${dir}/bin/rustc-kache\"",
        "bin=\"${dir}/bin/kache\"",
        "every C file goes through kache, one process each",
    ),
    (
        "report",
        "grep -iE 'warn|error'",
        "grep -iE 'never'",
        "a job never says why kache's remote failed",
    ),
    (
        "action",
        "sha256sum < \"${dir}/${asset}\"",
        "sha256sum \"${dir}/${asset}\"",
        "hosted-rust runs a kache it never checked",
    ),
    (
        "action",
        "KACHE_VERSION: \"2.3.1\"",
        "KACHE_VERSION: \"2.3.0\"",
        "hosted-rust does not pin kache 2.3.1",
    ),
    (
        "action",
        "if [ \"${got}\" != \"${sum}\" ]; then",
        "if false; then",
        "hosted-rust runs a kache it never checked",
    ),
    (
        "action",
        "fdd3a658844ce57c391d23073d250e54a1fc164f291736c8d18775644438475f",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "hosted-rust does not pin kache-aarch64-unknown-linux-musl.tar.gz to its checksum",
    ),
    (
        "action",
        "[ \"${GITHUB_EVENT_NAME}\" = pull_request ] || ",
        "",
        "a pull request or a repeated slice can write the shared store",
    ),
    (
        "action",
        "*) slice=later ;;",
        "*) slice=first ;;",
        "a pull request or a repeated slice can write the shared store",
    ),
    (
        "action",
        "echo \"KACHE_S3_CONCURRENCY=4\"",
        "echo \"KACHE_S3_CONCURRENCY=1\"",
        "a pull request or a repeated slice can write the shared store",
    ),
    (
        "action",
        "echo \"KACHE_SCHEDULER=0\"",
        "",
        "kache's scheduler halves the one build a hosted job runs",
    ),
    (
        "action",
        "        storage_layout_advice = false\n",
        "",
        "kache leaves its layout-advice marker in a test's TMPDIR",
    ),
    (
        "action",
        "-kache-${{ steps.deps-key.outputs.hash }}",
        "-${{ steps.deps-key.outputs.hash }}",
        "a build compiled through kache is not marked as one",
    ),
    (
        "action",
        " && [[ \"${BASE}\" != *-kache-* ]]",
        "",
        "kache runs in front of a build it did not compile, or is off where it did",
    ),
    (
        "action",
        "[ \"${EXACT}\" != true ] && ",
        "",
        "kache runs in front of a build it did not compile, or is off where it did",
    ),
    (
        "report",
        "\"${kache}\" daemon stop",
        "true",
        "a job ends before kache's uploads drain",
    ),
    (
        "report",
        "        if ! \"${kache}\" stats --full --since 6h; then",
        "        \"${kache}\" daemon stop\n        if ! \"${kache}\" stats --full --since 6h; then",
        "the report starts a daemon after it drained the first",
    ),
    (
        "workflow",
        "  contents: read\n  packages: write\n",
        "  contents: read\n",
        "the workflow's token cannot write the shared store",
    ),
    (
        "workflow",
        "      - name: Upload the compile cache\n        if: ${{ always() }}\n        uses: ./.github/actions/kache-report\n",
        "",
        "job tests_linux compiles but never reports its cache",
    ),
    (
        "workflow",
        "          # 48147507208, ADR 0115.\n          kache: \"false\"\n",
        "",
        "job clippy compiles but never reports its cache",
    ),
    (
        "workflow",
        "sim_review_path t03_non_yielding\"\n      - name: Upload the compile cache\n        if: ${{ always() }}\n        uses: ./.github/actions/kache-report\n",
        "sim_review_path t03_non_yielding\"\n",
        "job workspace_all_targets compiles but never reports its cache",
    ),
];

#[test]
fn every_compiling_job_compiles_through_kache() -> TestResult {
    let action = fs::read_to_string(repo().join(".github/actions/hosted-rust/action.yml"))?;
    let report = fs::read_to_string(repo().join(".github/actions/kache-report/action.yml"))?;
    let workflow = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    assert_eq!(problems(&action, &report, &workflow), Vec::<String>::new());
    for (file, from, to, named) in CONTROLS {
        let (mut broken_action, mut broken_report, mut broken_workflow) =
            (action.clone(), report.clone(), workflow.clone());
        let text = match file {
            "action" => &mut broken_action,
            "report" => &mut broken_report,
            _ => &mut broken_workflow,
        };
        let changed = text.replacen(from, to, 1);
        assert_ne!(
            &changed, text,
            "the text the control mutates must exist: {from}"
        );
        *text = changed;
        let said = problems(&broken_action, &broken_report, &broken_workflow);
        assert!(
            said.iter().any(|problem| problem == named),
            "{named}: {said:?}"
        );
    }
    Ok(())
}

/// Each job that builds every target and then runs nextest in another profile,
/// which compiles its whole closure a second time.
fn twice_compiled(workflow: &str) -> Vec<&str> {
    jobs(workflow)
        .into_iter()
        .filter(|job| {
            let body = &job.1;
            body.lines()
                .any(|line| line.contains("cargo build") && line.contains("--all-targets"))
                && body.lines().any(|line| {
                    line.contains("cargo nextest run") && !line.contains("--cargo-profile dev")
                })
        })
        .map(|job| job.0)
        .collect()
}

#[test]
fn a_job_that_builds_then_tests_compiles_its_closure_once() -> TestResult {
    // Run 49616998679: the GPU job built gpui in 140 s, then nextest rebuilt the
    // closure at the test profile's opt-level 3 for 392 s on macOS, 593 s on Windows.
    let workflow = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    assert_eq!(twice_compiled(&workflow), Vec::<&str>::new());
    let reused = "cargo nextest run --locked -p lgwks_gpu --cargo-profile dev";
    let broken = workflow.replacen(reused, "cargo nextest run --locked -p lgwks_gpu", 1);
    assert_ne!(broken, workflow, "the control must find: {reused}");
    assert_eq!(twice_compiled(&broken), ["gpu-native"]);
    Ok(())
}

/// Each build that passes 150 s cold: the text of the step that starts it, and the
/// cache main saves for it.
const LONG_BUILDS: [(&str, &str); 12] = [
    ("--features ml-candle,ml-tokenizers", "storefront-ml"),
    ("cargo build --locked -p lgwks_gpu", "gpu-native"),
    ("cargo test --workspace --doc --locked", "gate"),
    (
        "cargo test --workspace --all-targets --locked",
        "all-targets",
    ),
    ("--lane docsrs-metadata", "feature-docs.rs"),
    ("--features lang-bash,lang-c,", "feature-lgwks-ast"),
    ("--test process_job --test it", "process-windows-dev"),
    ("--test storefront_consumers", "${{ matrix.part }}"),
    (
        "-p lgwks_auth -p lgwks_search -p lgwks_rag",
        "auth-search-rag",
    ),
    ("APPS_FILTER", "all-targets"),
    (
        "--features script,process,time,sync,ephemeral",
        "bot-saturation",
    ),
    (
        "--manifest-path bench/async/Cargo.toml --bin",
        "bench-async",
    ),
];

/// The value of `input` in `text`: every name an expression can choose, the `field` of the
/// matrix row `part` names, or the text as written.
fn named<'a>(text: &'a str, input: &str, field: &str, row: Option<&'a str>) -> Vec<&'a str> {
    let Some(value) = text
        .lines()
        .find_map(|line| line.trim().strip_prefix(input))
    else {
        return Vec::new();
    };
    if value.contains('\'') {
        value.split('\'').skip(1).step_by(2).collect()
    } else {
        let read = row
            .filter(|_| value.starts_with("${{ matrix."))
            .and_then(|row| row.split_once(field)?.1.split([',', ' ']).next());
        match read {
            Some(name) => vec![name],
            None => vec![value],
        }
    }
}

/// The build `target` holds at each step of `job` that runs `command`: the job's own, or
/// the one the nearest `use-build` above put there, which the job must have restored.
fn builds_held<'a>(job: &'a str, command: &str) -> Vec<Vec<&'a str>> {
    let mut placed: Option<Vec<&str>> = None;
    let mut found = Vec::new();
    for step in job.split("\n      - ") {
        let row = step
            .split_once("if: matrix.part == '")
            .and_then(|(_, rest)| rest.split_once('\''))
            .and_then(|(part, _)| {
                let head = format!("- {{ part: {part}, ");
                job.lines()
                    .find_map(|line| line.trim().strip_prefix(head.as_str()))
            });
        if step.starts_with("uses: ./.github/actions/use-build") {
            let key = named(step, "build: ", "", None);
            let read: Vec<&str> = ["also-cache: ", "also-cache-2: "]
                .iter()
                .flat_map(|input| named(job, input, "also: ", row))
                .collect();
            placed = (key != ["own"])
                .then(|| key.into_iter().filter(|name| read.contains(name)).collect());
        } else if step.contains(command) {
            found.push(match placed {
                Some(ref held) => held.clone(),
                None => named(job, "cache-key: ", "cache: ", row),
            });
        }
    }
    found
}

/// Each long build that starts cold: no step runs it, or it starts from another's cache.
fn cold_builds(workflow: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (command, cache) in LONG_BUILDS {
        let mut run = false;
        for (id, body) in jobs(workflow) {
            for held in builds_held(&body, command) {
                run = true;
                if !held.contains(&cache) {
                    found.push(format!("{id} builds for {cache} and holds {held:?}"));
                }
            }
        }
        if !run {
            found.push(format!("no job builds for {cache}"));
        }
    }
    found
}

/// Source: run 51218442737. Four merged jobs ran 324 to 339 s, each on one build
/// that started cold: a renamed key, or a second build beside the one whose cache
/// the job restores, which is never saved again once it matches. Requirement
/// proved: each build past 150 s cold runs where its own cache is restored, and
/// both ways of losing that are named.
#[test]
fn a_long_build_runs_in_the_job_that_restores_its_cache() -> TestResult {
    let workflow = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    assert_eq!(cold_builds(&workflow), Vec::<String>::new());
    for (from, to, named) in [
        (
            "also: feature-docs.rs }",
            "also: lints-docs.rs }",
            "lints builds for feature-docs.rs and holds []",
        ),
        (
            "          build: feature-docs.rs\n",
            "          build: own\n",
            "lints builds for feature-docs.rs and holds [\"feature-lgwks-ast\"]",
        ),
        (
            "cache-key: ${{ matrix.part }}\n",
            "cache-key: storefront\n",
            "storefront-matrix builds for ${{ matrix.part }} and holds [\"storefront\"]",
        ),
    ] {
        let broken = workflow.replacen(from, to, 1);
        assert_ne!(broken, workflow, "the control must find: {from}");
        let said = cold_builds(&broken);
        assert!(said.iter().any(|cause| cause == named), "{named}: {said:?}");
    }
    Ok(())
}

/// Source: runs 51257252674 and 51265442985. A kache hit is a download of about 1 s and
/// these jobs compile hundreds of units that take less: two target jobs took 381 s through
/// it and one took 122 s without. On for main alone it still put main's run at 369 s
/// (run 51293929522). Requirement proved: each command that nests or repeats small builds
/// runs in a job that reads no kache on any event.
#[test]
fn a_job_of_many_small_compiles_never_reads_kache() -> TestResult {
    const COMMANDS: [&str; 5] = [
        "APPS_FILTER",
        "./scripts/doc-lanes.sh",
        "--test storefront_consumers ",
        "--bin check-target-matrix",
        "cargo clippy --locked --manifest-path",
    ];
    const OFF: &str = "          kache: \"false\"\n";
    const OFF_BUT_ON_MAIN: &str =
        "          kache: ${{ github.event_name == 'push' && 'true' || 'false' }}\n";
    let through = |workflow: &str| -> Vec<String> {
        jobs(workflow)
            .into_iter()
            .filter(|job| COMMANDS.iter().any(|command| job.1.contains(command)))
            .filter(|job| !job.1.contains(OFF))
            .map(|(id, _)| id.to_owned())
            .collect()
    };
    let workflow = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    assert_eq!(through(&workflow), Vec::<String>::new());
    for on in ["", OFF_BUT_ON_MAIN] {
        assert_eq!(
            through(&workflow.replace(OFF, on)),
            [
                "workspace_all_targets",
                "docs",
                "storefront-matrix",
                "target-matrix",
                "lints"
            ],
            "{on:?}"
        );
    }
    Ok(())
}

/// Each second build a job restores and no step of it puts in place.
fn idle_builds(workflow: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (id, body) in jobs(workflow) {
        let mut read: Vec<&str> = body
            .split(", also: ")
            .skip(1)
            .filter_map(|rest| rest.split([',', ' ']).next())
            .collect();
        for input in ["also-cache: ", "also-cache-2: "] {
            read.extend(
                named(&body, input, "", None)
                    .into_iter()
                    .filter(|name| !name.contains("matrix.")),
            );
        }
        let used: Vec<&str> = body
            .lines()
            .filter_map(|line| line.trim().strip_prefix("build: "))
            .collect();
        for name in read {
            if !name.is_empty() && name != "pull_request" && !used.contains(&name) {
                found.push(format!("{id} restores {name} and never uses it"));
            }
        }
    }
    found
}

/// Source: run 51296348838. Two builds that only started a merged job stayed in use after main
/// held the job's own, 688 MiB past the cache budget, so the pruner deleted every workspace
/// build main saved and one job compiled its crates for 195 s. Requirement proved: a second
/// build a job restores is one a step of it puts in place, so none outlives its use.
#[test]
fn a_second_build_no_step_uses_is_not_restored() -> TestResult {
    let workflow = fs::read_to_string(repo().join(".github/workflows/ci.yml"))?;
    assert_eq!(idle_builds(&workflow), Vec::<String>::new());
    let mut named_idle = 0_u32;
    for line in workflow
        .lines()
        .filter(|line| line.trim().starts_with("build: "))
    {
        if line.trim() == "build: own" {
            continue;
        }
        let broken = workflow.replacen(line, "          build: own", 1);
        assert_eq!(idle_builds(&broken).len(), 1, "{line}");
        named_idle = named_idle.saturating_add(1);
    }
    assert!(named_idle > 3, "the swaps are read: {named_idle}");
    let bridge = "          cache-key: ${{ matrix.part }}\n";
    let bridged = workflow.replacen(
        bridge,
        &format!("          also-cache: storefront\n{bridge}"),
        1,
    );
    assert_eq!(
        idle_builds(&bridged),
        ["storefront-matrix restores storefront and never uses it"]
    );
    Ok(())
}

/// Source: run 51299786146. GitHub served the 17,353,849-byte kache asset at 161 to 246 KB/s,
/// each try was cut at 30 s and began again from nothing, and the job failed on a change that
/// touched none of it. Requirement proved: one try at 300 KB/s ends inside its limit, half the
/// rate the old bound needed, and another still fits before the retries stop.
#[test]
fn a_slow_download_of_kache_ends_inside_one_try() -> TestResult {
    const ASSET_BYTES: u64 = 17_353_849;
    const SLOW_BYTES_A_SECOND: u64 = 300_000;
    let action = fs::read_to_string(repo().join(".github/actions/hosted-rust/action.yml"))?;
    let fetch = action
        .lines()
        .find(|line| line.trim().starts_with("curl ") && line.contains("/${asset}\""))
        .ok_or("hosted-rust downloads the kache asset")?;
    let seconds = |option: &str| -> Result<u64, Box<dyn Error>> {
        let rest = fetch.split_once(option).ok_or("the download is bounded")?.1;
        Ok(rest
            .split(' ')
            .next()
            .ok_or("the bound is a number")?
            .parse()?)
    };
    let needed = ASSET_BYTES.div_ceil(SLOW_BYTES_A_SECOND);
    let (one, all) = (seconds(" --max-time ")?, seconds(" --retry-max-time ")?);
    assert!(one >= needed, "one try has {one} s and needs {needed} s");
    assert!(
        one < all,
        "a try of {one} s leaves none of {all} s to retry"
    );
    Ok(())
}

/// The paths the base-paths step names, run as CI runs it on `os`.
#[cfg(unix)]
fn base_paths(
    os: &str,
    home: &str,
    root: &str,
    workspace: &str,
) -> Result<Vec<String>, Box<dyn Error>> {
    let action = fs::read_to_string(repo().join(".github/actions/hosted-rust/action.yml"))?;
    let body =
        crate::ci_two_speed::step_body(&action, "Name the paths of main's dependency build")?;
    let output =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("base-paths-{os}-{}", workspace.len()));
    fs::write(&output, "")?;
    let status = std::process::Command::new("/bin/bash")
        .arg("-c")
        .arg(body)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("RUNNER_OS", os)
        .env("CARGO_HOME", home)
        .env("GITHUB_WORKSPACE", root)
        .env("WORKSPACE", workspace)
        .env("GITHUB_OUTPUT", &output)
        .status()?;
    assert!(status.success(), "the step failed on {os}: {status}");
    let written = fs::read_to_string(&output)?;
    let paths = written
        .lines()
        .skip_while(|line| *line != "paths<<LGWKS_PATHS")
        .skip(1)
        .take_while(|line| *line != "LGWKS_PATHS")
        .map(str::to_owned)
        .collect();
    fs::remove_file(&output)?;
    Ok(paths)
}

#[cfg(unix)]
#[test]
fn the_base_build_paths_match_what_rust_cache_saved_on_every_os() -> TestResult {
    // Run 50131816703: rust-cache saved `C:\Users\runneradmin\.cargo\bin`, the
    // restore asked for `C:\Users\runneradmin\.cargo/bin`, and actions/cache
    // hashes the strings, so no Windows job restored main's build (#1362).
    let leaves = ["bin", ".crates.toml", ".crates2.json", "registry", "git"];
    let expect = |sep: &str, home: &str, target: &[&str]| {
        let mut paths: Vec<String> = leaves
            .iter()
            .map(|leaf| format!("{home}{sep}{leaf}"))
            .collect();
        paths.push(target.join(sep));
        paths
    };
    let (home, root) = (
        r"C:\Users\runneradmin\.cargo",
        r"D:\a\logicalworks-crates\logicalworks-crates",
    );
    assert_eq!(
        base_paths("Windows", home, root, ".")?,
        expect("\\", home, &[root, "target"])
    );
    assert_eq!(
        base_paths("Windows", home, root, "bench/async")?,
        expect("\\", home, &[root, "bench", "async", "target"])
    );
    let (home, root) = ("/runner/.cargo", "/runner/work/r/r");
    for os in ["Linux", "macOS"] {
        assert_eq!(
            base_paths(os, home, root, ".")?,
            expect("/", home, &[root, "target"])
        );
    }
    Ok(())
}
