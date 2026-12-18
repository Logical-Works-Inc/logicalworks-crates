//! The workspace layer (ADR 0128): main's build of the workspace crates, packed
//! at the end of a job and laid over the next run's dependency build.
//!
//! Source: queue run 50282535625. rust-cache saves dependencies alone, so the
//! all-targets job compiled every workspace crate for 222 s and each Linux
//! shard for 73 to 101 s. Requirement proved: the kache-report action's
//! `Pack the workspace crates' build` step archives every file cargo wrote for
//! a workspace package or target, under any profile and target triple, and no
//! file of a dependency, however close its name; and the hosted-rust action's
//! `Lay main's workspace crates over the dependency build` step unpacks it into
//! the workspace's `target` beside what is there, and names the archive to save
//! only on a run that saves.
//!
//! The oracle is the file list a seed draws from names cargo would write, kept
//! apart from the step's text: a member's files, then dependencies whose names
//! share a prefix, a suffix or a `lib` with a member's.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// Seeds per sweep. Each seed spawns one bash and one `cargo metadata`.
const SEEDS: u64 = 12;

/// The packing step, in the kache-report action.
const PACK: &str = "Pack the workspace crates' build";

/// The unpacking step, in the hosted-rust action.
const LAY: &str = "Lay main's workspace crates over the dependency build";

/// The workspace root under the checkout, nested as `bench/async` is.
const ROOT: &str = "ws";

/// The blobs a layer was built from, at the root of its `target`.
const RECORD: &str = ".lgwks-ws-sources";

/// Sources of the checkout: unchanged, edited by the pull request, unchanged.
const SOURCES: [&str; 3] = [
    "ws/alpha_core/src/lib.rs",
    "ws/beta-tool/src/main.rs",
    "ws/beta-tool/tests/it.rs",
];

/// The time a checkout writes its sources at, in seconds since 1970 (2027-01-15).
const CHECKOUT_TIME: u64 = 1_800_000_000;

/// Whether `path` was last modified before 2001, as `touch -t 200001010000` sets it.
fn older_than_2001(path: &Path) -> Result<bool, Failure> {
    let modified = fs::metadata(path)?.modified()?;
    let cutoff = UNIX_EPOCH
        .checked_add(Duration::from_secs(978_307_200))
        .ok_or("2001 is past this platform's clock")?;
    Ok(modified < cutoff)
}

/// Profile directories cargo writes under `target`.
const PROFILES: [&str; 4] = ["debug", "ci-bot", "ci-it", "release"];

/// The text of `.github/actions/<name>/action.yml`.
fn action(name: &str) -> Result<String, Failure> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.github/actions")
        .join(name)
        .join("action.yml");
    Ok(fs::read_to_string(path)?)
}

/// What one run of a step left behind.
struct Ran {
    /// Whether bash exited zero.
    succeeded: bool,
    /// `GITHUB_OUTPUT` afterwards.
    output: String,
    /// `GITHUB_ENV` afterwards.
    exported: String,
}

/// A checkout holding a two-member workspace at [`ROOT`], with its lockfile.
fn checkout(label: &str) -> Result<PathBuf, Failure> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-ws-layer-{label}"));
    if scratch.exists() {
        fs::remove_dir_all(&scratch)?;
    }
    let ws = scratch.join("checkout").join(ROOT);
    fs::create_dir_all(ws.join("alpha_core/src"))?;
    fs::create_dir_all(ws.join("beta-tool/src"))?;
    fs::create_dir_all(ws.join("beta-tool/tests"))?;
    fs::create_dir_all(scratch.join("home"))?;
    fs::create_dir_all(scratch.join("temp"))?;
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"alpha_core\", \"beta-tool\"]\n",
    )?;
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
    };
    fs::write(ws.join("alpha_core/Cargo.toml"), package("alpha_core"))?;
    fs::write(ws.join("alpha_core/src/lib.rs"), "")?;
    fs::write(ws.join("beta-tool/Cargo.toml"), package("beta-tool"))?;
    fs::write(ws.join("beta-tool/src/main.rs"), "fn main() {}\n")?;
    fs::write(ws.join("beta-tool/tests/it.rs"), "")?;
    let locked = Command::new(env!("CARGO"))
        .args(["generate-lockfile", "--offline"])
        .current_dir(&ws)
        .env("CARGO_HOME", scratch.join("home"))
        .stderr(Stdio::null())
        .status()?;
    if !locked.success() {
        return refuse("cargo generate-lockfile failed on the scratch workspace");
    }
    git(&scratch, &["init", "-q"])?;
    git(&scratch, &["add", "."])?;
    git(
        &scratch,
        &[
            "-c",
            "user.name=sim",
            "-c",
            "user.email=sim@invalid",
            "commit",
            "-qm",
            "fixture",
        ],
    )?;
    Ok(scratch)
}

