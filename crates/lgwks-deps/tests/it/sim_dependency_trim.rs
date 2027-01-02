//! Main's trim of a dependency build begun from an older lockfile (ADR 0137): it
//! drops the units no build read, and nothing else, on every runner.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim_workspace_layer::{action, checkout, run, touch};

const PACK: &str = "Pack the workspace crates' build";
const LAY: &str = "Lay main's workspace crates over the dependency build";
const REPORT: &str = "Report the base build";

/// `RUNNER_TEMP` with the separators a Windows runner spells it with; here the
/// backslashes are part of one directory's name.
const BACKSLASHED_TEMP: &str = r"runner\a\_temp";

/// The time of the stamp, in the past of any run: what a step writes later is newer than it.
const STAMPED: u64 = 1_700_000_000;

/// The environment of one step.
type Env = Vec<(&'static str, String)>;

/// A unit's fingerprint file and its library.
type Unit = [String; 2];

pub(crate) fn date(path: &Path, seconds: u64) -> Result<(), Failure> {
    let at = UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or("the date is past this platform's clock")?;
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(at)?;
    Ok(())
}

/// Writes `rel` under `target`, dated `seconds`.
fn unit(target: &Path, rel: &str, seconds: u64) -> Result<(), Failure> {
    touch(target, rel)?;
    date(&target.join(rel), seconds)
}

fn files(name: &str, hash: u64) -> Unit {
    [
        format!("debug/.fingerprint/{name}-{hash:016x}/lib-{name}"),
        format!("debug/deps/lib{name}-{hash:016x}.rlib"),
    ]
}

/// Which of `rels` are no longer under `target`.
fn gone<'a>(target: &Path, rels: &'a [String]) -> Vec<&'a String> {
    rels.iter()
        .filter(|rel| !target.join(rel).exists())
        .collect()
}

/// A main job that began from an older build, with `temp` as its `RUNNER_TEMP`:
/// one unit cargo read and one it did not. Returns the target, the pack step's
/// environment, and the two units.
fn began_old(scratch: &Path, temp: &str) -> Result<(PathBuf, Env, [Unit; 2]), Failure> {
    let temp = scratch.join(temp);
    fs::create_dir_all(&temp)?;
    let stamp = temp.join("lgwks-deps-laid");
    fs::write(&stamp, "")?;
    date(&stamp, STAMPED)?;
    let target = scratch.join("checkout/ws/target");
    let (read, unread) = (files("serde", 1), files("serde", 2));
    for rel in read.iter().chain(&unread) {
        unit(&target, rel, STAMPED - 60)?;
    }
    date(&target.join(&read[0]), STAMPED + 60)?;
    let env = vec![
        ("JOB", "success".to_owned()),
        ("RUNNER_TEMP", temp.display().to_string()),
        ("LGWKS_DEPS_LAID", stamp.display().to_string()),
        ("LGWKS_DEPS_ROOT", "ws".to_owned()),
    ];
    Ok((target, env, [read, unread]))
}

/// `env` asking the pack step to save a layer as `layer.tar` in `scratch`.
fn saving(env: &Env, scratch: &Path) -> (Env, PathBuf) {
    let layer = scratch.join("layer.tar");
    let mut env = env.clone();
    env.push(("LGWKS_WS_LAYER", layer.display().to_string()));
    env.push(("LGWKS_WS_ROOT", "ws".to_owned()));
    (env, layer)
}

fn pack(scratch: &Path, env: &[(&str, String)]) -> Result<(), Failure> {
    let ran = run(scratch, &step_body(&action("kache-report")?, PACK)?, env)?;
    if !ran.succeeded {
        return refuse("the pack step failed");
    }
    Ok(())
}

