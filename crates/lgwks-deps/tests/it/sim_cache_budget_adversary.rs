//! The cache pruner's workspace-layer rules (ADR 0041, ADR 0128) against stores and upstreams the
//! author did not draw.
//!
//! Source: the pruner runs after every main run of two workflows and nightly, over whatever the
//! caches API lists and whatever the cap endpoint says. Promises proved, each through the step's
//! own text under bash against a stand-in `gh`: it deletes nothing on a verdict it has deferred,
//! reads the cap as the decimal it is, sheds layers oldest first by when they were made, keeps
//! main's newest layer of each family whoever else saved one, and agrees with the restore on what
//! a family is. The oracle is each story's own ids.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::ws_layer_world::{action, line_after, repo_file, tool_dir};

/// The pruning step of `cache-budget.yml`.
const PRUNE: &str = "Delete the entries no current main run uses";

/// A tenth of a GiB, truncated.
const TENTH: u64 = 107_374_182;

/// `n` tenths of a GiB, in bytes (a little under, which no story is close enough to feel).
fn tenths(n: u64) -> u64 {
    n.saturating_mul(TENTH)
}

/// One cache entry as the caches API lists it.
struct Entry {
    id: u64,
    key: String,
    reference: String,
    created: String,
    size: u64,
}

impl Entry {
    /// A main entry made at `hhmm` on the 18th that a job read at 10:30, after the cutoff.
    fn main(id: u64, key: &str, hhmm: &str, size: u64) -> Self {
        Self {
            id,
            key: key.to_owned(),
            reference: "refs/heads/main".to_owned(),
            created: format!("2026-12-18T{hhmm}:00Z"),
            size,
        }
    }

    /// The entry as one line of the listing.
    fn json(&self) -> String {
        format!(
            r#"{{"id":{},"ref":"{}","key":"{}","created_at":"{}","last_accessed_at":"2026-12-18T10:30:00Z","size_in_bytes":{}}}"#,
            self.id, self.reference, self.key, self.created, self.size
        )
    }
}

/// What the prune step is told about the repository.
struct World {
    entries: Vec<Entry>,
    /// The body the cap endpoint answers, or a refusal when none.
    limit: Option<String>,
    /// What the `ci.yml` run and the `logical_ci.yml` run read as, or no run.
    ci_run: Option<String>,
    logical_run: Option<String>,
}

impl World {
    /// Both workflows last ran at 10:00 on one commit, and the cap is 10 GB.
    fn calm(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            limit: Some("10".to_owned()),
            ci_run: Some("2026-12-18T10:00:00Z aaaa".to_owned()),
            logical_run: Some("2026-12-18T10:00:00Z aaaa".to_owned()),
        }
    }
}

/// What the prune step did.
struct Pruned {
    success: bool,
    stdout: String,
    /// The ids it deleted, in order.
    deleted: Vec<u64>,
}

/// The `gh` the step calls, in bash alone: the listing less what was deleted, the cap or a
/// refusal, one push run per workflow or none and no warm run, as GitHub lists runs and
/// through the step's own `--jq` filter, and each delete appended to `deleted`.
const GH: &str = r#"#!/bin/bash
sim="${SIM_DIR}"
all=" $* "
unset runs
listed() { local line; while IFS= read -r line; do [ "${line}" = "$2" ] && return 0; done < "$1"; return 1; }
run() {
  local at sha
  if [ -f "$1" ]; then
    read -r at sha < "$1"
    printf '{"conclusion":"success","run_started_at":"%s","head_sha":"%s"}' "${at}" "${sha}"
  fi
}
case "${all}" in
  *"event=workflow_dispatch"*) runs="" ;;
  *"/workflows/ci.yml/runs?"*) runs="$(run "${sim}/run-ci")" ;;
  *"/workflows/logical_ci.yml/runs?"*) runs="$(run "${sim}/run-logical")" ;;
  *" -X DELETE "*)
    id="${all##*/caches/}"; id="${id%% *}"
    printf '%s\n' "${id}" >> "${sim}/deleted"; exit 0 ;;
  *"/cache/storage-limit "*)
    if [ -f "${sim}/limit" ]; then cat "${sim}/limit"; exit 0; fi
    echo "HTTP 403: Resource not accessible by integration" >&2; exit 1 ;;
  *"/caches?per_page=100 "*)
    while IFS=$'\t' read -r id json; do
      listed "${sim}/deleted" "${id}" || printf '%s\n' "${json}"
    done < "${sim}/entries"
    exit 0 ;;
