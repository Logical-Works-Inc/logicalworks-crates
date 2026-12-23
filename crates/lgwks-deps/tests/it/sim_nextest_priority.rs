//! The workspace simulations start first under the nextest the gate runs, and
//! the priorities set above them are left alone.
//!
//! `sim_workspace_slices` reads `.config/nextest.toml` as text. Here the real
//! file is copied, byte for byte, into a fixture workspace of six crates named
//! as the real ones, each holding drawn tests; `cargo nextest run -j 1` runs
//! them one slice of three at a time, as `ci.yml` slices the workspace, and the
//! order the tests start in is read from its report. The oracle is the promise,
//! not the file: a test of the three boosted crates with a `sim_` module or
//! function starts before every test no override names, and after every test an
//! earlier override already put first.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::lock_fixture::Scratch;
use crate::replay::{Failure, refuse, replay_sweep};
use crate::sim::{Rng, Trace};

/// A test no override names.
const PLAIN: u32 = 0;
/// A simulation of the three crates the new override names.
const SIMULATION: u32 = 1;
/// A long test an earlier override starts at priority 40, ahead of its peers.
const LONG: u32 = 2;
/// A test an earlier override puts first at priority 50.
const RELEASE: u32 = 3;
/// A test an earlier override puts first at priority 100.
const EXCLUSIVE: u32 = 4;

/// The fixtures the journey runs: a seed, and whether the slices run under the
/// filter `ci.yml` gives the workspace job (no storefront binary, no
/// `lgwks_runtime`) or with every test of the fixture.
const RUNS: [(u64, bool); 3] = [(3, true), (8, false), (21, false)];

/// How many slices the fixture is cut into, as the workspace job's matrix does.
const SLICES: u32 = 3;

/// The crates whose simulations the override starts first.
const BOOSTED: [&str; 3] = ["lgwks_deps", "lgwks_std", "lgwks_ast"];

/// The crate whose `churn-slot` binary the config's setup script builds.
const WRAPPER_CRATE: &str = "lgwks_deps";

/// Each crate of the fixture and the test binaries it holds besides its lib.
const TARGETS: [(&str, &[&str]); 6] = [
    ("lgwks_deps", &["it", "storefront_consumers"]),
    ("lgwks_std", &["it", "http_alloc"]),
    ("lgwks_ast", &["it"]),
    ("lgwks_runtime", &["it", "sim_review_path"]),
    ("lgwks_auth", &["it"]),
    ("lgwks_gpu", &["main_thread"]),
];

/// What the overrides above the new one promise, as their own comments say: the
/// crate, the test binary (`*` for any, empty for the lib), the starts of the
/// names it keeps (empty: every name) and the tier it keeps them at. The first
/// row that fits a test wins.
const EARLIER: [(&str, &str, &[&str], u32); 12] = [
    ("lgwks_std", "it", &["sim_legacy_vba_"], LONG),
    ("lgwks_ast", "it", &["hostile::"], LONG),
    (
        "lgwks_deps",
        "storefront_consumers",
        &["sim_agent_standards::"],
        RELEASE,
    ),
    ("lgwks_deps", "storefront_consumers", &[""], EXCLUSIVE),
    (
        "lgwks_deps",
        "it",
        &[
            "sim_release_restart::",
            "sim_release_cut::",
            "sim_release_pins::",
            "ai_authoring::",
        ],
        RELEASE,
    ),
    ("lgwks_std", "it", &["sim_random_error::"], EXCLUSIVE),
    ("lgwks_std", "http_alloc", &[""], EXCLUSIVE),
    (
        "lgwks_std",
        "it",
        &[
            "sim_shared_policy_tiers::",
            "sim_task_public::",
            "sim_tenant_isolation::",
        ],
        RELEASE,
    ),
    ("lgwks_std", "*", &["task::sim_pool_lifetime::"], RELEASE),
    (
        "lgwks_runtime",
        "it",
        &[
            "journal_scale::",
            "process_fire::",
            "sim_sealed_disk::sealed_disk_seed_sweep",
        ],
        EXCLUSIVE,
    ),
    (
        "lgwks_runtime",
        "it",
        &["sim_cas::", "sim_task_resume::"],
        RELEASE,
    ),
    ("lgwks_runtime", "sim_review_path", &[""], RELEASE),
];

/// The names every test binary of the fixture holds, whatever the seed: spellings
/// that are simulations and spellings that only look like one. `\u{0455}` is the
/// Cyrillic letter that looks like `s`.
const FIXED: [&str; 8] = [
    "sim_anchor",
    "zz::sim_anchor",
    "sim_zz::anchor",
    "plain_anchor",
    "aa_sim_anchor",
    "\u{0455}im_anchor",
    "simulate_anchor",
    "zz::sim_",
];

