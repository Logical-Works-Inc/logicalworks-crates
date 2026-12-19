//! Which workspace layer a row lays (ADR 0128) over cache timelines the first family did not draw.
//!
//! Source: main 843d85c2 saved its layer 27 s before its dependency build (run 50484475852). Each
//! scenario saves dependency builds and layers in a drawn order, runs the naming step for real, and
//! fills the action's own restore keys. The oracle is the scenario's record of what it saved and a
//! model of `actions/cache` (the exact key, else the newest entry under the first fallback that has
//! one), never the step's answer.

use std::fs;
use std::path::Path;

use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::Rng;
use crate::sim_workspace_layer_present_adversary::{Call, NAME, ROW, kache, legacy, named, world};
use crate::ws_layer_world::action;

/// The step that restores a layer.
const RESTORE: &str = "Restore main's build of the workspace crates";

/// The step that restores main's nearest dependency build.
const BASE_BUILD: &str = "Restore main's nearest dependency build under a moved lockfile";

/// The commit the row runs for.
const SHA: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

/// The `key:` and the lines under `restore-keys: |` of step `name`, as the action spells them.
fn restore_keys(text: &str, name: &str) -> Result<(String, Vec<String>), Failure> {
    let wanted = format!("- name: {name}");
    let mut lines = text.lines().skip_while(|line| line.trim() != wanted);
    lines.next().ok_or_else(|| format!("no step {name:?}"))?;
    let block: Vec<&str> = lines
        .take_while(|line| !line.trim_start().starts_with("- name: "))
        .collect();
    let key = block
        .iter()
        .find_map(|line| line.trim().strip_prefix("key: "))
        .ok_or_else(|| format!("{name:?} names no key"))?
        .to_owned();
    let fallbacks = block
        .iter()
        .skip_while(|line| line.trim() != "restore-keys: |")
        .skip(1)
        .map(|line| line.trim())
        .take_while(|line| line.starts_with("v0-"))
        .map(str::to_owned)
        .collect();
    Ok((key, fallbacks))
}

/// The row's inputs, for filling a key the action spells with expressions.
struct Inputs<'a> {
    /// `steps.deps-key.outputs.hash`.
    hash: &'a str,
    /// `steps.deps-key.outputs.base`.
    base_hash: &'a str,
    /// `steps.present.outputs.hash`.
    present: &'a str,
}

/// `template` with the row's inputs; an expression of any other name is a refusal.
fn fill(template: &str, inputs: &Inputs<'_>) -> Result<String, Failure> {
    let filled = template
        .replace("${{ inputs.cache-key }}", "apps")
        .replace("${{ runner.os }}", "Linux")
        .replace("${{ steps.deps-key.outputs.hash }}", inputs.hash)
        .replace("${{ steps.deps-key.outputs.base }}", inputs.base_hash)
        .replace("${{ steps.present.outputs.hash }}", inputs.present)
        .replace("${{ github.sha }}", SHA);
    if filled.contains("${{") {
        return refuse(format!("a key reads an input the row lacks: {filled}"));
    }
    Ok(filled)
}

/// The entry `actions/cache` restores. `entries` is oldest first.
fn restored<'a>(key: &str, fallbacks: &[String], entries: &'a [String]) -> Option<&'a String> {
    if let Some(exact) = entries.iter().find(|entry| entry.as_str() == key) {
        return Some(exact);
    }
    fallbacks.iter().find_map(|prefix| {
        entries
            .iter()
            .rev()
            .find(|entry| entry.starts_with(prefix.as_str()))
    })
}

/// A dependency build a scenario saved.
struct Dep {
    /// The group that saved it.
    group: &'static str,
    /// Its dependency hash.
    hash: String,
    /// Whether it was compiled through kache.
    kache: bool,
}

impl Dep {
    /// The key it was saved under.
    fn key(&self) -> String {
        if self.kache {
            kache(self.group, &self.hash, "Linux-arm64")
        } else {
            legacy(self.group, &self.hash, "Linux-arm64")
        }
    }
}

/// A workspace layer a scenario saved.
struct Layer {
    /// The group that saved it.
    group: &'static str,
    /// The runner it was saved on.
    os: &'static str,
    /// The dependency hash it was compiled over.
    hash: String,
    /// The commit it was saved for.
    sha: String,
}

impl Layer {
    /// The key it was saved under.
    fn key(&self) -> String {
        format!(
            "v0-ws-{}-{}-{}-{}",
            self.group, self.os, self.hash, self.sha
        )
    }
}

/// Twelve hex digits from the stream.
fn hash12(rng: &mut Rng) -> String {
    format!("{:012x}", rng.next_u64() & 0xffff_ffff_ffff)
}

/// Forty hex digits from the stream.
fn sha40(rng: &mut Rng) -> String {
    let (high, mid, low) = (rng.next_u64(), rng.next_u64(), rng.next_u64());
    format!("{high:016x}{mid:016x}{:08x}", low & 0xffff_ffff)
}