esac
if [ -n "${runs+set}" ]; then
  filter=""; prev=""
  for arg in "$@"; do if [ "${prev}" = --jq ]; then filter="${arg}"; fi; prev="${arg}"; done
  printf '{"workflow_runs":[%s]}' "${runs}" | jq -r "${filter}"
  exit
fi
echo "unexpected gh call: $*" >&2
exit 2
"#;

/// Runs the prune step of `cache-budget.yml` against `world`.
fn prune(label: &str, world: &World) -> Result<Pruned, Failure> {
    let workflow = repo_file(".github/workflows/cache-budget.yml")?;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-wsl-adv-prune-{label}"));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(dir.join("bin"))?;
    fs::create_dir_all(dir.join("temp"))?;
    fs::write(dir.join("bin/gh"), GH)?;
    fs::set_permissions(dir.join("bin/gh"), fs::Permissions::from_mode(0o755))?;
    let lines: Vec<String> = world
        .entries
        .iter()
        .map(|entry| format!("{}\t{}\n", entry.id, entry.json()))
        .collect();
    fs::write(dir.join("entries"), lines.concat())?;
    fs::write(dir.join("deleted"), "")?;
    for (name, text) in [
        ("limit", &world.limit),
        ("run-ci", &world.ci_run),
        ("run-logical", &world.logical_run),
    ] {
        if let Some(text) = text.as_deref() {
            fs::write(dir.join(name), format!("{text}\n"))?;
        }
    }
    let budget = line_after(&workflow, "BUDGET_BYTES: ")?
        .trim_matches('"')
        .to_owned();
    let saving = line_after(&workflow, "SAVING_WORKFLOWS: ")?.to_owned();
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        dir.join("bin").display(),
        tool_dir("jq")?.display()
    );
    let out = Command::new("bash")
        .arg("-c")
        .arg(step_body(&workflow, PRUNE)?)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &dir)
        .env("SIM_DIR", &dir)
        .env("RUNNER_TEMP", dir.join("temp"))
        .env("GITHUB_REPOSITORY", "o/r")
        .env("BUDGET_BYTES", budget)
        .env("SAVING_WORKFLOWS", saving)
        .output()?;
    let deleted = fs::read_to_string(dir.join("deleted"))?
        .lines()
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()?;
    fs::remove_dir_all(&dir)?;
    Ok(Pruned {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        deleted,
    })
}

/// A dependency build of main, made at 08:00.
fn dep(id: u64, size: u64) -> Entry {
    Entry::main(id, &format!("v0-rust-dep{id}-Linux-aaaa"), "08:00", size)
}