/// The words the drawn names are made of; none starts an earlier override's name.
const WORDS: [&str; 12] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima",
];

/// A stand-in for the `churn-slot` wrapper the config runs every test through:
/// it runs the test binary it is given and exits with its code.
const PASS_THROUGH: &str = "use std::process::Command;\n\
fn main() -> Result<(), Box<dyn std::error::Error>> {\n\
    let mut args = std::env::args_os().skip(1);\n\
    let Some(program) = args.next() else {\n\
        return Err(\"no program\".into());\n\
    };\n\
    let status = Command::new(program).args(args).status()?;\n\
    let Some(code) = status.code() else {\n\
        return Err(\"signalled\".into());\n\
    };\n\
    std::process::exit(code);\n\
}\n";

/// The run key of a test: its crate, its test binary (empty for the lib) and its name.
type Key = (String, String, String);

/// One test of the fixture and the tier the promise gives it.
#[derive(Clone, Debug)]
struct Case {
    /// The crate holding the test.
    krate: &'static str,
    /// The test binary: `it`, another integration test, or empty for the lib.
    target: &'static str,
    /// The module path and function, as nextest prints it.
    name: String,
    /// What the promise says about where it starts.
    tier: u32,
}

impl Case {
    /// The key a report line names this test by.
    fn key(&self) -> Key {
        (
            self.krate.to_owned(),
            self.target.to_owned(),
            self.name.clone(),
        )
    }
}

/// Whether an earlier row's binary is this one.
fn binary_fits(row_target: &str, target: &str) -> bool {
    row_target == target || (row_target == "*" && target.is_empty())
}

/// The tier the promise gives a test: an earlier override's, else the simulation
/// tier for a `sim_` segment in the three crates, else none.
fn expected_tier(krate: &str, target: &str, name: &str) -> u32 {
    for &(row_crate, row_target, prefixes, tier) in &EARLIER {
        if row_crate == krate
            && (row_target == "*" || row_target == target)
            && prefixes.iter().any(|prefix| name.starts_with(prefix))
        {
            return tier;
        }
    }
    let simulation = name.split("::").any(|segment| segment.starts_with("sim_"));
    if simulation && BOOSTED.contains(&krate) {
        SIMULATION
    } else {
        PLAIN
    }
}

/// A test an earlier override names, spelled from the start of that name.
fn anchor(prefix: &str) -> String {
    if prefix.is_empty() {
        "plain_row_anchor".to_owned()
    } else if prefix.ends_with("::") {
        format!("{prefix}anchor")
    } else {
        format!("{prefix}_anchor")
    }
}

/// One drawn test name: a simulation spelled in a way the regex must catch, or a
/// plain one, or one that only looks like a simulation.
fn draw_name(rng: &mut Rng) -> Result<String, Failure> {
    let word = rng.pick_named("words", &WORDS)?;
    let other = rng.pick_named("words", &WORDS)?;
    let shape = rng.below(14);
    Ok(match shape {
        0 => format!("sim_{word}"),
        1 => format!("{other}::sim_{word}"),
        2 => format!("sim_{other}::{word}"),
        3 => format!("{other}::{word}::sim_{word}"),
        4 => (*word).to_owned(),
        5 => format!("{other}::{word}"),
        6 => format!("{word}_sim_{other}"),
        7 => format!("xsim_{word}"),
        8 => format!("simulate_{word}"),
        9 => format!("sim{word}"),
        10 => format!("\u{0455}im_{word}"),
        11 => format!("SIM_{word}"),
        12 => format!("{other}::sim_{word}::sim_{other}"),
        _ => format!("{other}::_sim_{word}"),
    })
}

/// The tests of a seed's fixture, drawn: the fixed names in every binary, a row
/// of each earlier override, and some drawn names.
fn catalog(rng: &mut Rng) -> Result<Vec<Case>, Failure> {
    let mut cases = Vec::new();
    let mut seen = BTreeSet::new();
    for &(krate, targets) in &TARGETS {
        for target in std::iter::once("").chain(targets.iter().copied()) {
            let mut names: Vec<String> = FIXED.iter().map(|name| (*name).to_owned()).collect();
            for &(row_crate, row_target, prefixes, _) in &EARLIER {
                if row_crate == krate && binary_fits(row_target, target) {
                    names.extend(prefixes.iter().map(|prefix| anchor(prefix)));
                }
            }
            for _ in 0..rng.between(3, 7) {
                names.push(draw_name(rng)?);
            }
            for name in names {
                if seen.insert((krate, target, name.clone())) {
                    let tier = expected_tier(krate, target, &name);
                    cases.push(Case {
                        krate,
                        target,
                        name,
                        tier,
                    });
                }
            }
        }
    }
    Ok(cases)
}

