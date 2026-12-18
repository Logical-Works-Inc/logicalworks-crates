//! The CI image's tag and build once the nightly comes from `rust-toolchain.toml`,
//! run through the two workflows' own steps over a fake `docker` that runs the
//! Dockerfile's nightly instruction as Docker would.
//!
//! Source: #1282 (PR #1365). The tag became a hash of the Dockerfile and the
//! toolchain file, computed twice: where the image is built and where the Linux
//! rows look for it. Requirement proved: the two computations are one string and
//! move together with every input; the build installs the file's channel and
//! nothing else, proves the image before pushing, and never replaces a tag that
//! exists; no registry token reaches an argv, an output or a log.

use std::error::Error;

use crate::ci_two_speed::step_body;
use crate::replay::{refuse, replay_sweep};
use crate::toolchain_box::{Ran, Scratch, TestResult, another, nightly, read, toolchain_toml};

/// The workflow that builds the image.
pub(crate) const IMAGE_WORKFLOW: &str = ".github/workflows/ci-image.yml";

/// The workflow whose Linux rows run in it.
pub(crate) const CI: &str = ".github/workflows/ci.yml";

/// The Dockerfile the tag hashes.
pub(crate) const DOCKERFILE: &str = ".github/ci-image/Dockerfile";

/// The tag's registry and repository.
const IMAGE_PREFIX: &str = "ghcr.io/logical-works-inc/lgwks-ci:";

/// An image name for the build cases.
pub(crate) const BUILT: &str = "ghcr.io/logical-works-inc/lgwks-ci:0123456789abcdef";

/// Seeds per sweep. Each seed spawns many bash processes.
const SEEDS: u64 = 20;

/// Seeds of the build journey, which runs the Dockerfile step twice per seed.
const BUILD_SEEDS: u64 = 5;

/// The Dockerfile's one instruction that installs the nightly, as the shell line
/// Docker would run: the `RUN` that uses `${NIGHTLY}`, its continuations joined.
pub(crate) fn dockerfile_nightly_run(dockerfile: &str) -> Result<String, Box<dyn Error>> {
    let mut instructions: Vec<String> = Vec::new();
    let mut open = false;
    for line in dockerfile.lines() {
        let trimmed = line.trim_end();
        if open {
            if let Some(last) = instructions.last_mut() {
                last.push(' ');
                last.push_str(trimmed.trim_start().trim_end_matches('\\'));
            }
        } else if trimmed.starts_with("RUN ") {
            instructions.push(
                trimmed
                    .trim_start_matches("RUN ")
                    .trim_end_matches('\\')
                    .to_owned(),
            );
        }
        open = trimmed.ends_with('\\') && (open || trimmed.starts_with("RUN "));
    }
    instructions
        .into_iter()
        .find(|run| run.contains("${NIGHTLY}"))
        .ok_or_else(|| "the Dockerfile has no RUN that uses its NIGHTLY argument".into())
}

/// A scratch holding the Dockerfile and a channel, with a `docker` that answers
/// `manifest inspect` for the tags listed in `exists`, builds by running the
/// Dockerfile's nightly instruction with `NIGHTLY` set as `--build-arg` sets it,
/// and logs everything.
pub(crate) fn image_scratch(case: &str, channel: &str) -> Result<Scratch, Box<dyn Error>> {
    let scratch = Scratch::new(case)?;
    let dockerfile = read(DOCKERFILE)?;
    scratch.put(DOCKERFILE, &dockerfile)?;
    scratch.put("rust-toolchain.toml", &toolchain_toml(0, channel))?;
    scratch.put("exists", "")?;
    scratch.put("nightly-run", &dockerfile_nightly_run(&dockerfile)?)?;
    scratch.logging_bin("rustup", ":\n")?;
    scratch.logging_bin("timeout", "shift\nexec \"$@\"\n")?;
    scratch.logging_bin(
        "docker",
        &format!(
            r#"case "$1" in
  login) cat >/dev/null; [ ! -e login-fails ] ;;
  manifest)
    for last in "$@"; do :; done
    if grep -qxF -- "$last" exists; then exit 0; fi
    if [ -e manifest-flaky ]; then echo "net/http: TLS handshake timeout" >&2; exit 1; fi
    echo "no such manifest" >&2; exit 1 ;;
  build)
    given=0; prev=""
    for arg in "$@"; do
      case "$prev" in --build-arg) case "$arg" in NIGHTLY=*) NIGHTLY="${{arg#NIGHTLY=}}"; given=1 ;; esac ;; esac
      prev="$arg"
    done
    if [ "$given" = 1 ] && grep -q '^ARG NIGHTLY' '{DOCKERFILE}'; then export NIGHTLY; else unset NIGHTLY; fi
    sh -c "$(cat nightly-run)" || exit 1 ;;
  run) [ ! -e run-fails ] ;;
  *) exit 0 ;;
