//! The cache pruner and the workspace layers (ADR 0041, ADR 0128).
//!
//! Source: main saves one workspace layer per commit for each row that takes
//! one, beside 9.7 GB of dependency builds under a 10 GB cap (18 entries, read
//! 2026-12-18). Requirement proved: `cache-budget.yml`'s step keeps only the
//! newest layer of each key family, prunes by last use as before, holds the
//! budget one GiB under the cap the API reports (9 GiB when it cannot be
//! read), and sheds layers oldest first before it fails on the budget.
//!
//! The oracle computes each seed's survivors from the entries alone; the step
//! runs under bash against a `gh` that serves the seed's entries and records
//! each delete.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ci_two_speed::step_body;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// Seeds per sweep. Each seed spawns one bash and a few `jq`.
const SEEDS: u64 = 16;

/// The pruning step of `cache-budget.yml`.
const STEP: &str = "Delete the entries no current main run uses";

/// One GiB.
const GIB: u64 = 1 << 30;

/// The unit an entry's size is drawn in.
const HALF_GIB: u64 = 1 << 29;

/// Layer families: the key without its commit.
const FAMILIES: [&str; 3] = [
    "v0-ws-all-targets-Linux-aaaa",
    "v0-ws-bot-rest-Linux-aaaa",
    "v0-ws-all-targets-Linux-bbbb",
];

/// The `gh` the step calls: the seed's entries less those deleted, a cap or a
/// refusal, one push run per workflow that started at 10:00 and no warm run, as
/// GitHub lists runs and through the step's own `--jq` filter, and each delete
/// appended to `deleted`.
const GH: &str = r#"#!/bin/bash
sim="${SIM_DIR}"
unset runs
case " $* " in
  *" -X DELETE "*) all="$*"; id="${all##*/caches/}"; printf '%s\n' "${id%% *}" >> "${sim}/deleted"; exit 0 ;;
  *"/cache/storage-limit "*) if [ -s "${sim}/limit" ]; then cat "${sim}/limit"; exit 0; fi
    echo "HTTP 403: Resource not accessible by integration" >&2; exit 1 ;;
  *"event=workflow_dispatch"*) runs="" ;;
  *"/runs?"*) runs='{"conclusion":"success","run_started_at":"2026-12-18T10:00:00Z","head_sha":"0123abcd"}' ;;
  *"/caches?per_page=100 "*)
    awk -F'\t' 'FILENAME == ARGV[1] { gone[$1] = 1; next } !($1 in gone) { print $2 }' \
      "${sim}/deleted" "${sim}/entries"; exit 0 ;;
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

/// One cache entry as the seed draws it.
struct Entry {
    id: u64,
    key: String,
    main: bool,
    /// Minutes after 08:00 it was saved, distinct per entry.
    created: u64,
    /// Whether a job read it after the cutoff run started.
    touched: bool,
    size: u64,
}

impl Entry {
    /// The family of a main layer: its key without the commit.
    fn layer_family(&self) -> Option<&str> {
        if !self.main || !self.key.starts_with("v0-ws-") {
            return None;
        }
        self.key.rsplit_once('-').map(|(family, _)| family)
    }

    /// The entry as the caches API lists it.
    fn json(&self) -> String {
        let reference = if self.main {
            "refs/heads/main"
        } else {
            "refs/pull/7/merge"
        };
        let (hour, minute) = (
            self.created.div_euclid(60).saturating_add(8),
            self.created.rem_euclid(60),
        );
        let accessed = if self.touched {
            "2026-12-18T10:30:00.123Z"
        } else {
            "2026-12-18T09:30:00Z"
        };
        format!(
            r#"{{"id":{},"ref":"{reference}","key":"{}","created_at":"2026-12-18T{hour:02}:{minute:02}:00Z","last_accessed_at":"{accessed}","size_in_bytes":{}}}"#,
            self.id, self.key, self.size
        )
    }
}

/// The entries one seed holds: dependency builds, a pull request's, and up to
/// three layers in each family.
fn draw(rng: &mut Rng) -> Vec<Entry> {
    let mut keys = Vec::new();
    for dep in 0..rng.between(2, 5) {
        keys.push((format!("v0-rust-dep{dep}-Linux-aaaa"), true));
    }
    for pr in 0..rng.between(0, 2) {
        keys.push((format!("v0-rust-pr{pr}-Linux-aaaa"), false));
    }
    for family in FAMILIES {
        for _ in 0..rng.between(0, 3) {
            keys.push((
                format!("{family}-{:08x}", rng.next_u64() & 0xffff_ffff),
                true,
            ));
        }
    }
    let mut entries = Vec::new();
    let (mut id, mut created) = (0_u64, 0_u64);
    for (key, main) in keys {
        id = id.saturating_add(1);
        created = created.saturating_add(u64::from(rng.between(1, 3)));
        entries.push(Entry {
            id,
            key,
            main,
            created,
            touched: rng.between(0, 3) > 0,
            size: u64::from(rng.between(1, 6)).saturating_mul(HALF_GIB),
        });
    }
    entries
}