/// Modules and test functions, to be written as one Rust file.
#[derive(Default)]
struct Tree {
    /// The test functions at this level.
    fns: BTreeSet<String>,
    /// The modules at this level.
    mods: BTreeMap<String, Tree>,
}

impl Tree {
    /// Add the test at `path`: modules first, the function last.
    fn add(&mut self, path: &[&str]) {
        let Some((head, rest)) = path.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.fns.insert((*head).to_owned());
        } else {
            self.mods.entry((*head).to_owned()).or_default().add(rest);
        }
    }

    /// Write the tree, each top-level item behind `gate`.
    fn render(&self, out: &mut String, gate: &str) -> Result<(), std::fmt::Error> {
        for name in &self.fns {
            writeln!(out, "{gate}#[test]\nfn {name}() {{}}")?;
        }
        for (name, kid) in &self.mods {
            writeln!(out, "{gate}mod {name} {{")?;
            kid.render(out, "")?;
            writeln!(out, "}}")?;
        }
        Ok(())
    }
}

/// The Rust file holding `cases` of one crate's one test binary.
fn source(cases: &[Case], krate: &str, target: &str, gate: &str) -> Result<String, Failure> {
    let mut tree = Tree::default();
    for case in cases {
        if case.krate == krate && case.target == target {
            let path: Vec<&str> = case.name.split("::").collect();
            tree.add(&path);
        }
    }
    let mut out = String::new();
    tree.render(&mut out, gate)?;
    Ok(out)
}

/// Write the fixture workspace: the repository's own nextest config, one crate
/// per name with its drawn tests, and the wrapper the config's setup builds.
fn write_fixture(root: &Path, cases: &[Case]) -> Result<(), Failure> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::create_dir_all(root.join(".config"))?;
    fs::copy(
        repo.join(".config/nextest.toml"),
        root.join(".config/nextest.toml"),
    )?;
    fs::copy(
        repo.join("rust-toolchain.toml"),
        root.join("rust-toolchain.toml"),
    )?;
    let members: Vec<String> = TARGETS
        .iter()
        .map(|&(krate, _)| format!("\"{krate}\""))
        .collect();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nmembers = [{}]\nresolver = \"3\"\n",
            members.join(", ")
        ),
    )?;
    for &(krate, targets) in &TARGETS {
        let dir = root.join(krate);
        fs::create_dir_all(dir.join("src").join("bin"))?;
        fs::create_dir_all(dir.join("tests"))?;
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{krate}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )?;
        fs::write(
            dir.join("src").join("lib.rs"),
            source(cases, krate, "", "#[cfg(test)]\n")?,
        )?;
        for target in targets {
            fs::write(
                dir.join("tests").join(format!("{target}.rs")),
                source(cases, krate, target, "")?,
            )?;
        }
    }
    let wrapper = root
        .join(WRAPPER_CRATE)
        .join("src")
        .join("bin")
        .join("churn-slot.rs");
    fs::write(wrapper, PASS_THROUGH)?;
    Ok(())
}

/// Whether a variable of this process would steer the nested cargo off the fixture.
fn scrubbed(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let prefixes = [
        "NEXTEST",
        "CARGO_PKG_",
        "CARGO_MANIFEST_",
        "CARGO_BIN_",
        "CARGO_CRATE_",
        "CARGO_PRIMARY_",
        "CARGO_BUILD_",
        "CARGO_ENCODED_",
        "RUSTC_",
        "RUSTFLAGS",
        "RUSTDOCFLAGS",
    ];
    prefixes.iter().any(|prefix| name.starts_with(prefix))
}

/// The last lines of `text`, for a refusal to carry.
fn tail(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().rev().take(40).collect();
    lines.reverse();
    lines.join("\n")
}

/// Run `cargo` with `args` in the fixture, and return what it printed.
fn cargo(root: &Path, target: &Path, args: &[&str]) -> Result<String, Failure> {
    let mut command = Command::new("cargo");
    command
        .args(args)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TERM_COLOR", "never")
        .env("NO_COLOR", "1");
    for (name, _) in std::env::vars_os() {
        if scrubbed(&name) {
            command.env_remove(&name);
        }
    }
    let output = command
        .output()
        .map_err(|error| format!("cargo could not start: {error}"))?;
    let printed = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.code() != Some(0) {
        return refuse(format!(
            "cargo {args:?} exited {:?}:\n{}",
            output.status.code(),
            tail(&printed)
        ));
    }
    Ok(printed)
}