#[test]
fn a_deferred_verdict_deletes_no_workspace_layer() -> Result<(), Failure> {
    // A lockfile bump lands: ci.yml has finished on the new commit and logical_ci.yml has not, or
    // has never run, so the old dependency set is still the latest something touched and the
    // store holds two sets (11 GiB of builds beside two small layers). The step says the verdict
    // waits for the next run and exits 0; until then it must not spend the layers (155 s to 2 s
    // a row) on a total the next prune cuts down by itself.
    let store = || {
        vec![
            dep(1, tenths(55)),
            dep(2, tenths(55)),
            Entry::main(7, "v0-ws-bot-rest-Linux-aaaa-1111", "08:10", tenths(4)),
            Entry::main(8, "v0-ws-apps-Linux-aaaa-2222", "08:20", tenths(4)),
        ]
    };
    let mut apart = World::calm(store());
    apart.logical_run = Some("2026-12-18T09:00:00Z bbbb".to_owned());
    let mut silent = World::calm(store());
    silent.logical_run = None;
    for (name, world) in [("apart", &apart), ("silent", &silent)] {
        let ran = prune(&format!("defer-{name}"), world)?;
        if !ran.success || !ran.deleted.is_empty() {
            return refuse(format!(
                "{name}: ok {}, a verdict that waits deleted {:?}: {:?}",
                ran.success, ran.deleted, ran.stdout
            ));
        }
    }
    Ok(())
}

#[test]
fn a_cap_the_api_spells_oddly_is_read_as_the_decimal_it_says() -> Result<(), Failure> {
    // A liar upstream: the cap comes back as `010` (bash reads that as octal 8, a 7 GiB budget)
    // or as 2^34 GB (the budget wraps negative). 8.6 GiB of builds and two small layers sit under
    // any budget the cap could mean, so nothing may be deleted and the step passes.
    let mut wrong = Vec::new();
    for cap in ["010", "17179869184"] {
        let mut world = World::calm(vec![
            dep(1, tenths(80)),
            Entry::main(2, "v0-ws-bot-rest-Linux-aaaa-1111", "08:10", tenths(3)),
            Entry::main(3, "v0-ws-apps-Linux-aaaa-2222", "08:20", tenths(3)),
        ]);
        world.limit = Some(cap.to_owned());
        let ran = prune(&format!("cap-{cap}"), &world)?;
        if !ran.success || !ran.deleted.is_empty() {
            wrong.push(format!(
                "cap {cap}: ok {}, deleted {:?}",
                ran.success, ran.deleted
            ));
        }
    }
    if !wrong.is_empty() {
        return refuse(wrong.join("; "));
    }
    Ok(())
}

#[test]
fn layers_go_oldest_first_by_when_they_were_made_and_a_failing_prune_names_the_largest()
-> Result<(), Failure> {
    // Ids run against creation times, so shedding by id, by size or in listing order picks the
    // wrong layer. 9.3 GiB against a 9 GiB budget: only the layer made first goes. Then the
    // dependency builds alone pass the budget: no dependency build is deleted, the step fails
    // with an error that names the largest entry first.
    let layer = |id: u64, family: &str, hhmm: &str, size: u64| {
        Entry::main(id, &format!("v0-ws-{family}-Linux-aaaa-{id}"), hhmm, size)
    };
    let fits = World::calm(vec![
        dep(50, tenths(75)),
        layer(3, "a", "08:30", tenths(6)),
        layer(9, "b", "08:10", tenths(6)),
        layer(7, "c", "08:50", tenths(6)),
    ]);
    let ran = prune("shed-one", &fits)?;
    if !ran.success || ran.deleted != vec![9] {
        return refuse(format!(
            "one layer over: ok {}, deleted {:?}",
            ran.success, ran.deleted
        ));
    }
    let heavy = World::calm(vec![
        dep(50, tenths(60)),
        dep(51, tenths(35)),
        layer(9, "b", "08:10", tenths(5)),
    ]);
    let ran = prune("shed-fail", &heavy)?;
    let (first, second) = (
        ran.stdout.find("v0-rust-dep50-"),
        ran.stdout.find("v0-rust-dep51-"),
    );
    if ran.success || !ran.stdout.contains("::error::") || ran.deleted != vec![9] {
        return refuse(format!(
            "over budget: ok {}, deleted {:?}: {:?}",
            ran.success, ran.deleted, ran.stdout
        ));
    }
    match (first, second) {
        (Some(largest), Some(next)) if largest < next => Ok(()),
        _ => refuse(format!(
            "the error does not list the largest entry first: {:?}",
            ran.stdout
        )),
    }
}

