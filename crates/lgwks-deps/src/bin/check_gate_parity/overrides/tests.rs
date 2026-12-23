use super::{PROOF_REL, can_owe, line_problems, override_problems};
use crate::lanes::read_manifest;

mod hostile;

/// A manifest whose release jobs are `ship` and `miri_unsafe`.
const MANIFEST: &str = "[toolchain]\nrelease = \"1.2.3\"\n\
                        release_jobs = [\"ci.yml ship\", \"ci.yml miri_unsafe\"]\n";

/// A manifest whose one release job is `ship`.
const OPEN: &str = "[toolchain]\nrelease = \"1.2.3\"\nrelease_jobs = [\"ci.yml ship\"]\n";

/// A release job that builds with no override, the release by `+`, and the
/// words whose `+` names no toolchain.
const CLEAN: &str = "jobs:\n  ship:\n    steps:\n      - run: |\n          set +e\n\
                     \x20         chmod +x bin/tool\n          cargo +1.2.3 build\n\
                     \x20         rustup target add wasm32-wasip1; rustup show\n\
                     \x20         command -v rustup >/dev/null; tail -n +2 f\n\
                     \x20         t=$(date +%s); sum += 1; echo a + b\n";

/// The problems rule 4's second half names in `text`, read as `name`.
fn refused(manifest: &str, name: &str, text: &str) -> Vec<String> {
    override_problems(&read_manifest(manifest), name, text)
}

/// The problems of `shell` as line 5 of `ci.yml`, a step's script in `job`.
fn in_job(manifest: &str, job: &str, shell: &str) -> Vec<String> {
    let text = format!("jobs:\n  {job}:\n    steps:\n      - run: |\n          {shell}\n");
    refused(manifest, "ci.yml", &text)
}

/// Whether each of `found` starts with `head`, and there is one.
fn one_starting(found: &[String], head: &str) -> bool {
    found.len() == 1 && found.iter().all(|problem| problem.starts_with(head))
}

/// No override passes, and hosted-rust, the one owner of selection, passes
/// whatever it selects once it turns auto-install off on a line of its own.
#[test]
fn a_build_with_no_override_passes() {
    assert_eq!(refused(MANIFEST, "ci.yml", CLEAN), Vec::<String>::new());
    let listed = "runs:\n  steps:\n    - run: rustup toolchain list --quiet\n";
    assert!(refused(MANIFEST, ".github/actions/one-toolchain/action.yml", listed).is_empty());
    let owner = "run: |\n  echo RUSTUP_TOOLCHAIN=x\n  rustup default x\n  \
                 rustup toolchain uninstall y\n  rustup set auto-install disable\n";
    assert!(refused(MANIFEST, crate::wrapper::ACTION_REL, owner).is_empty());
    let open = owner.replace("  rustup set auto-install disable\n", "");
    let held = open.replace(
        "default x\n",
        "default x # rustup set auto-install disable\n",
    );
    let echoed = open.replace(
        "default x\n",
        "default x\n  echo rustup set auto-install disable\n",
    );
    for text in [open, held, echoed] {
        assert_eq!(
            refused(MANIFEST, crate::wrapper::ACTION_REL, &text),
            [format!(
                "{} never runs `rustup set auto-install disable` on a line of its own, so \
                 a `+<toolchain>` or `rustup run` in a later step installs a toolchain the \
                 gate never read",
                crate::wrapper::ACTION_REL
            )],
            "{text}"
        );
    }
}