/// The tests a nextest report says passed, in the order it says so.
fn passed(report: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    for line in report.lines() {
        let line = line.trim();
        if !line.starts_with("PASS ") {
            continue;
        }
        let mut words = line.split_whitespace().rev();
        let (Some(name), Some(binary)) = (words.next(), words.next()) else {
            continue;
        };
        let (krate, target) = match binary.split_once("::") {
            Some(pair) => pair,
            None => (binary, ""),
        };
        keys.push((krate.to_owned(), target.to_owned(), name.to_owned()));
    }
    keys
}

/// Hold what each slice ran to the promise: every test ran once in some slice,
/// and no test started after a test of a lower tier.
fn judge(cases: &[Case], filtered: bool, slices: &[Vec<Key>]) -> Result<(), Failure> {
    let tiers: BTreeMap<Key, u32> = cases.iter().map(|case| (case.key(), case.tier)).collect();
    let wanted: BTreeSet<Key> = cases
        .iter()
        .filter(|case| {
            !filtered || (case.krate != "lgwks_runtime" && case.target != "storefront_consumers")
        })
        .map(Case::key)
        .collect();
    let mut ran = BTreeSet::new();
    for (at, slice) in slices.iter().enumerate() {
        let mut lowest: Option<(u32, &Key)> = None;
        let mut tiers_seen = BTreeSet::new();
        for key in slice {
            let Some(&tier) = tiers.get(key) else {
                return refuse(format!("slice {at} ran {key:?}, which the fixture lacks"));
            };
            if !ran.insert(key.clone()) {
                return refuse(format!("{key:?} ran in two slices"));
            }
            tiers_seen.insert(tier);
            if let Some((low, early)) = lowest
                && tier > low
            {
                return refuse(format!(
                    "slice {at}: {key:?} (tier {tier}) started after {early:?} (tier {low})"
                ));
            }
            if lowest.is_none_or(|(low, _)| tier < low) {
                lowest = Some((tier, key));
            }
        }
        if tiers_seen.len() < 3 {
            return refuse(format!(
                "slice {at} holds tiers {tiers_seen:?}: too thin to order anything"
            ));
        }
    }
    if ran != wanted {
        let missing: Vec<&Key> = wanted.difference(&ran).take(5).collect();
        return refuse(format!("tests that never ran: {missing:?}"));
    }
    Ok(())
}

/// The slices of one drawn fixture, run under the repository's nextest config.
fn run_fixture(seed: u64, filtered: bool) -> Result<(), Failure> {
    let cases = catalog(&mut Rng::new(seed))?;
    let scratch = Scratch::new("nextest-priority")?;
    let root = scratch.path().join("fixture");
    write_fixture(&root, &cases)?;
    let target = scratch.path().join("target");
    cargo(&root, &target, &["generate-lockfile", "--offline"])?;
    let mut slices = Vec::new();
    for slice in 1..=SLICES {
        let partition = format!("slice:{slice}/{SLICES}");
        let mut args = vec![
            "nextest",
            "run",
            "--locked",
            "--workspace",
            "-j",
            "1",
            "--color",
            "never",
            "--status-level",
            "pass",
            "--final-status-level",
            "none",
            "--partition",
            &partition,
        ];
        if filtered {
            args.extend([
                "-E",
                "not binary(storefront_consumers) and not package(lgwks_runtime)",
            ]);
        }
        slices.push(passed(&cargo(&root, &target, &args)?));
    }
    judge(&cases, filtered, &slices)
        .map_err(|error| format!("seed {seed}, filtered {filtered}: {error}").into())
}

/// A worst day for the order: a simulation spelled at the top, nested, behind a
/// lookalike letter or an underscore, beside tests an earlier override puts first.
#[test]
fn sim_a_simulation_starts_before_plain_tests_and_after_the_earlier_priorities()
-> Result<(), Failure> {
    for (seed, filtered) in RUNS {
        run_fixture(seed, filtered)?;
    }
    Ok(())
}

/// A seed draws one fixture: the same tests, the same tiers, every tier present.
#[test]
fn sim_the_fixture_a_seed_draws_replays_and_covers_every_tier() -> Result<(), Failure> {
    replay_sweep(
        "nextest-priority-catalog",
        200,
        |rng: &mut Rng, trace: &mut Trace| {
            let cases = catalog(rng)?;
            let tiers: BTreeSet<u32> = cases.iter().map(|case| case.tier).collect();
            if tiers != BTreeSet::from([PLAIN, SIMULATION, LONG, RELEASE, EXCLUSIVE]) {
                return refuse(format!("the catalog holds tiers {tiers:?}"));
            }
            for case in &cases {
                trace.record(&format!(
                    "{}/{}/{} {}",
                    case.krate, case.target, case.name, case.tier
                ));
            }
            Ok(())
        },
    )
}
