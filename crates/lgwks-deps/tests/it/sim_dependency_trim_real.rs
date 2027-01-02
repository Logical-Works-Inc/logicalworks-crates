//! Main's trim of an old dependency build (ADR 0137), held to what the real
//! cargo reads and rebuilds, not to fingerprint files a test invented.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::sim_workspace_layer::{action, checkout, run, touch};

const PACK: &str = "Pack the workspace crates' build";

/// The stamp main's restore leaves, in the past of any run.
const STAMPED: u64 = 1_700_000_000;

/// The kinds of cargo call `ci.yml` makes.
const CALLS: [&[&str]; 5] = [
    &["build"],
    &["check", "--all-targets"],
    &["test", "--no-run"],
    &["build", "--release"],
    &["doc"],
];

fn write(ws: &Path, rel: &str, text: &str) -> Result<(), Failure> {
    touch(ws, rel)?;
    fs::write(ws.join(rel), text)?;
    Ok(())
}

fn manifest(name: &str, extra: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{extra}")
}

/// The app's manifest, with or without the dependency the new lock drops.
fn app(with_gone: bool) -> String {
    let gone = if with_gone {
        "gone = { path = \"../gone\" }\n"
    } else {
        ""
    };
    manifest(
        "app",
        &format!(
            "[dependencies]\nplain = {{ path = \"../plain\" }}\nmac = {{ path = \"../mac\" }}\n{gone}"
        ),
    )
}

fn workspace(ws: &Path) -> Result<(), Failure> {
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"app\"]\n".to_owned(),
        ),
        ("app/Cargo.toml", app(true)),
        (
            "app/src/main.rs",
            "fn main() { let _ = plain::ONE + mac::one!(); }\n".to_owned(),
        ),
        ("plain/Cargo.toml", manifest("plain", "")),
        (
            "plain/build.rs",
            "fn main() -> std::io::Result<()> {\n    println!(\"cargo::rerun-if-changed=build.rs\");\n    let out = std::env::var(\"OUT_DIR\").map_err(std::io::Error::other)?;\n    std::fs::write(format!(\"{out}/one.rs\"), \"pub const ONE: u8 = 1;\")\n}\n"
                .to_owned(),
        ),
        (
            "plain/src/lib.rs",
            "include!(concat!(env!(\"OUT_DIR\"), \"/one.rs\"));\n".to_owned(),
        ),
        (
            "mac/Cargo.toml",
            manifest("mac", "[lib]\nproc-macro = true\n"),
        ),
        (
            "mac/src/lib.rs",
            "#[proc_macro]\npub fn one(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    proc_macro::TokenStream::from(proc_macro::TokenTree::Literal(proc_macro::Literal::u8_suffixed(1)))\n}\n"
                .to_owned(),
        ),
        ("gone/Cargo.toml", manifest("gone", "")),
        ("gone/src/lib.rs", String::new()),
    ];
    for (rel, text) in files {
        write(ws, rel, &text)?;
    }
    Ok(())
}

/// Runs cargo in `ws` and returns what it said.
fn cargo(ws: &Path, call: &[&str], mtime_on_use: bool) -> Result<String, Failure> {
    let mut command = Command::new(env!("CARGO"));
    command
        .args(call)
        .args(["--offline", "--verbose"])
        .current_dir(ws)
        .env("CARGO_TARGET_DIR", ws.join("target"))
        .env("CARGO_BUILD_BUILD_DIR", ws.join("target"))
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_BUILD_WARNINGS", "warn")
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_UNSTABLE_MTIME_ON_USE");
    if mtime_on_use {
        command.env("CARGO_UNSTABLE_MTIME_ON_USE", "true");
    }
    let output = command.output()?;
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return refuse(format!("cargo {call:?} failed: {said}"));
    }
    Ok(said)
}

