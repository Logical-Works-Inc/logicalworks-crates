//! The workspace layer's pack step (ADR 0128) against runners and trees the author did not draw.
//!
//! Source: `kache-report`'s step runs last in a main job whose tests passed, on whatever runner
//! the row names, over a tree any earlier step may have touched. Promises proved, each through the
//! step's own text under bash: it archives every file of a workspace crate whatever the file is
//! called and whatever the runner's `jq` prints, it saves nothing from a tree that changed under
//! the build, and it never turns a green job red. The oracle is each story's own file set.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse};
use crate::ws_layer_world::{
    MEMBER_FILES, RECORD, Ran, action, fixture, git, make_layer, mtime, repo_file, run, set_time,
    tool_dir, touch, unpacked,
};

/// The packing step, in the kache-report action.
const PACK: &str = "Pack the workspace crates' build";

/// Runs the pack step over the workspace at `ws`; what it did and the layer it was to write.
fn pack(scratch: &Path, ws: &str, front: &[PathBuf]) -> Result<(Ran, PathBuf), Failure> {
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    if layer.exists() {
        fs::remove_file(&layer)?;
    }
    let env = [
        ("LGWKS_WS_LAYER", layer.display().to_string()),
        ("LGWKS_WS_ROOT", ws.to_owned()),
    ];
    let body = step_body(&action("kache-report")?, PACK)?;
    Ok((run(scratch, &body, &env, front)?, layer))
}

/// The same pack, in a job whose lay exported `more`.
fn pack_with(scratch: &Path, ws: &str, more: &[(&str, String)]) -> Result<(Ran, PathBuf), Failure> {
    let layer = scratch.join("temp").join("lgwks-ws-layer.tar");
    let mut env = vec![
        ("LGWKS_WS_LAYER", layer.display().to_string()),
        ("LGWKS_WS_ROOT", ws.to_owned()),
    ];
    env.extend(more.iter().cloned());
    let body = step_body(&action("kache-report")?, PACK)?;
    Ok((run(scratch, &body, &env, &[])?, layer))
}

/// The lay step, in the hosted-rust action.
const LAY: &str = "Lay main's workspace crates over the dependency build";

/// Whether the step said it saved a layer.
fn saved(ran: &Ran) -> bool {
    ran.output.lines().any(|line| line == "layer=true")
}

/// The members' files and the record: what a pack of the fixture must hold.
fn members_and_record() -> BTreeSet<String> {
    let mut want: BTreeSet<String> = MEMBER_FILES.iter().map(|rel| (*rel).to_owned()).collect();
    want.insert(RECORD.to_owned());
    want
}

/// Writes the members' files, and a dependency's, under the `target` of `ws`.
fn build(scratch: &Path, ws: &str) -> Result<PathBuf, Failure> {
    let target = scratch.join("checkout").join(ws).join("target");
    for rel in MEMBER_FILES {
        touch(&target, rel)?;
    }
    touch(&target, "debug/deps/libserde-0011223344556677.rlib")?;
    Ok(target)
}

#[test]
fn a_windows_jq_that_ends_every_line_in_crlf_still_packs_the_workspace_crates()
-> Result<(), Failure> {
    // A Windows row turns the layer on, and jq.exe prints every line with a carriage return; the
    // crate names then never equal the file names, so the row packs nothing and says "no
    // workspace crate was built" on every run, silently cold for good.
    let scratch = fixture("crlf", "ws", |_, _| Ok(()))?;
    build(&scratch, "ws")?;
    let shim = scratch.join("shim");
    fs::create_dir_all(&shim)?;
    let real = tool_dir("jq")?.join("jq");
    let line = "while IFS= read -r line; do printf '%s\\r\\n' \"$line\"; done";
    fs::write(
        shim.join("jq"),
        format!("#!/bin/bash\n\"{}\" \"$@\" | {line}\n", real.display()),
    )?;
    fs::set_permissions(shim.join("jq"), fs::Permissions::from_mode(0o755))?;
    let (ran, layer) = pack(&scratch, "ws", &[shim])?;
    if !ran.success || !saved(&ran) {
        return refuse(format!(
            "a CRLF jq packed nothing: ok {}, said {:?}",
            ran.success, ran.stdout
        ));
    }
    let (_, held) = unpacked(&layer, "crlf")?;
    fs::remove_dir_all(&scratch)?;
    if held != members_and_record() {
        return refuse(format!("held {held:?}, wanted the members and the record"));
    }
    Ok(())
}

