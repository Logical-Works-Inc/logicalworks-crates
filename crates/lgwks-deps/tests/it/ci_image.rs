//! The image the Linux suites run in (ADR 0115): the pinned nightly, nextest and
//! sqlite3 baked into one image, so a row installs none of them.
//!
//! Source: run 48083894659, the 36 `Tests on Linux` jobs of one pull request.
//! "Pin Rust nightly" took 766 s and "Initialize containers" 795 s of the
//! 5,878 job-seconds, and every row paid both. The nextest project documents
//! the fix: build the toolchain into the image once and run partitions of the
//! build (https://nexte.st/docs/ci-features/archiving/). Requirement proved:
//! the image holds the nightly `rust-toolchain.toml` alone names (#1282) and
//! the pins the workflow and the action repeat, `ci.yml` runs
//! a row in the tag it can pull and falls back to the plain Rust image when it
//! cannot, `hosted-rust` installs only what the image lacks, and the image is
//! built only for a tag that does not exist, only from this repository.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;

type TestResult = Result<(), Box<dyn Error>>;

/// The repository root.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A file of the repository, whole.
fn read(rel: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(repo().join(rel))?)
}

/// The quoted value after `key = "` in a TOML-ish text.
fn quoted<'text>(text: &'text str, key: &str) -> Result<&'text str, Box<dyn Error>> {
    let prefix = format!("{key} = \"");
    text.lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .and_then(|rest| rest.split('"').next())
        .ok_or_else(|| format!("no `{key}` in the text").into())
}

/// The image `dockerfile` is built on: `rust:<release>-trixie` under the digest of its
/// multi-arch index. The fallback row must run on the same one, so both routes start
/// from the same bytes, not from a tag that moves.
fn base<'file>(dockerfile: &'file str, release: &str) -> Option<&'file str> {
    let image = dockerfile
        .lines()
        .find_map(|line| line.strip_prefix("FROM "))?;
    let digest = image.strip_prefix(&format!("rust:{release}-trixie@sha256:"))?;
    let whole = digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit());
    whole.then_some(image)
}

/// The files the image's pins are held to.
struct Pins<'files> {
    dockerfile: &'files str,
    lanes: &'files str,
    toolchain: &'files str,
    action: &'files str,
    ci: &'files str,
    image: &'files str,
}

/// How `ci.yml` and `ci-image.yml` both name the tag: a hash of the two files
/// the image is built from, so a nightly bump is a new tag.
const TAG_HASH: &str = "sum=\"$(cat .github/ci-image/Dockerfile rust-toolchain.toml | sha256sum)\"";

/// How `ci-image.yml` hands the image the nightly `rust-toolchain.toml` names.
const NIGHTLY_ARG: [&str; 2] = [
    r#"pinned="$(awk -v sq="'" 'index($0, "\"\"\"") || index($0, sq sq sq) { exit 1 } /^[[:space:]]*\[/ { on = ($0 ~ /^[[:space:]]*\[toolchain\][[:space:]]*(#.*)?$/); next } on && /^[[:space:]]*channel[[:space:]]*=/ { v = $0; sub(/^[^=]*=[[:space:]]*/, "", v); q = substr(v, 1, 1); v = substr(v, 2); n = index(v, q); if ((q == "\"" || q == sq) && n > 1) { print substr(v, 1, n - 1); exit } }' rust-toolchain.toml)""#,
    "--build-arg NIGHTLY=\"${pinned}\"",
];

