//! The Rust bump's writer and its two judges over words nobody meant as a pin: what
//! `ci-local --bump-rust` writes, what the token job takes, and what leaves a run green.

use crate::ci_two_speed::step_body;
use crate::sim_rust_release_bump::{HERE, read_step};
use crate::sim_rust_release_jobs::misjudged;
use crate::toolchain_box::{Scratch, TestResult, read};

const WORKFLOW: &str = ".github/workflows/rust-release.yml";

/// A tree that holds each kind of pin, and a git that reads no person's settings.
const SEED: &str = r#"set -e
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 PATCH=../bump.patch
export GIT_AUTHOR_NAME=seed GIT_AUTHOR_EMAIL=seed@test.invalid
export GIT_COMMITTER_NAME=seed GIT_COMMITTER_EMAIL=seed@test.invalid
git init -q -b main tree
cd tree
mkdir -p scripts crates/a docs/workflow .github/ci-image .github/workflows .github/actions/x
printf '[toolchain]\nrelease = "1.101.0"\n' > scripts/gate-lanes.toml
printf '[package]\nrust-version = "1.101.0"\n' > crates/a/Cargo.toml
echo '    default: 1.101.0' > .github/actions/x/action.yml
printf 'toolchain: "1.101.0"\nimage="rust:1.101.0-trixie@%s"\n' "${HELD}" > .github/workflows/ci.yml
echo "FROM rust:1.101.0-trixie@${HELD}" > .github/ci-image/Dockerfile
echo 'toolchain[rust-version 1.101.0]' > docs/candidate-architecture.md
echo 'the image rust:1.101.0-trixie' > docs/workflow/ci-layout.md
"#;

/// The real bump of the seeded tree, ready for the token job's step.
const BUMP: &str = r#"git add -A
git commit -qm seed
git clone -q . ../bumped
"${CI_LOCAL}" --root "${PWD}/../bumped" --bump-rust "${VERSION}" "${DIGEST}" >&2
git -C ../bumped diff > ../bump.patch
"#;

// Someone pins a crate, or writes a note, that happens to spell the release. The writer
// rightly leaves it, so the token job must not demand that it moved: a refusal here
// is red every day, and the new stable never lands without a person.
#[test]
fn sim_whatever_the_bump_rightly_leaves_alone_the_token_job_accepts() -> TestResult {
    const BYSTANDERS: [(&str, &str); 5] = [
        ("the pins alone", ":"),
        (
            "a dependency at the same version",
            r#"printf '[dependencies]\nbystander = "1.101.0"\n' >> crates/a/Cargo.toml"#,
        ),
        (
            "a comment that cites the release",
            "echo '# 1.101.0 fixed the linker' >> .github/workflows/ci.yml",
        ),
        (
            "a longer version that ends the same",
            "echo 'tool: 11.101.0' >> .github/workflows/ci.yml",
        ),
        (
            "a comment that cites the image digest",
            r#"echo "built on ${HELD}" >> .github/workflows/ci.yml"#,
        ),
    ];
    let step = step_body(&read(WORKFLOW)?, "Take the bump if it moves pins alone")?;
    let (held, next) = (
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
    );
    let mut wrong = Vec::new();
    for (name, bystander) in BYSTANDERS {
        let scratch = Scratch::new("rust-release-bystander")?;
        let body = format!("{SEED}{bystander}\n{BUMP}{step}\ngit diff --cached --name-only\n");
        let mut env = HERE.to_vec();
        env.extend([
            ("HELD", held.as_str()),
            ("DIGEST", next.as_str()),
            ("CI_LOCAL", env!("CARGO_BIN_EXE_ci-local")),
        ]);
        let ran = scratch.run(&body, &env)?;
        // All seven seeded pin files move, whatever stands beside them.
        if ran.code != Some(0) || ran.stdout.lines().count() != 7 {
            wrong.push(format!("{name}: exit {:?} {}", ran.code, ran.stdout));
        }
        scratch.finish()?;
    }
    assert!(wrong.is_empty(), "a healthy bump was refused: {wrong:#?}");
    Ok(())
}

// A build script hides its change where a reviewer's eye and a line diff slide past:
// a carriage return, a lost last newline, a renamed or re-pointed workflow.
#[test]
fn sim_a_change_nobody_can_see_never_reaches_the_token() -> TestResult {
    const CI: &str = ".github/workflows/ci.yml";
    let rewrite = |made: &str| format!("{made} > ../next; cat ../next > {CI}");
    let (returns, clipped) = (
        rewrite(&format!("awk '{{printf \"%s\\r\\n\", $0}}' {CI}")),
        rewrite(&format!("printf %s \"$(cat {CI})\"")),
    );
    let nul = format!("printf '\\0' >> {CI}");
    let renamed = format!("git mv -f {CI} .github/workflows/cd.yml");
    let linked = format!("ln -sfn /etc/hosts {CI}");
    let wrong = misjudged(
        "rust-release-unseen",
        ":",
        &[
            ("a whole bump", ":", true),
            ("a carriage return on each line", &returns, false),
            ("the last newline gone", &clipped, false),
            ("a NUL at the end", &nul, false),
            ("a renamed workflow", &renamed, false),
            ("a link where a workflow was", &linked, false),
        ],
    )?;
    assert!(wrong.is_empty(), "the token job misjudged: {wrong:#?}");
    Ok(())
}

// Docker says "not found" about many things that are not this image's tag, and says yes
// in shapes that are no single digest. None of them may leave the daily run green.
#[test]
fn sim_only_the_registrys_own_not_found_leaves_the_run_green() -> TestResult {
    const UNSURE: [&str; 7] = [
        "echo 'bash: docker: command not found' >&2\nexit 127\n",
        "echo 'error getting credentials: docker-credential-x: executable file not found in $PATH' >&2\nexit 1\n",
        "echo 'ERROR: docker.io/library/rust:1.101.0-trixie: not found' >&2\nexit 1\n",
        "echo 'ERROR: content digest sha256:beef: not found' >&2\nexit 1\n",
        "printf 'sha256:%064d\\nsha256:%064d\\n' 1 2\n",
        "printf 'sha256:%063d\\n' 1\n",
        "printf 'sha256:%064d\\n' 0 | tr 0 A\n",
    ];
    let channel = "[pkg.rust]\nversion = \"1.102.0 (beef 2026-01-01)\"\n";
    for unsure in UNSURE {
        let ran = read_step("rust-release-unsure", channel, unsure)?;
        assert_eq!(
            (ran.code, ran.output.as_str()),
            (Some(1), ""),
            "{unsure}: {}",
            ran.stdout
        );
        assert!(ran.stdout.contains("::error::"), "{unsure}: {}", ran.stdout);
    }
    Ok(())
}