/// Each rustup verb but the read-only ones is refused, after any flag, across
/// a `\` continuation and when it is an expansion; the read-only ones pass.
#[test]
fn every_rustup_verb_but_the_read_only_ones_is_refused() {
    let ship = |shell: &str| in_job(OPEN, "ship", shell);
    for shell in [
        "rustup -q run nightly cargo doc",
        "rustup --verbose run nightly x",
        "rustup install nightly",
        "rustup update nightly",
        "rustup uninstall 1.2.3",
        "rustup self update",
        "rustup set auto-install enable",
        "rustup toolchain install nightly",
        "rustup toolchain link n ./bin/tc",
        "rustup toolchain uninstall 1.2.3",
        "rustup -v toolchain -q add nightly",
        "rustup $verb nightly",
        "x=$(rustup \"run\" nightly cargo doc)",
        "rustup default nightly; rustup show",
    ] {
        let found = ship(shell);
        assert!(one_starting(&found, "ci.yml:5 "), "{shell}: {found:?}");
    }
    for shell in [
        "rustup show",
        "rustup target add wasm32-wasip1",
        "rustup component add clippy",
        "rustup which rustc",
        "rustup toolchain list",
        "rustup --version",
        "command -v rustup",
        "command -v rustup 2>/dev/null || exit 1",
        "if which rustup >/dev/null; then rustup show; fi",
    ] {
        assert_eq!(ship(shell), Vec::<String>::new(), "{shell}");
    }
    let split = "jobs:\n  ship:\n    steps:\n      - run: |\n          rustup -q \\\n\
                 \x20           run nightly cargo doc\n          rustup show\n";
    let found = refused(OPEN, "ci.yml", split);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found
            .iter()
            .all(|problem| problem.starts_with("ci.yml:5 runs `rustup run`"))
    );
    for script in ["scripts/doc-lanes.sh", "scripts/gate-lanes.toml"] {
        assert_eq!(
            refused(OPEN, script, "rustup run nightly cargo doc\n").len(),
            1
        );
        assert_eq!(
            refused(OPEN, script, "curl -sSf https://sh.rustup.rs | sh\n").len(),
            1
        );
    }
    let miri = "rustup toolchain install nightly-2026-10-01 && cargo +nightly-2026-10-01 miri\n";
    assert!(refused(OPEN, "scripts/gate-lanes.toml", miri).is_empty());
    assert_eq!(refused(OPEN, "scripts/doc-lanes.sh", miri).len(), 2);
}

/// A rustup whose verb this rule cannot read on its line is refused once: a
/// line ending at `rustup`, a pipe or a redirect feeding it, its path fed out
/// of `$(..)`, a backtick or a pipe, and a variable holding it.
#[test]
fn a_rustup_whose_verb_the_line_hides_is_refused() {
    let hidden = "runs `rustup` with its verb past where this rule reads";
    for shell in [
        "rustup",
        "rustup -q",
        "echo toolchain install nightly | xargs rustup",
        "$(command -v rustup) run nightly cargo doc",
        "`which rustup` run nightly cargo doc",
        "command -v rustup | sh",
        "r=rustup; $r run nightly",
        "rustup < verbs.txt",
    ] {
        let found = in_job(OPEN, "ship", shell);
        assert!(
            one_starting(&found, &format!("ci.yml:5 {hidden}")),
            "{shell}: {found:?}"
        );
    }
    let found = in_job(OPEN, "ship", "rustup toolchain");
    assert!(
        one_starting(&found, "ci.yml:5 runs `rustup toolchain` with its verb"),
        "{found:?}"
    );
    let folded = "jobs:\n  ship:\n    steps:\n      - run: >\n          rustup\n\
                  \x20         toolchain install nightly\n";
    let found = refused(OPEN, "ci.yml", folded);
    assert!(
        one_starting(&found, &format!("ci.yml:5 {hidden}")),
        "{found:?}"
    );
    let plain = "jobs:\n  ship:\n    steps:\n      - run: rustup\n\
                 \x20         set auto-install enable\n";
    let found = refused(OPEN, "ci.yml", plain);
    assert!(
        one_starting(&found, &format!("ci.yml:4 {hidden}")),
        "{found:?}"
    );
}

/// Each spelling of each override, in a release job's script, an env map at
/// any level, a composite action and a comment, is refused by its line.
#[test]
fn every_spelling_of_an_override_is_refused() {
    let shells = [
        "cargo +nightly-2026-01-01 build",
        "cargo \"+nightly\" build",
        "cargo +\"nightly\" build",
        "cargo '+'nightly build",
        "bin/cargo +stable test",
        "x=$(rustc +beta --version)",
        "a && cargo +${{ inputs.toolchain }} build",
        "`rustc +${NIGHTLY}`",
        "rustup +nightly component add miri",
        "export RUSTUP_TOOLCHAIN=nightly",
        "echo \"RUSTUP_TOOLCHAIN=nightly\" >> \"$GITHUB_ENV\"",
        "echo RUSTUP_\\TOOLCHAIN=nightly >> $GITHUB_ENV",
        "echo \"RUSTUP_\"\"TOOLCHAIN=nightly\" >> $GITHUB_ENV",
        "v=TOOLCHAIN; echo RUSTUP_$v=nightly >> $GITHUB_ENV",
        "rustup default nightly",
        "./bin/rustup override set nightly",
        "rustup run nightly cargo build",
        "# cargo +nightly build",
        "cargo +./bin/tc doc",
        "cargo +~/tc doc",
        "rustc +/opt/tc --version",
        "cargo +$TC build",
        "echo RUSTUP_AUTO_INSTALL=1 >> $GITHUB_ENV",
        "./rustup-init -y --default-toolchain nightly",
    ];
    for shell in shells {
        let found = in_job(MANIFEST, "ship", shell);
        assert!(one_starting(&found, "ci.yml:5 "), "{shell}: {found:?}");
    }
    for key in [
        "RUSTUP_TOOLCHAIN",
        "rustup_toolchain",
        "\"RUSTUP_TOOLCHAIN\"",
        "'Rustup_Toolchain'",
    ] {
        for text in [
            format!("env:\n  {key}: nightly\njobs:\n  ship: {{}}\n"),
            format!("jobs:\n  ship:\n    env:\n      {key}: nightly\n"),
            format!("jobs:\n  ship:\n    steps:\n      - env: {{ {key}: nightly }}\n"),
        ] {
            assert_eq!(refused(MANIFEST, "ci.yml", &text).len(), 1, "{text}");
        }
    }
    let action = "runs:\n  steps:\n    - run: cargo +nightly t\n";
    assert_eq!(
        refused(MANIFEST, ".github/actions/other/action.yml", action),
        [
            ".github/actions/other/action.yml:3 passes \"+nightly\", which selects a toolchain \
          past rust-toolchain.toml; only +1.2.3 or a named exception may"
        ]
    );
}