/// Runs git in the checkout of `scratch`, with no user or system config.
fn git(scratch: &Path, args: &[&str]) -> Result<String, Failure> {
    let out = Command::new("git")
        .args(args)
        .current_dir(scratch.join("checkout"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch.join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !out.status.success() {
        return refuse(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// Runs `body` under bash in the checkout of `scratch`, with exactly `env`.
fn run(scratch: &Path, body: &str, env: &[(&str, String)]) -> Result<Ran, Failure> {
    let output = scratch.join("output");
    let exported = scratch.join("env");
    fs::write(&output, "")?;
    fs::write(&exported, "")?;
    let cargo_dir = Path::new(env!("CARGO"))
        .parent()
        .ok_or("cargo has no directory")?;
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(body)
        .current_dir(scratch.join("checkout"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", cargo_dir.display()))
        .env("HOME", scratch.join("home"))
        .env("CARGO_HOME", scratch.join("home"))
        .env("RUNNER_TEMP", scratch.join("temp"))
        .env("GITHUB_OUTPUT", &output)
        .env("GITHUB_ENV", &exported)
        .envs(env.iter().map(|pair| (pair.0, pair.1.as_str())))
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    Ok(Ran {
        succeeded: status.success(),
        output: fs::read_to_string(&output)?,
        exported: fs::read_to_string(&exported)?,
    })
}

/// Writes an empty file at `rel` under `target`.
fn touch(target: &Path, rel: &str) -> Result<(), Failure> {
    let path = target.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, "")?;
    Ok(())
}

/// The files cargo writes for the two members in profile directory `dir`: the
/// flat layout (`deps/`, `.fingerprint/`) and the per-package one
/// (`build/<package>/<hash>/`) the current nightly writes.
fn member_files(rng: &mut Rng, dir: &str, windows: bool) -> Vec<String> {
    let lib = format!("{:016x}", rng.next_u64());
    let bin = format!("{:016x}", rng.next_u64());
    let test = format!("{:016x}", rng.next_u64());
    let exe = if windows { ".exe" } else { "" };
    let mut files = vec![
        format!("{dir}/deps/alpha_core-{lib}.d"),
        format!("{dir}/deps/libalpha_core-{lib}.rlib"),
        format!("{dir}/deps/libalpha_core-{lib}.rmeta"),
        format!("{dir}/.fingerprint/alpha_core-{lib}/lib-alpha_core"),
        format!("{dir}/.fingerprint/alpha_core-{lib}/lib-alpha_core.json"),
        format!("{dir}/.fingerprint/beta-tool-{bin}/bin-beta-tool"),
        format!("{dir}/.fingerprint/beta-tool-{test}/test-integration-test-it"),
        format!("{dir}/deps/beta_tool-{bin}{exe}"),
        format!("{dir}/deps/it-{test}{exe}"),
        format!("{dir}/deps/it-{test}.d"),
        format!("{dir}/beta-tool{exe}"),
        format!("{dir}/beta-tool.d"),
        format!("{dir}/libalpha_core.rlib"),
        format!("{dir}/libalpha_core.d"),
        format!("{dir}/build/alpha_core/{lib}/out/libalpha_core-{lib}.rlib"),
        format!("{dir}/build/alpha_core/{lib}/fingerprint/lib-alpha_core.json"),
        format!("{dir}/build/beta-tool/{test}/out/it-{test}{exe}"),
        format!("{dir}/build/beta-tool/{test}/fingerprint/output-test-integration-test-it"),
    ];
    if windows {
        files.push(format!("{dir}/deps/beta_tool-{bin}.pdb"));
    }
    files
}

/// Files of dependencies whose names lie close to a member's, and cargo's own.
fn other_files(rng: &mut Rng, dir: &str) -> Vec<String> {
    let mut files = vec![
        format!("{dir}/.cargo-lock"),
        "CACHEDIR.TAG".to_owned(),
        ".rustc_info.json".to_owned(),
    ];
    for name in [
        "serde",
        "libc",
        "alpha_core_ext",
        "alpha",
        "it_utils",
        "core",
        "beta",
    ] {
        let hash = format!("{:016x}", rng.next_u64());
        files.push(format!("{dir}/deps/{name}-{hash}.d"));
        files.push(format!("{dir}/deps/lib{name}-{hash}.rlib"));
        files.push(format!("{dir}/.fingerprint/{name}-{hash}/lib-{name}"));
        files.push(format!("{dir}/build/{name}-{hash}/out/generated.rs"));
        files.push(format!(
            "{dir}/build/{name}/{hash}/out/lib{name}-{hash}.rlib"
        ));
    }
    files
}

/// The paths `archive` holds, `./` removed, directories left out.
fn listed(archive: &Path) -> Result<BTreeSet<String>, Failure> {
    let out = Command::new("tar").arg("-tf").arg(archive).output()?;
    if !out.status.success() {
        return refuse(format!("tar could not list {}", archive.display()));
    }
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .map(|line| line.trim_start_matches("./").to_owned())
        .filter(|line| !line.is_empty() && !line.ends_with('/'))
        .collect())
}

/// One seed: a target of members and near-miss dependencies, packed.
fn pack_case(scratch: &Path, rng: &mut Rng, trace: &mut Trace) -> Result<(), Failure> {
    let target = scratch.join("checkout").join(ROOT).join("target");
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    let windows = rng.coin();
    let mut expected = BTreeSet::new();
    let mut every = Vec::new();
    for _ in 0..rng.between(1, 3) {
        let profile = *rng.pick(&PROFILES).ok_or("no profile")?;
        let dir = if rng.coin() {
            format!("x86_64-unknown-linux-gnu/{profile}")
        } else {
            profile.to_owned()
        };
        let members = member_files(rng, &dir, windows);
        expected.extend(members.iter().cloned());
        every.extend(members);
        every.extend(other_files(rng, &dir));
    }
    for rel in &every {
        touch(&target, rel)?;
    }
    expected.insert(RECORD.to_owned());
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    let env = [
        ("LGWKS_WS_LAYER", layer.display().to_string()),
        ("LGWKS_WS_ROOT", ROOT.to_owned()),
    ];
    let ran = run(scratch, &step_body(&action("kache-report")?, PACK)?, &env)?;
    if !ran.succeeded || !ran.output.lines().any(|line| line == "layer=true") {
        return refuse(format!(
            "the pack step failed or saved nothing: {:?}",
            ran.output
        ));
    }
    let got = listed(&layer)?;
    if got != expected {
        let missing: Vec<_> = expected.difference(&got).collect();
        let extra: Vec<_> = got.difference(&expected).collect();
        return refuse(format!("missing {missing:?}, extra {extra:?}"));
    }
    trace.record(&got.into_iter().collect::<Vec<_>>().join("|"));
    Ok(())
}

#[test]
fn the_layer_packs_every_workspace_unit_and_no_dependency() -> Result<(), Failure> {
    // A seed lays out one to three profiles, some under a target triple, each
    // with a lib, a bin with a dash in its package name, an integration test,
    // their uplifted copies, and dependencies named `alpha`, `alpha_core_ext`,
    // `core`, `libc` and `beta`; only the members' files may be archived.
    let scratch = checkout("pack")?;
    replay_sweep("workspace layer pack", SEEDS, |rng, trace| {
        pack_case(&scratch, rng, trace)
    })?;
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn a_job_without_a_layer_to_save_packs_nothing() -> Result<(), Failure> {
    // A pull request, a row that opted out, and a main row whose target holds
    // no workspace file each pass without naming an archive to save.
    let scratch = checkout("none")?;
    let body = step_body(&action("kache-report")?, PACK)?;
    let unset = run(&scratch, &body, &[])?;
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    let env = [
        ("LGWKS_WS_LAYER", layer.display().to_string()),
        ("LGWKS_WS_ROOT", ROOT.to_owned()),
    ];
    let empty = run(&scratch, &body, &env)?;
    fs::remove_dir_all(&scratch)?;
    if !unset.succeeded || !unset.output.is_empty() {
        return refuse(format!(
            "with no layer named the step wrote {:?}",
            unset.output
        ));
    }
    if !empty.succeeded || empty.output.contains("layer=true") {
        return refuse(format!("an empty target was saved: {:?}", empty.output));
    }
    Ok(())
}

#[test]
fn the_layer_lays_over_the_dependency_build_and_only_a_saving_run_names_it() -> Result<(), Failure>
{
    // The archive's files join the target beside the dependency build already
    // there; the save is named only when the run saves, and a miss lays nothing.
    let scratch = checkout("lay")?;
    let packed = scratch.join("packed");
    touch(&packed, "debug/deps/libalpha_core-00112233aabbccdd.rlib")?;
    fs::write(packed.join(RECORD), git(&scratch, &["ls-files", "-s"])?)?;
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    let made = Command::new("tar")
        .arg("-cf")
        .arg(&layer)
        .arg("-C")
        .arg(&packed)
        .arg(".")
        .status()?;
    if !made.success() {
        return refuse("tar could not build the fixture archive");
    }
    let target = scratch.join("checkout").join(ROOT).join("target");
    touch(&target, "debug/deps/libserde-0011223344556677.rlib")?;
    // The pull request edits one source after main built the layer.
    let checkout_dir = scratch.join("checkout");
    fs::write(
        checkout_dir.join(ROOT).join("beta-tool/src/main.rs"),
        "fn main() { }\n",
    )?;
    git(&scratch, &["add", "."])?;
    let body = step_body(&action("hosted-rust")?, LAY)?;
    let mut verdicts = Vec::new();
    for (save, matched) in [("true", "v0-ws-k-1"), ("false", "v0-ws-k-1"), ("true", "")] {
        let env = [
            ("WORKSPACE", ROOT.to_owned()),
            ("LAYER", layer.display().to_string()),
            ("MATCHED", matched.to_owned()),
            ("SAVE", save.to_owned()),
            ("KEY", "v0-ws-k-2".to_owned()),
        ];
        let laid_before = target.join("debug/deps/libalpha_core-00112233aabbccdd.rlib");
        if laid_before.exists() {
            fs::remove_file(&laid_before)?;
        }
        for source in SOURCES {
            fs::File::options()
                .write(true)
                .open(checkout_dir.join(source))?
                .set_modified(UNIX_EPOCH + Duration::from_secs(CHECKOUT_TIME))?;
        }
        let ran = run(&scratch, &body, &env)?;
        // Only the unchanged sources go back before the layer's build.
        let old = SOURCES
            .iter()
            .map(|source| older_than_2001(&checkout_dir.join(source)))
            .collect::<Result<Vec<_>, _>>()?;
        if old != [!matched.is_empty(), false, !matched.is_empty()] {
            return refuse(format!("matched {matched:?}: old {old:?} for {SOURCES:?}"));
        }
        let laid = laid_before.exists();
        let kept = target
            .join("debug/deps/libserde-0011223344556677.rlib")
            .exists();
        let named = ran.exported.contains("LGWKS_WS_KEY=v0-ws-k-2\n")
            && ran
                .exported
                .contains(&format!("LGWKS_WS_LAYER={}\n", layer.display()))
            && ran.exported.contains(&format!("LGWKS_WS_ROOT={ROOT}\n"));
        verdicts.push((
            save,
            matched,
            ran.succeeded,
            laid,
            kept,
            named,
            ran.exported,
        ));
    }
    fs::remove_dir_all(&scratch)?;
    for (save, matched, succeeded, laid, kept, named, exported) in verdicts {
        let want_laid = !matched.is_empty();
        let want_named = save == "true";
        if !succeeded || laid != want_laid || !kept || named != want_named {
            return refuse(format!(
                "save {save}, matched {matched:?}: ok {succeeded}, laid {laid}, kept {kept}, named {named}: {exported:?}"
            ));
        }
    }
    Ok(())
}

#[test]
fn an_it_group_row_never_reads_another_groups_layer() -> Result<(), Failure> {
    // A group row's wrapper passes a cfg cargo does not fingerprint, so a layer
    // saved by one group would serve its artifacts to another.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml");
    let text = fs::read_to_string(path)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut seen = 0_u32;
    for (index, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with("workspace-cache:") {
            continue;
        }
        seen += 1;
        let job_start = lines.iter().take(index).rposition(|above| {
            above.starts_with("  ") && !above.starts_with("   ") && above.trim_end().ends_with(':')
        });
        let job = job_start
            .and_then(|start| lines.get(start..index))
            .ok_or("no job above the line")?;
        let grouped = job.iter().any(|row| row.contains("it_group"));
        if grouped && line.trim() != "workspace-cache: ${{ matrix.it_group && 'false' || 'true' }}"
        {
            return refuse(format!(
                "ci.yml:{}: a grouped job takes the layer: {line}",
                index + 1
            ));
        }
    }
    if seen == 0 {
        return refuse("no row of ci.yml takes the workspace layer");
    }
    Ok(())
}