/// Every way the files let the image drift from what they repeat, by name.
fn drift(pins: &Pins<'_>) -> Vec<String> {
    let Pins {
        dockerfile,
        lanes,
        toolchain,
        action,
        ci,
        image,
    } = *pins;
    let mut found = Vec::new();
    let (Ok(release), Ok(_)) = (quoted(lanes, "release"), quoted(toolchain, "channel")) else {
        return vec!["a pin file names no toolchain".to_owned()];
    };
    let Some(base) = base(dockerfile, release) else {
        found.push(format!(
            "the image is not built FROM rust:{release}-trixie and a whole digest"
        ));
        return found;
    };
    if !dockerfile.contains("\nARG NIGHTLY\n") || !NIGHTLY_ARG.iter().all(|arg| image.contains(arg))
    {
        found.push("the image does not take the nightly from rust-toolchain.toml".to_owned());
    }
    let nextest = action
        .lines()
        .find_map(|line| line.trim().strip_prefix("tool: nextest@"));
    match nextest {
        Some(version) => {
            if !dockerfile.contains(&format!("\nARG NEXTEST={version}\n")) {
                found.push(format!("the image does not bake nextest {version}"));
            }
            if !action.contains(&format!("NEXTEST_WANT: \"{version}\"")) {
                found.push(format!(
                    "the action does not look for the baked nextest {version}"
                ));
            }
        }
        None => found.push("hosted-rust installs no nextest".to_owned()),
    }
    let pinned = dockerfile
        .split("sum=")
        .skip(1)
        .filter(|rest| rest.chars().take_while(char::is_ascii_hexdigit).count() == 64)
        .count();
    if dockerfile.matches("sum=").count() != 2 || pinned != 2 {
        found.push("a nextest tarball is not pinned to its SHA-256".to_owned());
    }
    if ci
        .matches("image: ${{ needs.changes.outputs.image }}")
        .count()
        != 3
    {
        found.push("a containered job does not take its image from the changes job".to_owned());
    }
    if ci.contains("image: \"rust:") {
        found.push("a containered job names the plain Rust image itself".to_owned());
    }
    // A fallback row's `credentials` came to '' and GitHub refused the template
    // of every Linux row (run 50206924493); the runner logs in to ghcr.io with
    // the job token itself when none are given (actions/runner#990).
    if ci.contains("credentials:") {
        found.push(
            "a containered job passes credentials, which a fallback row cannot parse".to_owned(),
        );
    }
    if !ci.contains(&format!("image=\"{base}\"")) {
        found.push(format!("the image step falls back to nothing but {base}"));
    }
    for (name, text) in [("ci.yml", ci), ("ci-image.yml", image)] {
        if !text.contains(TAG_HASH) || !text.contains("${sum:0:16}") {
            found.push(format!(
                "{name} does not name the tag by the hash of the Dockerfile and rust-toolchain.toml"
            ));
        }
    }
    found
}

/// The committed files the image's pins are held to, read whole.
struct Committed {
    dockerfile: String,
    lanes: String,
    toolchain: String,
    action: String,
    ci: String,
    image: String,
}

impl Committed {
    fn read() -> Result<Self, Box<dyn Error>> {
        let dockerfile = read(".github/ci-image/Dockerfile")?;
        let lanes = read("scripts/gate-lanes.toml")?;
        let toolchain = read("rust-toolchain.toml")?;
        let action = read(".github/actions/hosted-rust/action.yml")?;
        let ci = read(".github/workflows/ci.yml")?;
        let image = read(".github/workflows/ci-image.yml")?;
        Ok(Self {
            dockerfile,
            lanes,
            toolchain,
            action,
            ci,
            image,
        })
    }

    fn pins(&self) -> Pins<'_> {
        Pins {
            dockerfile: &self.dockerfile,
            lanes: &self.lanes,
            toolchain: &self.toolchain,
            action: &self.action,
            ci: &self.ci,
            image: &self.image,
        }
    }
}