/// A named exception counts only in its own workflow and job, and never in a
/// job `release_jobs` names; the release's `+` counts anywhere.
#[test]
fn an_exception_counts_only_in_its_job_outside_every_release_job() {
    let miri = |manifest: &str, job: &str, file: &str| {
        let text = format!(
            "jobs:\n  {job}:\n    steps:\n      - run: cargo +nightly-2026-10-01 miri test\n"
        );
        refused(manifest, file, &text).len()
    };
    assert_eq!(miri(OPEN, "miri_unsafe", "ci.yml"), 0);
    assert_eq!(miri(MANIFEST, "miri_unsafe", "ci.yml"), 1, "a release job");
    assert_eq!(miri(OPEN, "other", "ci.yml"), 1);
    assert_eq!(miri(OPEN, "miri_unsafe", "pages.yml"), 1);
    let image = "jobs:\n  image:\n    steps:\n      - run: rustc +${pinned} --version\n";
    assert!(refused(OPEN, "ci-image.yml", image).is_empty());
    let other = image.replace("${pinned}", "${other}");
    assert_eq!(refused(OPEN, "ci-image.yml", &other).len(), 1);
    let moved =
        "jobs:\n  image:\n    steps: []\n  late:\n    steps:\n      - run: rustc +${pinned} x\n";
    assert_eq!(refused(OPEN, "ci-image.yml", moved).len(), 1, "a later job");
    assert!(refused(OPEN, "ci.yml", "env:\n  A: cargo +1.2.3 b\n").is_empty());
}

/// Each way a script sets a compiler, a wrapper, `PATH` or a `build.` key, or
/// names the runner's path file, is refused by its line in a release job.
#[test]
fn every_way_to_point_cargo_at_another_compiler_is_refused() {
    for shell in [
        "RUSTC=/opt/tc/bin/rustc cargo build",
        "export RUSTC=/opt/tc",
        "export rustdoc=/opt/tc",
        "CARGO_BUILD_RUSTC=tc cargo build",
        "env CARGO_BUILD_RUSTDOC=tc cargo doc",
        "cargo build --config build.rustc=/opt/tc",
        "cargo build --config 'build.rustdoc=\"/opt/tc\"'",
        "cargo build --config 'build={rustc=\"/opt/tc\"}'",
        "cargo build --config=build.rustc=/opt/tc",
        "echo \"RUSTC=/opt/tc\" >> \"$GITHUB_ENV\"",
        ": ${RUSTC:=/opt/tc}",
        "read -r RUSTC < file",
        "printf -v RUSTDOC %s /opt/tc",
        "declare -x RUSTC",
        "$env:RUSTC = \"/opt/tc\"",
        "echo /opt/tc/bin >> \"$GITHUB_PATH\"",
        "echo $GITHUB_PATH",
        "RUSTC_WRAPPER=sccache cargo build",
        "export RUSTC_WORKSPACE_WRAPPER=/opt/wrap",
        "CARGO_BUILD_RUSTC_WRAPPER=/opt/wrap cargo build",
        "cargo build --config build.rustc-wrapper=/opt/wrap",
        "cargo build --config build.rustc-workspace-wrapper=/opt/wrap",
        "export PATH=/opt/tc/bin:$PATH",
        "PATH=/opt/tc/bin cargo build",
    ] {
        let found = in_job(MANIFEST, "ship", shell);
        assert!(one_starting(&found, "ci.yml:5 "), "{shell}: {found:?}");
    }
}