esac
"#
        ),
    )?;
    Ok(scratch)
}

/// The tag the image workflow names for the scratch.
pub(crate) fn image_tag(scratch: &Scratch) -> Result<String, Box<dyn Error>> {
    let body = step_body(&read(IMAGE_WORKFLOW)?, "Name the image by its inputs")?;
    let ran = scratch.run(&body, &[])?;
    assert_eq!(ran.code, Some(0), "naming the image: {}", ran.stderr);
    assert_eq!(
        ran.output.lines().count(),
        1,
        "one line is the whole output: {:?}",
        ran.output
    );
    let tag = ran
        .output
        .strip_prefix("image=")
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or("the naming step wrote no `image=` line")?;
    Ok(tag.to_owned())
}

/// Runs the `ci.yml` step that looks for the baked image.
pub(crate) fn ci_lookup(scratch: &Scratch, token: &str) -> Result<Ran, Box<dyn Error>> {
    let body = step_body(&read(CI)?, "Set up the CI image the Linux rows run in")?;
    scratch.run(&body, &[("TOKEN", token)])
}

/// The tag a lookup asked the registry about.
fn asked_tag(ran: &Ran) -> Option<String> {
    ran.with_head("docker", &["manifest"])
        .first()
        .and_then(|args| args.last().cloned())
}

/// Whether the lookup bounded its one registry question: a half-open registry
/// must not hold a job for the length of a TCP timeout.
fn bounded(ran: &Ran) -> bool {
    let waits = ran.with_head("timeout", &[]);
    waits.len() == 1
        && waits.first().is_some_and(|args| {
            args.first()
                .and_then(|secs| secs.parse::<u32>().ok())
                .is_some_and(|secs| secs <= 60)
                && args.get(1).map(String::as_str) == Some("docker")
        })
}

/// Whether `tag` is the repository and sixteen lowercase hex digits.
fn wellformed(tag: &str) -> bool {
    tag.strip_prefix(IMAGE_PREFIX).is_some_and(|hex| {
        hex.len() == 16 && hex.chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f'))
    })
}