/// #1282: the image's tag hashes `rust-toolchain.toml` in both workflows, and
/// the image takes its nightly from that file, so a bump of it is a new image.
#[test]
fn the_image_follows_rust_toolchain_toml() -> TestResult {
    let files = Committed::read()?;
    let committed = files.pins();
    let (ci, image) = (&files.ci, &files.image);
    assert_eq!(
        drift(&committed),
        Vec::<String>::new(),
        "the committed files"
    );
    for (name, unhashed) in [("ci.yml", ci), ("ci-image.yml", image)] {
        let broken = unhashed.replacen("Dockerfile rust-toolchain.toml |", "Dockerfile |", 1);
        assert_ne!(&broken, unhashed, "the control edits a real line of {name}");
        let pins = match name {
            "ci.yml" => Pins {
                ci: &broken,
                ..committed
            },
            _ => Pins {
                image: &broken,
                ..committed
            },
        };
        let found = drift(&pins);
        assert!(
            found
                .iter()
                .any(|problem| problem.contains(&format!("{name} does not name the tag"))),
            "{found:?}"
        );
    }
    let unpassed = image.replacen(" --build-arg NIGHTLY=\"${pinned}\"", "", 1);
    assert_ne!(
        &unpassed, image,
        "the control edits a real line of ci-image.yml"
    );
    let found = drift(&Pins {
        image: &unpassed,
        ..committed
    });
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("does not take the nightly")),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn the_image_pins_what_hosted_rust_installs() -> TestResult {
    let files = Committed::read()?;
    let committed = files.pins();
    let (dockerfile, ci) = (&files.dockerfile, &files.ci);
    assert_eq!(
        drift(&committed),
        Vec::<String>::new(),
        "the committed files"
    );
    let controls = [
        (
            "\nARG NIGHTLY\n",
            "\nARG NIGHTLY=nightly-2026-11-11\n",
            "does not take the nightly",
        ),
        ("FROM rust:1.", "FROM rust:0.", "is not built FROM"),
        ("-trixie@sha256:", "-trixie@sha256:0", "is not built FROM"),
        (
            "ARG NEXTEST=0.9.149",
            "ARG NEXTEST=0.9.148",
            "does not bake nextest",
        ),
        (
            "sum=6f82e375",
            "sum=6f82e37",
            "is not pinned to its SHA-256",
        ),
    ];
    for (from, to, named) in controls {
        let broken = dockerfile.replacen(from, to, 1);
        assert_ne!(&broken, dockerfile, "the control edits a real line: {from}");
        let found = drift(&Pins {
            dockerfile: &broken,
            ..committed
        });
        assert!(
            found.iter().any(|problem| problem.contains(named)),
            "{from} -> {to}: {found:?}"
        );
    }
    let elsewhere = ci.replacen("-trixie@sha256:", "-trixie@sha256:0", 1);
    assert_ne!(&elsewhere, ci, "the control edits a real line");
    let found = drift(&Pins {
        ci: &elsewhere,
        ..committed
    });
    assert!(
        found.iter().any(|problem| problem.contains("falls back")),
        "{found:?}"
    );
    let loose = ci.replacen(
        "image: ${{ needs.changes.outputs.image }}",
        "image: \"rust:trixie\"",
        1,
    );
    assert_ne!(&loose, ci, "the control edits a real line");
    let found = drift(&Pins {
        ci: &loose,
        ..committed
    });
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("take its image")),
        "{found:?}"
    );
    let logged = ci.replacen(
        "      image: ${{ needs.changes.outputs.image }}\n",
        "      image: ${{ needs.changes.outputs.image }}\n      credentials: ${{ null }}\n",
        1,
    );
    assert_ne!(&logged, ci, "the control edits a real line");
    let found = drift(&Pins {
        ci: &logged,
        ..committed
    });
    assert!(
        found
            .iter()
            .any(|problem| problem.contains("passes credentials")),
        "{found:?}"
    );
    Ok(())
}

/// Every file under `dir`, at any depth, whose bytes hold `needle`, sorted.
fn naming(dir: &Path, needle: &str) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if fs::read(&path)?
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Source: Dependabot PR 1282, which bumped `rust-toolchain.toml` alone while
/// twenty workflow pins, the lane table and the image still named the old
/// nightly, so the bump went red. The nightly is named in that one file: no
/// workflow, action, image or script repeats it, and a second copy is found.
#[test]
fn the_nightly_is_named_in_rust_toolchain_toml_alone() -> TestResult {
    let channel = quoted(&read("rust-toolchain.toml")?, "channel")?.to_owned();
    let mut copies = naming(&repo().join(".github"), &channel)?;
    copies.extend(naming(&repo().join("scripts"), &channel)?);
    assert_eq!(copies, Vec::<PathBuf>::new(), "files that repeat {channel}");
    let scratch = Bare::new("second-nightly")?;
    let copy = scratch.root.join("bin").join("ci.yml");
    fs::write(&copy, format!("          toolchain: \"{channel}\"\n"))?;
    assert_eq!(
        naming(&scratch.root, &channel)?,
        vec![copy],
        "a second copy is found"
    );
    fs::remove_dir_all(&scratch.root)?;
    Ok(())
}

/// A scratch directory with fake tools on its `bin`.
struct Bare {
    root: PathBuf,
}

impl Bare {
    fn new(case: &str) -> Result<Self, Box<dyn Error>> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-image-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(root.join("bin"))?;
        Ok(Self { root })
    }

    /// Puts an executable shell script named `name` on the fake `PATH`.
    fn tool(&self, name: &str, script: &str) -> TestResult {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    /// Runs `body` under bash with the fake tools and the system's own, and
    /// returns what it wrote to `GITHUB_OUTPUT`, by name.
    fn run(
        &self,
        body: &str,
        env: &[(&str, &str)],
    ) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
        let output = self.root.join("output");
        fs::write(&output, "")?;
        let status = Command::new("/bin/bash")
            .arg("-c")
            .arg(body)
            .current_dir(&self.root)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("GITHUB_OUTPUT", &output)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()?;
        assert!(status.success(), "the step exits 0 whatever the host holds");
        Ok(fs::read_to_string(&output)?
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect())
    }
}