#[test]
fn a_tree_that_changed_under_the_build_saves_nothing_and_a_clean_one_records_the_index()
-> Result<(), Failure> {
    // A job edits a tracked file after cargo built (a formatter, a generator): the layer would
    // say its units were built from a blob they were not. Edited, nothing is saved and the job
    // stays green; staged, the record is the staged index; edited again after staging, nothing.
    let scratch = fixture("dirty", "ws", |_, _| Ok(()))?;
    build(&scratch, "ws")?;
    let (clean, layer) = pack(&scratch, "ws", &[])?;
    let first = git(&scratch, &["ls-files", "-s"])?;
    let (dir, _) = unpacked(&layer, "clean")?;
    let recorded = fs::read_to_string(dir.join(RECORD))?;
    if !clean.success || !saved(&clean) || recorded != first {
        return refuse(format!(
            "a clean tree: ok {}, record {recorded:?}",
            clean.success
        ));
    }
    let lib = scratch.join("checkout/ws/alpha_core/src/lib.rs");
    fs::write(&lib, "pub fn edited_after_the_build() {}\n")?;
    let (dirty, layer) = pack(&scratch, "ws", &[])?;
    if !dirty.success || saved(&dirty) || layer.exists() {
        return refuse(format!("an edited tree saved a layer: {:?}", dirty.output));
    }
    git(&scratch, &["add", "ws/alpha_core/src/lib.rs"])?;
    let (staged, layer) = pack(&scratch, "ws", &[])?;
    let second = git(&scratch, &["ls-files", "-s"])?;
    let (dir, _) = unpacked(&layer, "staged")?;
    let recorded = fs::read_to_string(dir.join(RECORD))?;
    if !staged.success || !saved(&staged) || recorded != second || second == first {
        return refuse(format!(
            "a staged tree: ok {}, record {recorded:?}",
            staged.success
        ));
    }
    fs::write(&lib, "pub fn edited_again() {}\n")?;
    let (again, layer) = pack(&scratch, "ws", &[])?;
    fs::remove_dir_all(&scratch)?;
    if !again.success || saved(&again) || layer.exists() {
        return refuse("a tree edited after staging saved a layer");
    }
    Ok(())
}

/// File names a build script may write into its `OUT_DIR`.
const ODD_NAMES: [&str; 12] = [
    "a b.rs",
    "it's.rs",
    "st*r.rs",
    "[br].rs",
    "-dash.rs",
    "$HOME.rs",
    ";rm -rf x.rs",
    "cafe\u{301}.rs",
    "a`b.rs",
    "two  spaces.rs",
    "tab\there.rs",
    "ends with a space ",
];

/// File names that tar's own list reader may read as quoting.
const QUOTED_NAMES: [&str; 3] = ["back\\slash.rs", "q\"uote.rs", "\\n-not-a-newline.rs"];

/// A pack of `names` written under a build script's `OUT_DIR` below `ws`: what it failed to hold.
fn pack_names(label: &str, ws: &str, names: &[&str]) -> Result<String, Failure> {
    let scratch = fixture(label, ws, |_, _| Ok(()))?;
    let target = build(&scratch, ws)?;
    let mut want = members_and_record();
    for name in names {
        let ours = format!("debug/build/alpha_core-0123456789abcdef/out/{name}");
        touch(&target, &ours)?;
        touch(
            &target,
            &format!("debug/build/serde-0011223344556677/out/{name}"),
        )?;
        want.insert(ours);
    }
    let (ran, layer) = pack(&scratch, ws, &[])?;
    if !ran.success || !saved(&ran) {
        return refuse(format!(
            "{names:?} failed the pack: ok {}, said {:?}",
            ran.success, ran.stdout
        ));
    }
    let (_, held) = unpacked(&layer, label)?;
    fs::remove_dir_all(&scratch)?;
    let missing: Vec<_> = want.difference(&held).collect();
    let extra: Vec<_> = held.difference(&want).collect();
    Ok(format!("missing {missing:?}, extra {extra:?}"))
}