#[test]
fn sim_the_workflow_that_builds_the_image_and_the_one_that_looks_for_it_name_one_tag() -> TestResult
{
    // Story: a person bumps one date. The image workflow builds under a tag, the
    // Linux rows look for a tag, and the two must be the same string or every row
    // falls back to the stock image and installs for 90 s. The tag moves with
    // the channel and with the Dockerfile, is the same on a replay, and the
    // registry token reaches no argv, no output and no log.
    replay_sweep("one-tag", SEEDS, |rng, trace| {
        let first = nightly(rng);
        let second = another(&first)?;
        let token = format!("ghs_{:016x}{:016x}", rng.next_u64(), rng.next_u64());
        let scratch = image_scratch("one-tag", &first)?;

        let tag_one = image_tag(&scratch)?;
        if !wellformed(&tag_one) {
            return refuse(format!("the tag {tag_one:?} is not {IMAGE_PREFIX}<16 hex>"));
        }
        scratch.put("exists", &format!("{tag_one}\n"))?;
        let found = ci_lookup(&scratch, &token)?;
        let leaked = [&found.stdout, &found.stderr, &found.output]
            .iter()
            .any(|text| text.contains(&token))
            || found
                .calls
                .iter()
                .any(|call| call.args.iter().any(|arg| arg.contains(&token)));
        if found.code != Some(0)
            || !bounded(&found)
            || found.output != format!("image={tag_one}\nbaked=true\n")
            || found.with_head("docker", &["manifest"]).len() != 1
            || asked_tag(&found).as_deref() != Some(tag_one.as_str())
            || leaked
        {
            return refuse(format!(
                "a built tag is not found: code {:?}, output {:?}, calls {:?}, leaked {leaked}",
                found.code, found.output, found.calls
            ));
        }

        scratch.put("login-fails", "")?;
        let refused_login = ci_lookup(&scratch, &token)?;
        if refused_login.code != Some(0) || refused_login.output != found.output {
            return refuse(format!(
                "a registry that refuses the login stops the lookup: {:?} {:?}",
                refused_login.code, refused_login.output
            ));
        }

        scratch.put("rust-toolchain.toml", &toolchain_toml(0, &second))?;
        let tag_two = image_tag(&scratch)?;
        let missing = ci_lookup(&scratch, &token)?;
        if tag_two == tag_one
            || asked_tag(&missing).as_deref() != Some(tag_two.as_str())
            || missing.code != Some(0)
            || !missing.output.ends_with("baked=false\n")
            || !missing.output.starts_with("image=rust:")
        {
            return refuse(format!(
                "a bump keeps the old image or breaks the lookup: {tag_one} {tag_two} {:?} {:?}",
                asked_tag(&missing),
                missing.output
            ));
        }

        let mut dockerfile = read(DOCKERFILE)?;
        dockerfile.push_str("\n# a comment is an input too\n");
        scratch.put(DOCKERFILE, &dockerfile)?;
        let tag_three = image_tag(&scratch)?;
        let again = ci_lookup(&scratch, &token)?;
        if tag_three == tag_two || asked_tag(&again).as_deref() != Some(tag_three.as_str()) {
            return refuse("a Dockerfile edit does not move the tag both workflows use".to_owned());
        }

        scratch.put(DOCKERFILE, &read(DOCKERFILE)?)?;
        scratch.put("rust-toolchain.toml", &toolchain_toml(0, &first))?;
        let replay = image_tag(&scratch)?;
        scratch.finish()?;
        trace.record(&format!("{tag_one} {tag_two} {tag_three}"));
        if replay != tag_one {
            return refuse(format!("the same inputs named {replay} after {tag_one}"));
        }
        Ok(())
    })
}

/// Runs the image workflow's build step for `image` over the scratch.
pub(crate) fn build(scratch: &Scratch, image: &str) -> Result<Ran, Box<dyn Error>> {
    let body = step_body(
        &read(IMAGE_WORKFLOW)?,
        "Build, run once and push the image when its tag is new",
    )?;
    scratch.run(&body, &[("IMAGE", image)])
}

#[test]
fn sim_a_new_tag_is_built_with_the_channel_run_once_and_pushed_in_that_order() -> TestResult {
    // Story: the date is bumped, the tag is new. The image installs exactly the
    // channel the file names (its Dockerfile argument is that string and nothing
    // else), the finished image is run before it is pushed, and a tag that
    // already exists is never built or pushed again.
    replay_sweep("build-order", BUILD_SEEDS, |rng, trace| {
        let channel = nightly(rng);
        let scratch = image_scratch("build-order", &channel)?;
        let ran = build(&scratch, BUILT)?;
        let verbs = ran.verbs("docker");
        let installs = ran.with_head("rustup", &["toolchain", "install"]);
        let wanted_arg = format!("NIGHTLY={channel}");
        let arg_ok = ran
            .with_head("docker", &["build"])
            .first()
            .is_some_and(|args| {
                args.windows(2)
                    .any(|pair| pair == ["--build-arg", wanted_arg.as_str()])
                    && args.windows(2).any(|pair| pair == ["-t", BUILT])
            });
        let smoke = format!("rustc +{channel} --version");
        let ran_in_image = ran
            .with_head("docker", &["run"])
            .first()
            .is_some_and(|args| args.iter().any(|arg| arg.contains(&smoke)));
        let components_ok = installs.first().is_some_and(|args| {
            args.get(2) == Some(&channel)
                && args.windows(2).any(|pair| pair == ["--profile", "minimal"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--component", "clippy"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--component", "rustfmt"])
        });
        trace.record(&format!("{channel} {verbs:?}"));
        if ran.code != Some(0)
            || verbs != ["manifest", "build", "run", "push", "image"]
            || !arg_ok
            || !ran_in_image
            || installs.len() != 1
            || !components_ok
        {
            return refuse(format!(
                "new tag: code {:?}, verbs {verbs:?}, installs {installs:?}, calls {:?}",
                ran.code, ran.calls
            ));
        }

        scratch.put("exists", &format!("{BUILT}\n"))?;
        let skipped = build(&scratch, BUILT)?;
        scratch.finish()?;
        if skipped.code != Some(0)
            || skipped.verbs("docker") != ["manifest"]
            || !skipped.verbs("rustup").is_empty()
            || !skipped.stdout.contains("exists")
        {
            return refuse(format!("an existing tag was rebuilt: {:?}", skipped.calls));
        }
        Ok(())
    })
}