/// A compiler key is refused in an env map at any level, in any case and
/// quoting, even in a job `release_jobs` leaves out.
#[test]
fn a_compiler_key_is_refused_in_every_job() {
    for key in [
        "RUSTC",
        "rustdoc",
        "\"CARGO_BUILD_RUSTC\"",
        "'Cargo_Build_Rustdoc'",
    ] {
        for (text, number) in [
            (format!("env:\n  {key}: /opt/tc\njobs:\n  other: {{}}\n"), 2),
            (
                format!("jobs:\n  other:\n    env:\n      {key}: /opt/tc\n"),
                4,
            ),
            (
                format!("jobs:\n  other:\n    steps:\n      - env: {{ {key}: /opt/tc }}\n"),
                4,
            ),
            (
                format!("jobs:\n  other:\n    env:\n      {key}: |\n        /opt/tc\n"),
                4,
            ),
        ] {
            let found = refused(MANIFEST, "ci.yml", &text);
            assert!(
                one_starting(&found, &format!("ci.yml:{number} sets ")),
                "{text}: {found:?}"
            );
        }
    }
}

/// A wrapper or `PATH` is refused wherever a release job can run it: its own
/// steps, a workflow's top level, an action, a script and the root cargo
/// config. A workflow's other jobs may set one.
#[test]
fn a_wrapper_or_path_is_refused_where_a_release_job_builds() {
    for (name, text, number) in [
        (
            "ci.yml",
            "env:\n  RUSTC_WRAPPER: sccache\njobs:\n  ship: {}\n",
            2,
        ),
        (
            "ci.yml",
            "jobs:\n  ship:\n    env:\n      RUSTC_WRAPPER: sccache\n",
            4,
        ),
        (
            ".github/actions/other/action.yml",
            "runs:\n  steps:\n    - run: export RUSTC_WRAPPER=sccache\n",
            3,
        ),
        ("scripts/other.sh", "export PATH=/opt/tc/bin:$PATH\n", 1),
        ("scripts/ci-local.sh", "export RUSTC_WRAPPER=sccache\n", 1),
        (".cargo/config.toml", "[build]\nrustc = \"/opt/tc\"\n", 2),
        (
            ".cargo/config.toml",
            "[build]\nrustc-wrapper = \"sccache\"\n",
            2,
        ),
        (".cargo/config.toml", "[env]\nRUSTC = \"/opt/tc\"\n", 2),
    ] {
        let found = refused(MANIFEST, name, text);
        assert!(
            one_starting(&found, &format!("{name}:{number} sets ")),
            "{text}: {found:?}"
        );
    }
    for shell in [
        "export RUSTC_WRAPPER=sccache",
        "export PATH=/opt/tc/bin:$PATH",
        "RUSTC_WORKSPACE_WRAPPER=clippy-driver cargo clippy",
    ] {
        assert_eq!(
            in_job(MANIFEST, "other", shell),
            Vec::<String>::new(),
            "{shell}"
        );
    }
    let other = "jobs:\n  other:\n    env:\n      RUSTC_WRAPPER: sccache\n";
    assert_eq!(refused(MANIFEST, "ci.yml", other), Vec::<String>::new());
    let config = "[build]\nrustc-workspace-wrapper = \"clippy-driver\"\n";
    assert_eq!(
        refused(MANIFEST, ".cargo/config.toml", config),
        Vec::<String>::new()
    );
    assert_eq!(
        refused(MANIFEST, ".cargo/config", config).len(),
        1,
        "one file is named"
    );
}

/// Reading a name, setting it empty, running the compiler and a lower-case
/// `path:` key all pass in a release job.
#[test]
fn reading_emptying_or_running_the_compiler_passes() {
    for shell in [
        "RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= cargo build",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER=\"\" cargo build",
        "kache=\"${RUSTC_WRAPPER:-}\"",
        "echo \"$RUSTC\" \"${RUSTDOC}\" \"$PATH\" ${RUSTC_WRAPPER:+set}",
        "rustc -vV; rustdoc --version",
        "rustup which rustc",
        "test \"$(rustc --print sysroot)\" = \"$want\"",
        "# rustc builds it with rustdoc",
    ] {
        assert_eq!(
            in_job(MANIFEST, "ship", shell),
            Vec::<String>::new(),
            "{shell}"
        );
    }
    let keys = "jobs:\n  ship:\n    env:\n      RUSTC_WORKSPACE_WRAPPER: \"\"\n\
                \x20     RUSTC_WRAPPER: ''\n    steps:\n      - uses: actions/upload-pages-artifact@v4\n\
                \x20       with:\n          path: target/doc\n";
    assert_eq!(refused(MANIFEST, "ci.yml", keys), Vec::<String>::new());
}