/// The ids the step must delete, and whether it must pass, for `entries`
/// under `budget`.
fn expected(entries: &[Entry], budget: u64) -> (BTreeSet<u64>, bool) {
    let mut deleted = BTreeSet::new();
    for entry in entries {
        let replaced = entry.layer_family().is_some_and(|family| {
            entries
                .iter()
                .any(|other| other.layer_family() == Some(family) && other.created > entry.created)
        });
        if !entry.main || !entry.touched || replaced {
            deleted.insert(entry.id);
        }
    }
    let mut total: u64 = entries
        .iter()
        .filter(|entry| !deleted.contains(&entry.id))
        .map(|entry| entry.size)
        .sum();
    let mut layers: Vec<&Entry> = entries
        .iter()
        .filter(|entry| entry.key.starts_with("v0-ws-") && !deleted.contains(&entry.id))
        .collect();
    layers.sort_by_key(|entry| entry.created);
    for layer in layers {
        if total <= budget {
            break;
        }
        deleted.insert(layer.id);
        total = total.saturating_sub(layer.size);
    }
    (deleted, total <= budget)
}

/// The value of `name: "<value>"` in `workflow`.
fn env_value<'a>(workflow: &'a str, name: &str) -> Result<&'a str, Failure> {
    let prefix = format!("{name}: ");
    match workflow
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix.as_str()))
    {
        Some(value) => Ok(value.trim_matches('"')),
        None => refuse(format!("cache-budget.yml sets no {name}")),
    }
}

/// A scratch directory with the stand-in `gh` in its `bin`.
fn scratch() -> Result<PathBuf, Failure> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sim-cache-budget-layers");
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(dir.join("bin"))?;
    fs::create_dir_all(dir.join("temp"))?;
    let gh = dir.join("bin").join("gh");
    fs::write(&gh, GH)?;
    let chmod = Command::new("chmod").arg("755").arg(&gh).status()?;
    if !chmod.success() {
        return refuse("chmod could not mark the stand-in gh executable");
    }
    Ok(dir)
}

/// One seed: draw the entries and a cap, run the step, compare.
fn case(dir: &Path, workflow: &str, rng: &mut Rng, trace: &mut Trace) -> Result<(), Failure> {
    let entries = draw(rng);
    let cap = *rng
        .pick(&[Some(10_u64), Some(30), Some(1), None])
        .ok_or("no cap")?;
    let fallback: u64 = env_value(workflow, "BUDGET_BYTES")?.parse()?;
    let (budget, limit) = match cap {
        Some(gb) if gb > 1 => (gb.saturating_sub(1).saturating_mul(GIB), format!("{gb}\n")),
        Some(gb) => (fallback, format!("{gb}\n")),
        None => (fallback, String::new()),
    };
    let lines: Vec<String> = entries
        .iter()
        .rev()
        .map(|entry| format!("{}\t{}\n", entry.id, entry.json()))
        .collect();
    fs::write(dir.join("entries"), lines.concat())?;
    fs::write(dir.join("deleted"), "")?;
    fs::write(dir.join("limit"), limit)?;
    let path = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH")?);
    let ran = Command::new("bash")
        .arg("-c")
        .arg(step_body(workflow, STEP)?)
        .env_clear()
        .env("PATH", path)
        .env("HOME", dir)
        .env("SIM_DIR", dir)
        .env("RUNNER_TEMP", dir.join("temp"))
        .env("GITHUB_REPOSITORY", "o/r")
        .env("BUDGET_BYTES", fallback.to_string())
        .env("SAVING_WORKFLOWS", env_value(workflow, "SAVING_WORKFLOWS")?)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    let got: BTreeSet<u64> = fs::read_to_string(dir.join("deleted"))?
        .lines()
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let (want, passes) = expected(&entries, budget);
    if got != want || ran.success() != passes {
        return refuse(format!(
            "cap {cap:?}: deleted {got:?}, want {want:?}; passed {}, want {passes}",
            ran.success()
        ));
    }
    trace.record(&format!("{cap:?} {got:?} {passes}"));
    Ok(())
}

#[test]
fn the_pruner_keeps_the_newest_layer_of_each_family_and_sheds_layers_before_failing()
-> Result<(), Failure> {
    // A seed draws two to five dependency builds, a pull request's entries and
    // up to three layers in each family, each touched since the cutoff or not,
    // and a cap of 10 GB, 30 GB, an unusable 1 GB or a refused read.
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/cache-budget.yml");
    let workflow = fs::read_to_string(path)?;
    let dir = scratch()?;
    replay_sweep("cache budget layers", SEEDS, |rng, trace| {
        case(&dir, &workflow, rng, trace)
    })?;
    fs::remove_dir_all(&dir)?;
    Ok(())
}