/// The `rustup` of an image: it lists `toolchains` and `components`.
fn rustup(toolchains: &str, components: &str) -> String {
    format!(
        "if [ \"$1 $2\" = 'toolchain list' ]; then printf '%s\\n' {toolchains}; exit 0; fi\n\
         if [ \"$1 $2\" = 'component list' ]; then printf '%s\\n' {components}; exit 0; fi\n\
         exit 1"
    )
}

/// One host the baked-toolchain step is run on, and what it must answer.
struct Host<'host> {
    case: &'host str,
    /// The toolchains and components `rustup` lists, or none for a bare runner.
    rustup: Option<(&'host str, &'host str)>,
    /// The version `cargo-nextest` prints, or none when it is not installed.
    nextest: Option<&'host str>,
    /// The components the job asks for.
    want: &'host str,
    /// Whether the toolchain and nextest installs are skipped.
    skips: (&'host str, &'host str),
}

/// Source: run 48083894659 again. A job that finds the pinned toolchain, its
/// components and nextest in the image skips their install; a bare runner, a
/// toolchain of another date, a missing component and a stale nextest each
/// leave the install on, so the baked path can only skip what is really there.
#[test]
fn a_row_in_the_image_installs_nothing_and_a_bare_runner_installs_everything() -> TestResult {
    let action = read(".github/actions/hosted-rust/action.yml")?;
    let body = step_body(&action, "Look for the baked toolchain and nextest")?;
    let pin = "nightly-2026-11-12";
    let installed = "nightly-2026-11-12-aarch64-unknown-linux-gnu";
    let components = "clippy-aarch64-unknown-linux-gnu rustfmt-aarch64-unknown-linux-gnu cargo-aarch64-unknown-linux-gnu rust-src";
    let hosts = [
        Host {
            case: "baked",
            rustup: Some((installed, components)),
            nextest: Some("0.9.149"),
            want: "clippy,rustfmt",
            skips: ("true", "true"),
        },
        Host {
            case: "other-date",
            rustup: Some(("nightly-2026-11-11-aarch64-unknown-linux-gnu", components)),
            nextest: Some("0.9.149"),
            want: "clippy",
            skips: ("false", "true"),
        },
        Host {
            case: "no-component",
            rustup: Some((
                installed,
                "clippy-aarch64-unknown-linux-gnu cargo-aarch64-unknown-linux-gnu",
            )),
            nextest: Some("0.9.149"),
            want: "clippy,rustfmt",
            skips: ("false", "true"),
        },
        Host {
            case: "stale-nextest",
            rustup: Some((installed, components)),
            nextest: Some("0.9.148"),
            want: "clippy",
            skips: ("true", "false"),
        },
        Host {
            case: "bare-runner",
            rustup: None,
            nextest: None,
            want: "clippy",
            skips: ("false", "false"),
        },
        Host {
            case: "unsuffixed-component",
            rustup: Some((installed, components)),
            nextest: Some("0.9.149"),
            want: "clippy, rust-src",
            skips: ("true", "true"),
        },
    ];
    for host in hosts {
        let bare = Bare::new(host.case)?;
        if let Some((toolchains, comps)) = host.rustup {
            bare.tool("rustup", &rustup(toolchains, comps))?;
        }
        if let Some(version) = host.nextest {
            bare.tool(
                "cargo-nextest",
                &format!("echo 'cargo-nextest {version} (abc 2026-12-01)'"),
            )?;
        }
        let vars = [
            ("PIN", pin),
            ("WANT", host.want),
            ("NEXTEST_WANT", "0.9.149"),
        ];
        let written = bare.run(&body, &vars)?;
        let (toolchain, nextest) = host.skips;
        assert_eq!(
            written.get("toolchain").map(String::as_str),
            Some(toolchain),
            "{}",
            host.case
        );
        assert_eq!(
            written.get("nextest").map(String::as_str),
            Some(nextest),
            "{}",
            host.case
        );
        fs::remove_dir_all(&bare.root)?;
    }
    for skip in ["Pin Rust", "Install cargo-nextest"] {
        let step = action
            .split("- name: ")
            .find(|step| step.starts_with(skip))
            .ok_or("a step the baked path skips is gone")?;
        let condition = step
            .lines()
            .find_map(|line| line.trim().strip_prefix("if: "))
            .ok_or("an install step runs whatever the image holds")?;
        assert!(
            condition.contains("steps.baked.outputs."),
            "{skip} is skipped by what the image holds: {condition}"
        );
    }
    Ok(())
}