/// What a pull request row does with a cache holding `deps` and `layers` (oldest first), as a pair:
/// the layer it lays, and the hash of the dependency build its target truly holds, from the
/// scenario's own record. The base lock's hash is `base_hash`.
fn lay_choice(
    scratch: &Path,
    label: &str,
    row: &str,
    base_hash: &str,
    deps: &[Dep],
    layers: &[Layer],
) -> Result<(Option<String>, Option<String>), Failure> {
    let text = action("hosted-rust")?;
    let dep_keys: Vec<String> = deps.iter().map(Dep::key).collect();
    let layer_keys: Vec<String> = layers.iter().map(Layer::key).collect();
    let exact = dep_keys.contains(&kache("apps", row, "Linux-arm64"));
    // The base build restores only when rust-cache missed: the step is skipped on a hit.
    let (matched, held) = if exact {
        (None, Some(row.to_owned()))
    } else {
        let (key, fallbacks) = restore_keys(&text, BASE_BUILD)?;
        let inputs = Inputs {
            hash: row,
            base_hash,
            present: "",
        };
        let key = fill(&key, &inputs)?;
        let filled: Vec<String> = fallbacks
            .iter()
            .map(|prefix| fill(prefix, &inputs))
            .collect::<Result<_, _>>()?;
        let got = restored(&key, &filled, &dep_keys);
        let held = got.and_then(|entry| {
            deps.iter()
                .find(|dep| dep.key() == *entry && dep.group == "apps")
                .map(|dep| dep.hash.clone())
        });
        (got.cloned(), held)
    };
    let mut base = "";
    if let Some(key) = matched.as_deref() {
        base = key;
    }
    let call = Call {
        group: "apps",
        exact: if exact { "true" } else { "false" },
        hash: row,
        base,
        locale: None,
    };
    let present = named(scratch, label, &call)?;
    // The restore's own guard decides whether it runs over `none`.
    let skips_none = action_steps(&text)
        .iter()
        .find(|step| step.name == RESTORE)
        .and_then(|step| step.guard.as_deref())
        .is_some_and(|guard| guard.contains("steps.present.outputs.hash != 'none'"));
    if skips_none && present == "none" {
        return Ok((None, held));
    }
    let (key, fallbacks) = restore_keys(&text, RESTORE)?;
    let inputs = Inputs {
        hash: row,
        base_hash,
        present: &present,
    };
    let key = fill(&key, &inputs)?;
    let filled: Vec<String> = fallbacks
        .iter()
        .map(|prefix| fill(prefix, &inputs))
        .collect::<Result<_, _>>()?;
    Ok((restored(&key, &filled, &layer_keys).cloned(), held))
}

/// The layer the scenario's record says the row should lay: over the build it holds, on its own
/// runner and group, the entry of its own commit if there is one, else the newest.
fn expected_layer(held: Option<&str>, layers: &[Layer]) -> Option<String> {
    let hash = held?;
    let fits = |layer: &&Layer| layer.group == "apps" && layer.os == "Linux" && layer.hash == hash;
    layers
        .iter()
        .filter(fits)
        .find(|layer| layer.sha == SHA)
        .or_else(|| layers.iter().rev().find(fits))
        .map(Layer::key)
}