#[test]
fn a_build_that_cannot_prove_the_image_pushes_nothing() -> TestResult {
    // Story: the file names no channel, or the finished image fails its own
    // smoke run. Nothing is pushed, the step is red, and no empty channel is
    // ever handed to rustup to install.
    let blank = "[toolchain]\ncomponents = [\"clippy\"]\n";
    for (case, toml, flag) in [
        ("no-channel", Some(blank), None),
        ("smoke-fails", None, Some("run-fails")),
    ] {
        let scratch = image_scratch(case, "nightly-2026-11-12")?;
        if let Some(text) = toml {
            scratch.put("rust-toolchain.toml", text)?;
        }
        if let Some(name) = flag {
            scratch.put(name, "")?;
        }
        let ran = build(&scratch, BUILT)?;
        scratch.finish()?;
        let verbs = ran.verbs("docker");
        assert_ne!(
            ran.code,
            Some(0),
            "{case}: the step must be red: {:?}",
            ran.calls
        );
        assert!(
            !verbs.iter().any(|verb| verb == "push"),
            "{case}: nothing is pushed: {verbs:?}"
        );
        let empty_install = ran
            .with_head("rustup", &["toolchain", "install"])
            .iter()
            .any(|args| args.get(2).is_none_or(String::is_empty));
        assert!(
            !empty_install,
            "{case}: no toolchain is installed from an empty channel: {:?}",
            ran.calls
        );
    }
    Ok(())
}

#[test]
fn a_registry_that_errors_does_not_make_the_tag_new() -> TestResult {
    // Story: ghcr.io answers the existence check with a TLS timeout or a 5xx while
    // the tag main's rows run in is already there. The step reads the error as
    // "no such image", rebuilds with --pull and pushes over it, which the step's
    // own comment promises a pull request never does.
    let scratch = image_scratch("flaky-registry", "nightly-2026-11-12")?;
    scratch.put("manifest-flaky", "")?;
    let ran = build(&scratch, BUILT)?;
    scratch.finish()?;
    let verbs = ran.verbs("docker");
    assert!(
        !verbs.iter().any(|verb| verb == "push" || verb == "build"),
        "an unanswered existence check must not rebuild or replace the image: {verbs:?}"
    );
    Ok(())
}

#[test]
fn a_bump_of_the_one_file_starts_the_image_build() -> TestResult {
    // Story: Dependabot bumps rust-toolchain.toml and nothing else. If the image
    // workflow does not run on that path, no image is ever built under the new
    // tag and every Linux row of every later run falls back to the stock image
    // and installs for 90 s, with nothing red to say so.
    let text = read(IMAGE_WORKFLOW)?;
    let on: Vec<&str> = text
        .lines()
        .skip_while(|line| line.trim_end() != "on:")
        .skip(1)
        .take_while(|line| line.starts_with(' ') || line.is_empty())
        .collect();
    for trigger in ["push:", "pull_request:"] {
        let block: Vec<&str> = on
            .iter()
            .copied()
            .skip_while(|line| line.trim() != trigger)
            .skip(1)
            .take_while(|line| line.starts_with("    "))
            .collect();
        for path in ["rust-toolchain.toml", ".github/ci-image/Dockerfile"] {
            let listed = block.iter().any(|line| {
                line.trim()
                    .trim_start_matches("- ")
                    .trim_matches(['"', '\''])
                    == path
            });
            assert!(listed, "{trigger} must list {path}: {block:?}");
        }
    }
    Ok(())
}