#[test]
fn a_backslashed_temp_path_does_not_make_main_delete_the_units_it_just_read() -> Result<(), Failure>
{
    // `awk -v` reads `\a` and `\_` in a value as escapes, so on a Windows runner the list of units
    // read is never opened, and every unit in main's build looks unread.
    let scratch = checkout("backslash-trim")?;
    let (target, env, [read, unread]) = began_old(&scratch, BACKSLASHED_TEMP)?;
    pack(&scratch, &env)?;
    let lost = gone(&target, &read);
    let dropped = gone(&target, &unread);
    if !lost.is_empty() || dropped.len() != unread.len() {
        return refuse(format!(
            "read units deleted: {lost:?}; unread deleted: {dropped:?}"
        ));
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn a_backslashed_temp_path_still_saves_the_workspace_layer() -> Result<(), Failure> {
    // `process-windows` now asks for a layer. The list of member names is handed to awk the same
    // way, so no file is ever a member's.
    let scratch = checkout("backslash-layer")?;
    let (target, env, _) = began_old(&scratch, BACKSLASHED_TEMP)?;
    for rel in files("alpha_core", 3) {
        unit(&target, &rel, STAMPED + 60)?;
    }
    let (env, layer) = saving(&env, &scratch);
    pack(&scratch, &env)?;
    if !layer.is_file() {
        return refuse("a job that built a workspace crate saved no layer");
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn laying_mains_layer_is_not_a_build_reading_the_dependencies() -> Result<(), Failure> {
    // A job whose cargo reads nothing here (it runs another job's archive). The layer laid after
    // the stamp is newer than it, so the trim believes a build ran and drops every dependency.
    let scratch = checkout("laid")?;
    let (target, mut env, [read, unread]) = began_old(&scratch, "temp")?;
    date(&target.join(&read[0]), STAMPED - 60)?;
    let member = files("alpha_core", 3);
    for rel in &member {
        unit(&target, rel, STAMPED - 60)?;
    }
    let (first, layer) = saving(&env, &scratch);
    pack(&scratch, &first)?;
    for rel in &member {
        fs::remove_file(target.join(rel))?;
    }
    let lay = [
        ("WORKSPACE", "ws".to_owned()),
        ("LAYER", layer.display().to_string()),
        ("MATCHED", "v0-ws-apps".to_owned()),
        ("SAVE", "true".to_owned()),
        ("KEY", "v0-ws-apps-head".to_owned()),
    ];
    let laid = run(&scratch, &step_body(&action("hosted-rust")?, LAY)?, &lay)?;
    if !laid.succeeded || !gone(&target, &member).is_empty() {
        return refuse("the layer was not laid");
    }
    // The job's later steps see what the lay exported, as `GITHUB_ENV` carries it.
    let stamp = laid
        .exported
        .lines()
        .find_map(|line| line.strip_prefix("LGWKS_WS_LAID="))
        .ok_or("a saving lay exports no stamp")?;
    env.push(("LGWKS_WS_LAID", stamp.to_owned()));
    pack(&scratch, &env)?;
    let mut lost = gone(&target, &read);
    lost.extend(gone(&target, &unread));
    if !lost.is_empty() {
        return refuse(format!("no build read anything, yet dropped: {lost:?}"));
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn hostile_file_names_and_a_link_out_of_the_target_cost_only_unread_units() -> Result<(), Failure> {
    // A build script names its outputs: spaces, quotes, a leading dash, a backslash, a link to the
    // developer's file, a folder whose newline splits its path in two, the second absolute. The trim
    // takes the unread unit's files and nothing they point at.
    const NAMES: [&str; 6] = ["a b", "q'uo\"te", "-rf", "back\\slash", "*", "$(exit 1)"];
    let scratch = checkout("hostile-trim")?;
    replay_sweep("dependency trim names", 8, |rng, trace| {
        let (target, env, [read, unread]) = began_old(&scratch, "temp")?;
        let victim = scratch.join("checkout/victim-00000000000000ff");
        fs::write(&victim, "kept")?;
        let name = rng.pick(&NAMES).ok_or("no name")?;
        let stale = format!("debug/build/serde-{:016x}/out/{name}", 2);
        let fresh = format!("debug/build/serde-{:016x}/out/{name}", 1);
        let plain = format!("debug/{name}");
        for rel in [&stale, &fresh, &plain] {
            unit(&target, rel, STAMPED - 60)?;
        }
        let link = target.join(format!("debug/build/serde-{:016x}/out/link", 2));
        if !link.is_symlink() {
            std::os::unix::fs::symlink(&victim, &link)?;
        }
        let split = target.join(format!(
            "debug/build/serde-{:016x}/out/a\n{}",
            2,
            victim.display()
        ));
        fs::create_dir_all(split.parent().ok_or("no parent")?)?;
        fs::write(&split, "")?;
        pack(&scratch, &env)?;
        let kept = [read[0].clone(), read[1].clone(), fresh, plain];
        let dropped = [unread[0].clone(), unread[1].clone(), stale];
        let lost = gone(&target, &kept);
        if !lost.is_empty()
            || gone(&target, &dropped).len() != dropped.len()
            || fs::read_to_string(&victim)? != "kept"
        {
            return refuse(format!("{name:?}: lost {lost:?}"));
        }
        trace.record(name);
        Ok(())
    })?;
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn only_a_main_job_that_restored_a_build_arms_the_trim() -> Result<(), Failure> {
    // A pull request, a tag, a look-alike branch or a restore that found nothing must not arm it.
    let scratch = checkout("arm")?;
    let body = step_body(&action("hosted-rust")?, REPORT)?;
    for (git_ref, matched, arms) in [
        ("refs/heads/main", "v0-rust-apps-kache-abc-1", true),
        ("refs/heads/main", "", false),
        ("refs/heads/main-2", "v0-rust-apps-x", false),
        ("refs/tags/main", "v0-rust-apps-x", false),
        ("refs/pull/1/merge", "v0-rust-apps-x", false),
        (
            "refs/heads/gh-readonly-queue/main/pr-1",
            "v0-rust-apps-x",
            false,
        ),
    ] {
        let env = [
            ("GITHUB_REF", git_ref.to_owned()),
            ("MATCHED", matched.to_owned()),
            ("WORKSPACE", "ws".to_owned()),
        ];
        let ran = run(&scratch, &body, &env)?;
        // Without the last one cargo marks nothing it reads, and the trim would drop it all.
        let armed = [
            "LGWKS_DEPS_LAID=",
            "LGWKS_DEPS_ROOT=ws",
            "CARGO_UNSTABLE_MTIME_ON_USE=true",
        ]
        .iter()
        .all(|name| ran.exported.lines().any(|line| line.starts_with(name)));
        if !ran.succeeded || armed != arms || (!arms && !ran.exported.is_empty()) {
            return refuse(format!("{git_ref} {matched:?}: {:?}", ran.exported));
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn the_workflow_whose_main_starts_warm_hides_no_failed_step() -> Result<(), Failure> {
    // The review of #1490: a step that continues on error leaves the job's status at success, and
    // the trim then drops the units a build cut short never reached.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml");
    let text = fs::read_to_string(path)?;
    if !text.starts_with("name: ci\n") || text.contains("continue-on-error") {
        return refuse("ci.yml is renamed, or a step of it continues on error");
    }
    Ok(())
}