#[test]
fn sim_present_a_row_lays_only_a_layer_compiled_against_the_build_it_holds() -> Result<(), Failure>
{
    // The timeline of run 50484475852, drawn over and over: main saved layer(H) before it saved
    // deps(H), so a queue row of lock H misses rust-cache, restores an older build through the
    // fallbacks, and finds the newer layer first. Layers of other hashes, runners and groups sit
    // beside it. The row must lay the layer built over what its target holds, the one of its own
    // commit if it saved one, else the newest, and nothing when that build is foreign or absent.
    let scratch = world("timeline")?;
    replay_sweep("layer over the held build", 150, |rng, trace| {
        let pool: Vec<String> = (0..6).map(|_| hash12(rng)).collect();
        let row = pool.first().ok_or("an empty pool of hashes")?.clone();
        let groups = ["apps", "apps", "apps", "apps-x", "workspace"];
        let mut deps = Vec::new();
        for hash in &pool {
            if rng.chance(550) {
                deps.push(Dep {
                    group: rng.pick_named("dep group", &groups)?,
                    hash: hash.clone(),
                    kache: rng.chance(750),
                });
            }
        }
        let mut layers = Vec::new();
        for _ in 0..rng.between(0, 9) {
            layers.push(Layer {
                group: rng.pick_named("layer group", &groups)?,
                os: rng.pick_named("layer os", &["Linux", "Linux", "Linux", "Windows", "macOS"])?,
                hash: rng.pick_named("layer hash", &pool)?.clone(),
                sha: if rng.chance(150) {
                    SHA.to_owned()
                } else {
                    sha40(rng)
                },
            });
        }
        if rng.chance(700) {
            // Saved before its dependency build: the race.
            layers.push(Layer {
                group: "apps",
                os: "Linux",
                hash: row.clone(),
                sha: sha40(rng),
            });
        }
        let base_hash = if rng.chance(200) {
            "none".to_owned()
        } else {
            rng.pick_named("base hash", &pool)?.clone()
        };
        let (laid, held) = lay_choice(&scratch, "timeline", &row, &base_hash, &deps, &layers)?;
        let want = expected_layer(held.as_deref(), &layers);
        trace.record(&format!("{held:?} {laid:?} {want:?}"));
        if laid != want {
            return refuse(format!(
                "the target holds {held:?}; the row laid {laid:?}, not {want:?}; deps {:?}, layers {:?}",
                deps.iter().map(Dep::key).collect::<Vec<_>>(),
                layers.iter().map(Layer::key).collect::<Vec<_>>()
            ));
        }
        Ok(())
    })?;
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn sim_present_no_build_matches_no_layer_even_one_saved_under_the_name_none() -> Result<(), Failure>
{
    // `none` is a name the restore fills into the key, and the action claims it "matches no
    // layer". It does so only while nobody saves a layer under `none`. A layer so named, from a
    // writer that keyed by a failed step's empty answer, must still not be laid over a target
    // that holds nothing.
    let scratch = world("none-layer")?;
    for (label, hash) in [("by the word", "none"), ("by an empty name", "")] {
        let layers = [Layer {
            group: "apps",
            os: "Linux",
            hash: hash.to_owned(),
            sha: SHA.to_owned(),
        }];
        let (laid, held) = lay_choice(&scratch, label, ROW, "none", &[], &layers)?;
        if held.is_some() || laid.is_some() {
            return refuse(format!(
                "{label}: nothing is held ({held:?}), yet the row laid {laid:?}"
            ));
        }
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

/// A step of the action, as its text spells it.
struct Step {
    /// `- name:`.
    name: String,
    /// `id:`, when it has one.
    id: Option<String>,
    /// `if:`, when it has one.
    guard: Option<String>,
    /// Every line, comments excluded.
    lines: Vec<String>,
}

/// The ids a step's lines read through `steps.<id>.`.
fn reads(lines: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines {
        for (at, _) in line.match_indices("steps.") {
            let Some(tail) = line.get(at.saturating_add(6)..) else {
                continue;
            };
            let id: String = tail
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
                .collect();
            if tail
                .get(id.len()..)
                .is_some_and(|rest| rest.starts_with('.'))
            {
                found.push(id);
            }
        }
    }
    found
}

/// The steps of `hosted-rust`, in order.
fn action_steps(text: &str) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let after = text.lines().skip_while(|line| *line != "  steps:");
    for line in after.skip(1) {
        if let Some(name) = line.strip_prefix("    - name: ") {
            steps.push(Step {
                name: name.to_owned(),
                id: None,
                guard: None,
                lines: Vec::new(),
            });
        } else if let Some(step) = steps.last_mut() {
            if let Some(id) = line.strip_prefix("      id: ") {
                step.id = Some(id.trim().to_owned());
            }
            if let Some(guard) = line.strip_prefix("      if: ") {
                step.guard = Some(guard.trim().to_owned());
            }
            if !line.trim_start().starts_with('#') {
                step.lines.push(line.to_owned());
            }
        }
    }
    steps
}

#[test]
fn sim_present_the_step_runs_after_what_it_reads_and_every_reader_of_it_is_guarded_as_it_is()
-> Result<(), Failure> {
    // An agent moves a step up the file, or adds a reader of the name with a looser guard: an
    // output read before its step ran is an empty string, and an empty string in a key is a
    // restore of the wrong thing. Every `steps.<id>.` an action's step reads is the id of an
    // earlier step, the ids are unique, and a step reading the name is skipped when the naming
    // step is.
    let steps = action_steps(&action("hosted-rust")?);
    let naming = steps
        .iter()
        .find(|step| step.id.as_deref() == Some("present"))
        .ok_or("no step has the id present")?;
    if naming.name != NAME {
        return refuse(format!("the step with id present is {:?}", naming.name));
    }
    let mut seen: Vec<&str> = Vec::new();
    for step in &steps {
        for read in reads(&step.lines) {
            if !seen.contains(&read.as_str()) {
                return refuse(format!(
                    "step {:?} reads steps.{read}, which no earlier step is named",
                    step.name
                ));
            }
        }
        if let Some(id) = step.id.as_ref() {
            if seen.contains(&id.as_str()) {
                return refuse(format!("the id {id:?} names two steps"));
            }
            seen.push(id);
        }
    }
    let wanted = naming
        .guard
        .as_deref()
        .ok_or("the naming step has no guard")?;
    let mut readers = 0_usize;
    for step in &steps {
        let reads_name = reads(&step.lines).iter().any(|id| id == "present");
        if step.id.as_deref() != Some("present") && reads_name {
            readers = readers.saturating_add(1);
            // The naming step's own guard, or one that requires it to have run.
            let ran = step.guard.as_deref().is_some_and(|guard| {
                guard == wanted
                    || guard == "steps.present.outcome == 'success'"
                    || guard.starts_with("steps.present.outcome == 'success' && ")
            });
            if !ran {
                return refuse(format!(
                    "step {:?} reads the name under {:?}, not the naming step's {wanted:?}",
                    step.name, step.guard
                ));
            }
        }
    }
    if readers == 0 {
        return refuse("no step reads what the naming step names");
    }
    Ok(())
}