/// Source: the same run. A row that cannot pull the image must still run, so
/// the changes job names the baked tag only when the registry answers for it,
/// anonymously as a job container pulls, and otherwise the plain Rust image
/// the rows ran in before, which `hosted-rust` installs into.
#[test]
fn a_row_runs_in_the_baked_tag_it_can_pull_and_in_the_plain_image_when_it_cannot() -> TestResult {
    let ci = read(".github/workflows/ci.yml")?;
    let body = step_body(&ci, "Set up the CI image the Linux rows run in")?;
    let lanes = read("scripts/gate-lanes.toml")?;
    let release = quoted(&lanes, "release")?;
    let dockerfile = read(".github/ci-image/Dockerfile")?;
    let toolchain = read("rust-toolchain.toml")?;
    let tag = "ghcr.io/logical-works-inc/lgwks-ci:";
    for (case, answers, baked) in [
        ("published", 0, true),
        ("absent", 1, false),
        ("registry-down", 125, false),
    ] {
        let bare = Bare::new(case)?;
        bare.tool(
            "docker",
            &format!("test \"$1 $2\" = 'manifest inspect' && exit {answers}\nexit 99"),
        )?;
        // The step runs on an Ubuntu runner, which has GNU `sha256sum`; the Mac's copy gets one shim.
        if !["/usr/bin/sha256sum", "/bin/sha256sum"]
            .iter()
            .any(|path| Path::new(path).exists())
        {
            bare.tool("sha256sum", "exec /usr/bin/shasum -a 256 \"$@\"")?;
        }
        let dir = bare.root.join(".github/ci-image");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("Dockerfile"), &dockerfile)?;
        fs::write(bare.root.join("rust-toolchain.toml"), &toolchain)?;
        let written = bare.run(&body, &[])?;
        let image = written.get("image").ok_or("the step names no image")?;
        if baked {
            assert!(
                image.starts_with(tag) && image.len() == tag.len().saturating_add(16),
                "{case}: {image}"
            );
        } else {
            assert_eq!(Some(image.as_str()), base(&dockerfile, release), "{case}");
        }
        fs::remove_dir_all(&bare.root)?;
    }
    Ok(())
}

/// Every way `ci-image.yml` can publish an image it should not, by name.
fn publish_problems(text: &str) -> Vec<String> {
    let required = [
        (
            "runs-on: ubuntu-24.04-arm",
            "the image builds on no hosted arm64 runner",
        ),
        ("packages: write", "the job cannot push to GHCR"),
        (
            "github.event.pull_request.head.repo.full_name == github.repository",
            "a fork's pull request builds an image",
        ),
        (
            "github.actor != 'dependabot[bot]'",
            "a Dependabot pull request, whose token is read-only, pushes an image",
        ),
        ("docker manifest inspect", "an existing tag is built again"),
        (
            "docker run --rm",
            "the image is pushed before it is run once",
        ),
        ("docker push", "the image is never pushed"),
    ];
    let mut found: Vec<String> = required
        .iter()
        .filter(|&&(needle, _)| !text.contains(needle))
        .map(|&(_, problem)| problem.to_owned())
        .collect();
    if let (Some(run), Some(push)) = (text.find("docker run --rm"), text.find("docker push"))
        && push < run
    {
        found.push("the image is pushed before it is run once".to_owned());
    }
    found
}

#[test]
fn the_image_workflow_builds_a_new_tag_once_and_only_from_this_repository() -> TestResult {
    let text = read(".github/workflows/ci-image.yml")?;
    assert_eq!(
        publish_problems(&text),
        Vec::<String>::new(),
        "the committed workflow"
    );
    let controls = [
        (
            "docker manifest inspect",
            "docker manifest ls",
            "an existing tag is built again",
        ),
        (
            "github.event.pull_request.head.repo.full_name == github.repository",
            "true",
            "a fork's pull request",
        ),
        (
            "github.actor != 'dependabot[bot]'",
            "true",
            "a Dependabot pull request",
        ),
        ("packages: write", "packages: read", "cannot push"),
        ("docker run --rm", "docker run", "pushed before it is run"),
    ];
    for (from, to, named) in controls {
        let broken = text.replacen(from, to, 1);
        assert_ne!(broken, text, "the control edits a real line: {from}");
        let found = publish_problems(&broken);
        assert!(
            found.iter().any(|problem| problem.contains(named)),
            "{from}: {found:?}"
        );
    }
    Ok(())
}