#[test]
fn a_build_script_file_with_any_name_is_archived_under_a_root_with_a_space() -> Result<(), Failure>
{
    // A workspace crate's build script writes files named with a space, a quote, a star, a dash,
    // a dollar, a decomposed accent, a tab; the workspace root is `bench dir/async x`. Each
    // reaches the archive, a dependency's same-named file does not, and the step does not fail.
    let verdict = pack_names("odd", "bench dir/async x", &ODD_NAMES)?;
    if verdict != "missing [], extra []" {
        return refuse(verdict);
    }
    Ok(())
}

#[test]
fn a_build_script_file_with_a_backslash_or_a_quote_in_its_name_is_archived() -> Result<(), Failure>
{
    // `tar -T` reads quoting in a list unless told the names are literal: a file named
    // `back\slash.rs` or `q"uote.rs` must reach the archive as itself, not be dropped or renamed.
    let mut wrong = Vec::new();
    for (index, name) in QUOTED_NAMES.iter().enumerate() {
        match pack_names(&format!("quoted-{index}"), "ws", &[name]) {
            Ok(verdict) if verdict == "missing [], extra []" => {}
            Ok(verdict) => wrong.push(format!("{name:?}: {verdict}")),
            Err(error) => wrong.push(format!("{name:?}: {error}")),
        }
    }
    if !wrong.is_empty() {
        return refuse(wrong.join("; "));
    }
    Ok(())
}

#[test]
fn a_file_name_with_a_newline_in_a_build_output_does_not_fail_the_job() -> Result<(), Failure> {
    // A build script of a workspace crate writes `x<newline>y.rs` into its OUT_DIR. The list the
    // pack hands tar is one name a line, so tar is told of two files that do not exist and the
    // step, the last of a job whose tests passed, fails: a cache turned a green main red.
    let scratch = fixture("newline", "ws", |_, _| Ok(()))?;
    let target = build(&scratch, "ws")?;
    touch(
        &target,
        "debug/build/alpha_core-0123456789abcdef/out/x\ny.rs",
    )?;
    let (ran, layer) = pack(&scratch, "ws", &[])?;
    let held = if saved(&ran) {
        unpacked(&layer, "newline")?.1
    } else {
        BTreeSet::new()
    };
    fs::remove_dir_all(&scratch)?;
    if !ran.success {
        return refuse(format!(
            "the pack failed the job on a newline in a name: {:?}",
            ran.stdout
        ));
    }
    if saved(&ran) && !MEMBER_FILES.iter().all(|rel| held.contains(*rel)) {
        return refuse(format!("a layer without the members: {held:?}"));
    }
    Ok(())
}