#[test]
fn a_layer_a_pull_request_saved_never_replaces_mains_layer_of_the_family() -> Result<(), Failure> {
    // A workflow edit lets a pull request save a layer under main's key family, newer than main's.
    // The prune deletes the pull request's entry (it is not main's) and must keep main's: the
    // family's newest layer among main's refs, not among every ref.
    let mut theirs = Entry::main(2, "v0-ws-bot-rest-Linux-aaaa-9999", "08:40", tenths(3));
    theirs.reference = "refs/pull/7/merge".to_owned();
    let world = World::calm(vec![
        Entry::main(1, "v0-ws-bot-rest-Linux-aaaa-1111", "08:10", tenths(3)),
        theirs,
    ]);
    let ran = prune("pr-layer", &world)?;
    if !ran.success || ran.deleted != vec![2] {
        return refuse(format!("ok {}, deleted {:?}", ran.success, ran.deleted));
    }
    Ok(())
}

/// The key template of the layer, filled with a dependency hash and a commit.
fn layer_key(template: &str, hash: &str, sha: &str) -> Result<String, Failure> {
    let filled = template
        .replace("${{ inputs.cache-key }}", "bot-rest")
        .replace("${{ runner.os }}", "Linux")
        .replace("${{ steps.deps-key.outputs.hash }}", hash)
        .replace("${{ github.sha }}", sha);
    if filled.contains("${{") {
        return refuse(format!(
            "the key names an input this test cannot fill: {filled}"
        ));
    }
    Ok(filled)
}

#[test]
fn the_key_a_layer_is_saved_under_is_the_one_it_is_restored_from_and_the_prune_reads_its_family()
-> Result<(), Failure> {
    // The restore, the lay's export and the prune are three files that must agree on one string:
    // the saved key is the restored key, sought over the dependency build the target holds
    // (sim_workspace_layer_present) where the save names the row's own, the restore's first
    // fallback is the key less its commit, the archive's path is the one saved, and two commits
    // of one dependency hash are one family to the prune while another hash is another.
    let hosted = action("hosted-rust")?;
    let restore_key = line_after(&hosted, "key: v0-ws-")?.replace(
        "${{ steps.present.outputs.hash }}",
        "${{ steps.deps-key.outputs.hash }}",
    );
    let saved_key = line_after(&hosted, "KEY: v0-ws-")?;
    let restore_path = line_after(&hosted, "path: ${{ runner.temp }}/lgwks-ws-layer")?;
    let laid_path = line_after(&hosted, "LAYER: ${{ runner.temp }}/lgwks-ws-layer")?;
    if restore_key != saved_key || restore_path != laid_path {
        return refuse(format!(
            "restore {restore_key:?} against save {saved_key:?}; paths {restore_path:?} against {laid_path:?}"
        ));
    }
    let template = format!("v0-ws-{saved_key}");
    let fallback = hosted
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("key: v0-ws-"))
        .skip_while(|line| line.trim() != "restore-keys: |")
        .nth(1)
        .map(|line| {
            line.trim().replace(
                "${{ steps.present.outputs.hash }}",
                "${{ steps.deps-key.outputs.hash }}",
            )
        })
        .ok_or("the layer's restore names no fallback")?;
    let (stem, commit) = template
        .rsplit_once('-')
        .ok_or("the key has no commit field")?;
    if commit != "${{ github.sha }}" || fallback != format!("{stem}-") {
        return refuse(format!(
            "the key ends in {commit:?}; first fallback {fallback:?} against {stem:?}"
        ));
    }
    let (old, new) = ("0".repeat(40), "1".repeat(40));
    let entry = |id: u64, hash: &str, sha: &str, hhmm: &str| -> Result<Entry, Failure> {
        Ok(Entry::main(
            id,
            &layer_key(&template, hash, sha)?,
            hhmm,
            tenths(2),
        ))
    };
    let world = World::calm(vec![
        entry(1, "aaaaaaaaaaaa", &old, "08:10")?,
        entry(2, "aaaaaaaaaaaa", &new, "08:20")?,
        entry(3, "bbbbbbbbbbbb", &old, "08:30")?,
    ]);
    let ran = prune("family", &world)?;
    if !ran.success || ran.deleted != vec![1] {
        return refuse(format!("ok {}, deleted {:?}", ran.success, ran.deleted));
    }
    Ok(())
}