/// Every file under `dir`.
fn files_under(dir: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut pending = vec![dir.to_path_buf()];
    let mut found = Vec::new();
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(next)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

fn date(path: &Path, seconds: u64) -> Result<(), Failure> {
    let at = UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or("the date is past this platform's clock")?;
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(at)?;
    Ok(())
}

fn date_all(dir: &Path, seconds: u64) -> Result<(), Failure> {
    for path in files_under(dir)? {
        date(&path, seconds)?;
    }
    Ok(())
}

/// The files of the dropped crate's units (rustdoc's pages carry no hash).
fn gone_files(target: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found = files_under(target)?;
    found.retain(|path| {
        let text = path.to_string_lossy();
        !text.contains("/doc/") && (text.contains("/gone-") || text.contains("/libgone-"))
    });
    Ok(found)
}

/// The environment of the pack step for a main job that restored a build.
fn trim_env(scratch: &Path, job: &str) -> Result<Vec<(&'static str, String)>, Failure> {
    let stamp = scratch.join("temp/lgwks-deps-laid");
    fs::write(&stamp, "")?;
    date(&stamp, STAMPED)?;
    Ok(vec![
        ("JOB", job.to_owned()),
        ("LGWKS_DEPS_LAID", stamp.display().to_string()),
        ("LGWKS_DEPS_ROOT", "ws".to_owned()),
    ])
}

fn pack(scratch: &Path, env: &[(&str, String)]) -> Result<(), Failure> {
    let ran = run(scratch, &step_body(&action("kache-report")?, PACK)?, env)?;
    if !ran.succeeded {
        return refuse("the pack step failed");
    }
    Ok(())
}

/// A target built by `call` from the old manifest, every file dated before the
/// stamp, and the manifest then moved to the new one.
fn restored(label: &str, call: &[&str]) -> Result<(PathBuf, PathBuf), Failure> {
    let scratch = checkout(label)?;
    let ws = scratch.join("checkout/ws");
    fs::remove_dir_all(&ws)?;
    workspace(&ws)?;
    cargo(&ws, call, false)?;
    date_all(&ws, STAMPED - 60)?;
    write(&ws, "app/Cargo.toml", &app(false))?;
    date_all(&ws.join("app"), STAMPED - 60)?;
    Ok((scratch, ws))
}

#[test]
fn sim_real_cargo_rebuilds_nothing_after_mains_trim() -> Result<(), Failure> {
    // Main starts from last week's build, cargo reads what it still needs, and the trim runs. If it
    // takes one file cargo needed, main saves a holed entry under a key that hits exactly for ever.
    for (index, call) in CALLS.iter().enumerate() {
        let (scratch, ws) = restored(&format!("real-trim-{index}"), call)?;
        let target = ws.join("target");
        if gone_files(&target)?.is_empty() {
            return refuse(format!("{call:?}: the old build holds no `gone` unit"));
        }
        cargo(&ws, call, true)?;
        pack(&scratch, &trim_env(&scratch, "success")?)?;
        let left = gone_files(&target)?;
        let said = cargo(&ws, call, false)?;
        let rebuilt: Vec<&str> = said
            .lines()
            .filter(|line| {
                let line = line.trim_start();
                ["Compiling ", "Checking ", "Documenting ", "Dirty "]
                    .iter()
                    .any(|verb| line.starts_with(verb))
            })
            .collect();
        if !left.is_empty() || !rebuilt.is_empty() {
            return refuse(format!("{call:?}: left {left:?}; rebuilt {rebuilt:?}"));
        }
        fs::remove_dir_all(&scratch)?;
    }
    Ok(())
}

#[test]
fn a_job_that_did_not_succeed_or_read_nothing_keeps_every_file() -> Result<(), Failure> {
    // A cancelled run, a red test, or a push whose every cargo step was skipped has not proved any
    // unit unused; the entry it leaves must be the one it restored.
    let (scratch, ws) = restored("real-keep", CALLS[0])?;
    let target = ws.join("target");
    let mut before = files_under(&target)?;
    before.sort();
    // `success` comes first, while no cargo call has read anything since the stamp.
    for (job, reads) in [
        ("success", false),
        ("failure", true),
        ("cancelled", true),
        ("", true),
    ] {
        if reads {
            cargo(&ws, CALLS[0], true)?;
        }
        pack(&scratch, &trim_env(&scratch, job)?)?;
        let lost: Vec<&PathBuf> = before.iter().filter(|path| !path.exists()).collect();
        if !lost.is_empty() {
            return refuse(format!("job {job:?} lost {lost:?}"));
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}