#[test]
fn every_row_that_takes_the_layer_ends_with_the_job_that_saves_it() -> Result<(), Failure> {
    // `hosted-rust` only exports what to save; `kache-report` packs and saves it. A row that takes
    // the layer in a job with no `kache-report` restores one forever and never makes one.
    let text = repo_file(".github/workflows/ci.yml")?;
    let mut job = "";
    let mut takes: Vec<&str> = Vec::new();
    let mut reports: BTreeSet<&str> = BTreeSet::new();
    for line in text.lines() {
        if let Some(id) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !id.is_empty()
            && !id.starts_with([' ', '#'])
        {
            job = id;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("workspace-cache:") && !trimmed.ends_with("\"false\"") {
            takes.push(job);
        }
        if trimmed == "uses: ./.github/actions/kache-report" {
            reports.insert(job);
        }
    }
    if takes.is_empty() {
        return refuse("no row of ci.yml takes the layer");
    }
    let orphans: Vec<_> = takes
        .iter()
        .filter(|job| !reports.contains(**job))
        .collect();
    if !orphans.is_empty() {
        return refuse(format!(
            "jobs that take a layer and never save one: {orphans:?}"
        ));
    }
    Ok(())
}

/// The files of a unit main built at an earlier commit, laid and never used again here.
const STALE: [&str; 3] = [
    "debug/deps/libalpha_core-00112233aabbccdd.rlib",
    "debug/.fingerprint/alpha_core-00112233aabbccdd/lib-alpha_core",
    "debug/build/alpha_core/aabbccdd00112233/fingerprint/lib-alpha_core",
];

/// The fingerprint files cargo reads of the units this job uses: the old layout's and the new.
const USED: [&str; 2] = [
    "debug/.fingerprint/alpha_core-0123456789abcdef/lib-alpha_core.json",
    "debug/build/alpha_core/0123456789abcdef/fingerprint/lib-alpha_core",
];

#[test]
fn a_laid_unit_this_job_never_used_is_never_packed_again() -> Result<(), Failure> {
    // Main lays commit A's units, and this commit needs another feature set, so cargo never reads
    // A's unit of alpha_core. Packed again under this commit's record, A's unit is dated fresh
    // against a source it was not built from, and a later row tests A's code (risk review,
    // finding 1); every lockfile bump would also add a full copy of the units (finding 2).
    let scratch = fixture("unused", "ws", |_, _| Ok(()))?;
    let mut files: Vec<(&str, Vec<u8>, u64)> = STALE.iter().map(|rel| (*rel, vec![1], 1)).collect();
    files.extend(
        MEMBER_FILES
            .iter()
            .chain(USED.iter())
            .map(|rel| (*rel, vec![2], 1)),
    );
    let layer = make_layer(&scratch, &files, true)?;
    let env = [
        ("WORKSPACE", "ws".to_owned()),
        ("LAYER", layer.display().to_string()),
        ("MATCHED", "v0-ws-k-1".to_owned()),
        ("SAVE", "true".to_owned()),
        ("KEY", "v0-ws-k-2".to_owned()),
    ];
    let laid = run(
        &scratch,
        &step_body(&action("hosted-rust")?, LAY)?,
        &env,
        &[],
    )?;
    let exported: Vec<(String, String)> = laid
        .exported
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let named = |name: &str| {
        exported
            .iter()
            .find(|pair| pair.0 == name)
            .map(|pair| pair.1.clone())
    };
    let (Some(stamp), Some(on_use)) =
        (named("LGWKS_WS_LAID"), named("CARGO_UNSTABLE_MTIME_ON_USE"))
    else {
        return refuse(format!("the lay exported {:?}", laid.exported));
    };
    if !laid.success || on_use != "true" {
        return refuse(format!("lay ok {}, mtime-on-use {on_use:?}", laid.success));
    }
    // Cargo with mtime-on-use dates the fingerprint of every unit it reads, and nothing else.
    let read = mtime(Path::new(&stamp))?
        .checked_add(5)
        .ok_or("time overflow")?;
    let target = scratch.join("checkout/ws/target");
    for rel in USED.iter().chain(MEMBER_FILES.iter()) {
        set_time(&target.join(rel), read)?;
    }
    let (packed, out) = pack_with(&scratch, "ws", &[("LGWKS_WS_LAID", stamp)])?;
    let (_, held) = unpacked(&out, "unused")?;
    fs::remove_dir_all(&scratch)?;
    let mut want = members_and_record();
    want.extend(USED.iter().map(|rel| (*rel).to_owned()));
    if !packed.success || held != want {
        let extra: Vec<_> = held.difference(&want).collect();
        let missing: Vec<_> = want.difference(&held).collect();
        return refuse(format!(
            "ok {}: extra {extra:?}, missing {missing:?}",
            packed.success
        ));
    }
    Ok(())
}