/// one-toolchain may name any compiler variable and `scripts/ci-local.sh` may
/// set `PATH`; the same text in any other file is refused.
#[test]
fn only_the_proof_and_a_named_exception_pass() {
    let proof = "runs:\n  steps:\n    - run: export RUSTC=/opt/tc; echo /opt >> \"$GITHUB_PATH\"\n";
    assert_eq!(refused(MANIFEST, PROOF_REL, proof), Vec::<String>::new());
    assert_eq!(
        refused(MANIFEST, ".github/actions/other/action.yml", proof).len(),
        2
    );
    let local = "export PATH=\"${HOME}/.cargo/bin:${PATH}\"\n";
    assert_eq!(
        refused(MANIFEST, "scripts/ci-local.sh", local),
        Vec::<String>::new()
    );
    assert_eq!(refused(MANIFEST, "scripts/other.sh", local).len(), 1);
    assert_eq!(
        refused(MANIFEST, "ci.yml", local).len(),
        1,
        "outside every job"
    );
}

/// Each kind's message names the line, the word as written and who may.
#[test]
fn each_kind_names_its_line_and_its_owner() {
    let shell = "export Rustc=/opt/tc; echo $GITHUB_PATH; export PATH=/opt:$PATH";
    assert_eq!(
        in_job(MANIFEST, "ship", shell),
        [
            "ci.yml:5 sets Rustc, which selects a compiler past rust-toolchain.toml; only \
             rustup's proxies may",
            "ci.yml:5 names GITHUB_PATH, which puts a directory ahead of rustup's proxies in \
             every later step; only hosted-rust may",
            "ci.yml:5 sets PATH, which puts a program ahead of the compiler a release job builds \
             with; only hosted-rust or a named exception may",
        ]
    );
}

/// The words a seeded line is built from: the names, verbs and operators each
/// problem rests on, quotes that split them, and filler that owes nothing.
const FRAGMENTS: [&str; 44] = [
    "rustup",
    "RUSTC",
    "rus\"tc",
    "Rustdoc",
    "PATH",
    "$PATH",
    "GITHUB_PATH",
    "cargo",
    "+nightly",
    "+1.2.3",
    "a + b",
    "set +e",
    "chmod +x",
    "tail -n +2",
    "RUSTUP_HOME",
    "rustup-init",
    "sh.rustup.rs",
    "RUSTC_WRAPPER=",
    "||",
    "|",
    ";",
    "(",
    ")",
    "`",
    "&&",
    "=",
    ":",
    "'",
    "\"",
    "\\",
    "show",
    "run",
    "install",
    "toolchain",
    "list",
    "command -v",
    "which",
    "-q",
    "2>/dev/null",
    "pa\"th",
    "ru'st'up",
    "echo",
    "build",
    "--locked",
];

/// A line that cannot owe is never one that does: over seeded lines of every
/// operator, quote and name, in each context, the scan the prefilter skips finds
/// nothing, and the seeds do reach both kinds of line.
#[test]
fn a_line_that_cannot_owe_owes_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = read_manifest(MANIFEST);
    let (mut skipped, mut owed) = (0_u32, 0_u32);
    for seed in 0..4096_u64 {
        let mut stream = lgwks_std::seeded::Seeded::from_seed(seed);
        let mut line = String::new();
        for _ in 0..=stream.index(10)? {
            line.push_str(
                FRAGMENTS
                    .get(stream.index(FRAGMENTS.len())?)
                    .ok_or("a draw past the fragments")?,
            );
            if stream.index(2)? == 1 {
                line.push(' ');
            }
        }
        let owes = can_owe(&line);
        for (name, job) in [
            ("ci.yml", Some("ship")),
            ("ci.yml", Some("other")),
            ("ci.yml", None),
            ("scripts/x.sh", None),
        ] {
            let found = line_problems(&manifest, name, job, 5, &line);
            assert!(
                owes || found.is_empty(),
                "seed {seed}: {line:?} owes {found:?}"
            );
            owed += u32::from(!found.is_empty());
        }
        skipped += u32::from(!owes);
    }
    assert!(
        skipped > 100 && owed > 100,
        "skipped {skipped}, owed {owed}"
    );
    Ok(())
}
