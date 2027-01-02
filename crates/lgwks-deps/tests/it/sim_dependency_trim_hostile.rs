//! The trim of main's dependency build and the keys beside it (ADR 0137), under
//! file names and base commits the authors did not draw.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim_dependency_trim::date;
use crate::sim_workspace_layer::{action, checkout, run, touch};

const PACK: &str = "Pack the workspace crates' build";
const STAMPED: u64 = 1_700_000_000;

fn old(root: &Path, rel: &str) -> Result<(), Failure> {
    touch(root, rel)?;
    date(&root.join(rel), STAMPED - 60)
}

/// Runs the pack step as a green main job that began from an older build.
fn trim(scratch: &Path) -> Result<(), Failure> {
    let laid = scratch.join("temp/lgwks-deps-laid");
    fs::write(&laid, "")?;
    date(&laid, STAMPED)?;
    let env = [
        ("JOB", "success".to_owned()),
        ("LGWKS_DEPS_LAID", laid.display().to_string()),
        ("LGWKS_DEPS_ROOT", "ws".to_owned()),
    ];
    if !run(scratch, &step_body(&action("kache-report")?, PACK)?, &env)?.succeeded {
        return refuse("the step failed");
    }
    Ok(())
}

/// Every file of one unit, in the layouts and name shapes cargo and build scripts write.
fn unit(name: &str, hash: &str, dir: &str) -> Vec<String> {
    vec![
        format!("{dir}/.fingerprint/{name}-{hash}/lib-{name}"),
        format!("{dir}/deps/lib{name}-{hash}.rlib"),
        format!("{dir}/deps/{name}-{hash}.{name}.9f-cgu.0.rcgu.o"),
        format!("{dir}/deps/{name}-{hash}.dSYM/Contents/Info.plist"),
        format!("{dir}/build/{name}/{hash}/out/-rf"),
        format!("{dir}/build/{name}/{hash}/out/a b 'c' \"d\" *.h"),
        format!("{dir}/build/{name}-{hash}/out/back\\slash"),
        format!("{dir}/build/{name}-{hash}/out/0123456789abcdef/nested.o"),
    ]
}

#[test]
fn whatever_a_build_script_names_its_files_only_unread_units_lose_them() -> Result<(), Failure> {
    // A C dependency writes `-rf`, globs, quotes, backslashes, newlines and a hex folder.
    let scratch = checkout("trim-hostile-names")?;
    let target = scratch.join("checkout/ws/target");
    replay_sweep("trim hostile names", 8, |rng, trace| {
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        let (mut kept, mut dropped) = (BTreeSet::new(), BTreeSet::new());
        for index in 0..5_u32 {
            let hash = format!("{:016x}", rng.next_u64());
            let dir = *rng
                .pick(&["debug", "x86_64-pc-windows-msvc/ci-bot"])
                .ok_or("no profile")?;
            let files = unit(&format!("p{index}"), &hash, dir);
            for rel in &files {
                old(&target, rel)?;
            }
            // The first unit is read and the second never, so each seed has both.
            let read = index == 0 || (index > 1 && rng.coin());
            if read {
                let one = rng.pick(&files).ok_or("no file")?;
                date(&target.join(one), STAMPED + 60)?;
                kept.extend(files);
            } else {
                dropped.extend(files);
            }
            let odd = format!("{dir}/build/p{index}-{hash}/out/two\nlines");
            old(&target, &odd)?;
            kept.insert(odd);
        }
        for rel in [".rustc_info.json", "debug/libp1.rlib", "debug/p1.d"] {
            old(&target, rel)?;
            kept.insert(rel.to_owned());
        }
        trim(&scratch)?;
        for rel in &kept {
            if !target.join(rel).exists() {
                return refuse(format!("a file that must stay is gone: {rel:?}"));
            }
        }
        for rel in &dropped {
            if target.join(rel).exists() {
                return refuse(format!("an unread unit's file stayed: {rel:?}"));
            }
        }
        trace.record_number("dropped", dropped.len());
        Ok(())
    })?;
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn a_push_whose_before_commit_cannot_be_read_still_keys_its_build() -> Result<(), Failure> {
    // A force push, a first push (all zeros) or a dead API must not turn main red, and
    // main never asks a second build for the old lock's entry.
    let scratch = checkout("deps-key-before")?;
    let checkout_dir = scratch.join("checkout");
    fs::write(checkout_dir.join("rust-toolchain.toml"), "[toolchain]\n")?;
    let curl = scratch.join("bin/curl");
    touch(&scratch, "bin/curl")?;
    fs::write(
        &curl,
        "#!/bin/sh\n[ \"$MODE\" = dead ] && exit 22\nwhile [ $# -gt 1 ]; do [ \"$1\" = --output ] && cp ws/Cargo.lock \"$2\" && printf '\\n[[package]]\\nname = \"gone\"\\nversion = \"1.0.0\"\\nsource = \"registry+x\"\\n' >> \"$2\"; shift; done\n",
    )?;
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755))?;
    let cargo_dir = Path::new(env!("CARGO"))
        .parent()
        .ok_or("cargo has no directory")?;
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        scratch.join("bin").display(),
        cargo_dir.display()
    );
    let body = step_body(
        &action("hosted-rust")?,
        "Key the dependency build by what it is compiled from",
    )?;
    let zeros = "0".repeat(40);
    for (reference, before, mode, moved) in [
        ("refs/heads/main", zeros.as_str(), "dead", false),
        ("refs/heads/main", "", "ok", false),
        ("refs/heads/main", "abc", "ok", true),
        ("refs/pull/1/merge", "abc", "ok", true),
        ("refs/pull/1/merge", "abc", "dead", false),
    ] {
        let env = [
            ("PATH", path.clone()),
            ("MODE", mode.to_owned()),
            ("WORKSPACE", "ws".to_owned()),
            ("BASE_SHA", before.to_owned()),
            ("GH_TOKEN", "t".to_owned()),
            ("GITHUB_REF", reference.to_owned()),
            ("GITHUB_API_URL", "http://invalid".to_owned()),
            ("GITHUB_REPOSITORY", "o/r".to_owned()),
        ];
        let ran = run(&scratch, &body, &env)?.succeeded;
        let output = fs::read_to_string(scratch.join("output"))?;
        let get = |key: &str| output.lines().find_map(|line| line.strip_prefix(key));
        let (Some(hash), Some(base), Some(also)) = (get("hash="), get("base="), get("also="))
        else {
            return refuse(format!("{reference} {mode}: exit {ran}, output {output:?}"));
        };
        let base_is_right = if moved {
            base != "none" && base != hash
        } else {
            base == "none"
        };
        let also_is_right = also
            == if reference == "refs/heads/main" {
                "none"
            } else {
                base
            };
        if !ran || !base_is_right || !also_is_right {
            return refuse(format!(
                "{reference} {before:?} {mode}: base {base}, also {also}, hash {hash}"
            ));
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}