/// Families a seed may fill.
const FAMILIES: [&str; 4] = [
    "v0-ws-all-targets-Linux-aaaaaaaaaaaa",
    "v0-ws-bot-rest-Linux-aaaaaaaaaaaa",
    "v0-ws-bot-rest-Linux-bbbbbbbbbbbb",
    "v0-ws-apps-Linux-aaaaaaaaaaaa",
];

#[test]
fn every_family_keeps_exactly_its_newest_main_layer_even_when_two_were_made_in_one_minute()
-> Result<(), Failure> {
    // Two main pushes can save one family within the clock's resolution, and a pull request's
    // layer can sit among them; a seed draws up to four layers a family from two minutes.
    // Whatever is drawn: one main layer of each family survives and it is one made last, every
    // pull request entry goes, and every dependency build survives.
    replay_sweep("layer families", 10, |rng, trace| {
        let mut entries = Vec::new();
        let mut id = 0_u64;
        for _ in 0..rng.between(1, 3) {
            id = id.saturating_add(1);
            entries.push(dep(id, 100_000_000));
        }
        let mut mains: Vec<(u64, usize, &str)> = Vec::new();
        let mut theirs = BTreeSet::new();
        for (index, family) in FAMILIES.iter().enumerate() {
            for _ in 0..rng.between(0, 4) {
                id = id.saturating_add(1);
                let hhmm = if rng.coin() { "08:10" } else { "08:11" };
                let key = format!("{family}-{:040x}", u128::from(rng.next_u64()));
                let mut entry = Entry::main(id, &key, hhmm, 50_000_000);
                if rng.chance(300) {
                    "refs/pull/9/merge".clone_into(&mut entry.reference);
                    "2026-12-18T08:40:00Z".clone_into(&mut entry.created);
                    theirs.insert(id);
                } else {
                    mains.push((id, index, hhmm));
                }
                entries.push(entry);
            }
        }
        let all: BTreeSet<u64> = entries.iter().map(|entry| entry.id).collect();
        let ran = prune("families", &World::calm(entries))?;
        let gone: BTreeSet<u64> = ran.deleted.iter().copied().collect();
        if !ran.success || gone.len() != ran.deleted.len() || !gone.is_subset(&all) {
            return refuse(format!("ok {}, deleted {:?}", ran.success, ran.deleted));
        }
        if !theirs.is_subset(&gone) {
            return refuse(format!(
                "a pull request entry survived: {theirs:?} against {gone:?}"
            ));
        }
        for index in 0..FAMILIES.len() {
            let mine: Vec<_> = mains.iter().filter(|layer| layer.1 == index).collect();
            let newest = mine.iter().map(|layer| layer.2).max();
            let kept: Vec<_> = mine
                .iter()
                .filter(|layer| !gone.contains(&layer.0))
                .collect();
            let right = kept.len() == usize::from(newest.is_some())
                && kept.iter().all(|layer| Some(layer.2) == newest);
            if !right {
                return refuse(format!("family {index}: kept {kept:?} of {mine:?}"));
            }
        }
        if gone
            .iter()
            .any(|id| !theirs.contains(id) && !mains.iter().any(|layer| layer.0 == *id))
        {
            return refuse(format!("a dependency build was deleted: {gone:?}"));
        }
        trace.record(&format!("{gone:?}"));
        Ok(())
    })
}
