//! The lane table, and the running of one lane.
//!
//! `scripts/gate-lanes.toml` is the one definition of what the gate checks, read
//! through the shared TOML-subset reader. A lane runs here once: its platform and
//! needs are judged, then its builtin check or shell command, and the outcome is
//! stamped and timed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use super::children::{Children, Launch, forget_launched_crate, inherited_env};
use super::toml_subset::{Table, list, raw, text};
use super::{
    Context, GateError, LaneResult, Status, Verdict, builtins, fail, invariants, prove, runners,
    skill_hygiene, tables_of, toolchain_latest, unsafe_boundary,
};

/// The lane table, relative to the repository root.
pub(super) const MANIFEST_REL: &str = "scripts/gate-lanes.toml";

/// The longest one child of the gate may run.
pub(super) const RUN_BOUND: Duration = Duration::from_secs(3600);

/// The boolean under `key` of a table.
pub(super) fn flag(table: &Table, key: &str) -> Option<bool> {
    match raw(table, key) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(_) | None => None,
    }
}

/// The boolean under `key`, or `fallback` when the key is absent.
fn flag_or(table: &Table, key: &str, fallback: bool) -> bool {
    match flag(table, key) {
        Some(true) => true,
        Some(false) => false,
        None => fallback,
    }
}

/// One lane of the table.
pub(super) struct Lane {
    /// The stable lane name.
    pub(super) id: String,
    /// `local`, `ci`, or both.
    pub(super) surfaces: Vec<String>,
    /// Whether an unavailable lane refuses the gate.
    pub(super) required: bool,
    /// The shell command.
    pub(super) command: Option<String>,
    /// The builtin check, instead of a command.
    pub(super) builtin: Option<String>,
    /// Prerequisites checked before the lane runs.
    pub(super) needs: Vec<String>,
    /// Platforms the lane applies to; empty means every host.
    pub(super) platforms: Vec<String>,
    /// Whether the lane belongs to the `--fast` set.
    pub(super) fast: bool,
    /// Why a lane is optional or platform-bound.
    pub(super) reason: String,
    /// Lanes that build the same feature set share a group.
    pub(super) group: Option<String>,
}

/// The lane table.
pub(super) struct Manifest {
    /// The `channel` of `rust-toolchain.toml`, the one file that names the
    /// nightly, or `unspecified` when the root holds none.
    pub(super) rust: String,
    /// Every lane, in order.
    pub(super) lanes: Vec<Lane>,
}

/// A whitespace-separated string or a list of strings.
fn as_list(table: &Table, key: &str) -> Vec<String> {
    if let Some(found) = text(table, key) {
        return found.split_whitespace().map(str::to_owned).collect();
    }
    match list(table, key) {
        Some(found) => found.to_vec(),
        None => Vec::new(),
    }
}

/// Builds and validates one lane from its table.
fn build_lane(table: &Table, place: &str, seen: &mut BTreeSet<String>) -> Result<Lane, GateError> {
    let id = match text(table, "id") {
        Some(id) if !id.is_empty() => id.to_owned(),
        Some(_) | None => {
            return fail(
                GateError::Manifest(format!("{place}: missing id")),
                "build_lane",
            );
        }
    };
    if !seen.insert(id.clone()) {
        return fail(
            GateError::Manifest(format!("{place}: duplicate id {id:?}")),
            "build_lane",
        );
    }
    let surfaces = as_list(table, "surfaces");
    if surfaces.is_empty()
        || surfaces
            .iter()
            .any(|surface| surface != "local" && surface != "ci")
    {
        return fail(
            GateError::Manifest(format!(
                "{place} surfaces: expected local/ci, got {surfaces:?}"
            )),
            "build_lane",
        );
    }
    let command = text(table, "command").map(str::to_owned);
    let builtin = text(table, "builtin").map(str::to_owned);
    if command.is_some() == builtin.is_some() {
        return fail(
            GateError::Manifest(format!("{place}: exactly one of command/builtin")),
            "build_lane",
        );
    }
    let in_ci = text(table, "ci_step").is_some() || text(table, "ci_job").is_some();
    if surfaces.iter().any(|surface| surface == "ci") && !in_ci {
        return fail(
            GateError::Manifest(format!("{place}: a ci lane needs ci_step or ci_job")),
            "build_lane",
        );
    }
    Ok(Lane {
        id,
        surfaces,
        required: flag_or(table, "required", true),
        command,
        builtin,
        needs: as_list(table, "needs"),
        platforms: as_list(table, "platforms"),
        fast: flag_or(table, "fast", false),
        reason: match text(table, "reason") {
            Some(found) if !found.is_empty() => found.to_owned(),
            Some(_) | None => String::new(),
        },
        group: text(table, "group").map(str::to_owned),
    })
}

/// Reads and validates the lane table under `root`.
pub(super) fn load_lanes(root: &Path) -> Result<Manifest, GateError> {
    let tables = tables_of(&root.join(MANIFEST_REL))?;
    let toolchain = root.join("rust-toolchain.toml");
    let channel = if builtins::is_file(&toolchain)? {
        tables_of(&toolchain)?
            .iter()
            .find(|table| table.path == "toolchain")
            .and_then(|table| text(table, "channel"))
            .map(str::to_owned)
    } else {
        None
    };
    let rust = match channel {
        Some(pinned) => pinned,
        None => "unspecified".to_owned(),
    };
    let mut lanes = Vec::new();
    let mut seen = BTreeSet::new();
    for table in tables
        .iter()
        .filter(|table| table.path == "lane" && table.array)
    {
        let place = format!("{MANIFEST_REL} lane[{}]", lanes.len());
        lanes.push(build_lane(table, &place, &mut seen)?);
    }
    Ok(Manifest { rust, lanes })
}

/// The name this host goes by in a lane's `platforms`.
pub(super) fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// Whether a lane applies to this host.
pub(super) fn platform_applies(lane: &Lane) -> bool {
    lane.platforms.is_empty() || lane.platforms.iter().any(|name| name == platform_name())
}

/// Whether the file's permissions let anyone execute it.
#[cfg(unix)]
fn has_execute_bit(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

/// Whether the file's permissions let anyone execute it; a platform without an
/// execute bit judges by the file alone.
#[cfg(not(unix))]
fn has_execute_bit(_meta: &fs::Metadata) -> bool {
    true
}

/// Whether `path` is an executable regular file.
pub(super) fn is_executable_file(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && has_execute_bit(&meta),
        Err(error) => {
            lgwks_std::trace::debug!(%error, path = %path.display(), "a need is not a readable file");
            false
        }
    }
}

/// Whether the prerequisite is available under `root`.
fn check_need(need: &str, root: &Path, env_path: &str) -> Result<bool, GateError> {
    let (kind, name) = match need.split_once(':') {
        Some((kind, name)) if !name.is_empty() => (kind, name),
        Some(_) | None => {
            return fail(
                GateError::Manifest(format!("unknown need {need:?}")),
                "check_need",
            );
        }
    };
    match kind {
        "script" => Ok(is_executable_file(&root.join(name))),
        "bin" => Ok(std::env::split_paths(env_path)
            .any(|directory| is_executable_file(&directory.join(name)))),
        "os" => Ok(platform_name() == name),
        _ => fail(
            GateError::Manifest(format!("unknown need {need:?}")),
            "check_need",
        ),
    }
}

/// The needs of `lane` that are not available.
pub(super) fn missing_needs(
    lane: &Lane,
    root: &Path,
    env_path: &str,
) -> Result<Vec<String>, GateError> {
    let mut missing = Vec::new();
    for need in &lane.needs {
        if !check_need(need, root, env_path)? {
            missing.push(need.clone());
        }
    }
    Ok(missing)
}

/// The `PATH` a lane's needs are checked against.
fn path_of(env: &BTreeMap<String, String>) -> String {
    match env.get("PATH") {
        Some(path) if !path.is_empty() => path.clone(),
        Some(_) | None => String::new(),
    }
}

/// The environment lanes run in.
pub(super) fn child_env(scratch: Option<&Path>, target: Option<&Path>) -> BTreeMap<String, String> {
    child_env_from(inherited_env(), scratch, target)
}

/// The environment lanes run in, given the environment `ci-local` was started in.
fn child_env_from(
    mut env: BTreeMap<String, String>,
    scratch: Option<&Path>,
    target: Option<&Path>,
) -> BTreeMap<String, String> {
    // `cargo run` exports the launched crate's description (`CARGO_PKG_*`,
    // `CARGO_MANIFEST_DIR`) to `ci-local`, and a lane's nested `cargo` took it for
    // its own: Cargo fingerprints those values, so every workspace crate that
    // reads one was rebuilt: 35 s locally and 55 to 112 s on the runners, and the
    // Build job hit its 5-minute limit (run 38776238519).
    forget_launched_crate(&mut env);
    // A pre-commit hook exports the repository it runs in (githooks(5)),
    // absolute in a worktree, and a lane's fixture `git init` under it turned
    // the shared config bare (2026-11-24). Each lane runs in `root`, so git
    // finds the repository there without them.
    for name in crate::redirecting_env::REDIRECTING_ENV {
        env.remove(name);
    }
    let existing = path_of(&env);
    // An empty `HOME` or `PATH` would leave a relative or empty entry, which a
    // shell reads as the checkout under test.
    if let Some(home) = env.get("HOME").filter(|home| !home.is_empty()) {
        let cargo = Path::new(home).join(".cargo").join("bin");
        let path = if existing.is_empty() {
            cargo.display().to_string()
        } else {
            format!("{}:{existing}", cargo.display())
        };
        env.insert("PATH".to_owned(), path);
    }
    // A caller that already chose incremental compilation keeps its choice: cargo
    // fingerprints the setting, so a lane that forced `0` over the workflow's `1`
    // rebuilt every workspace test target the earlier steps had just built, for
    // 2 m 43 s, and the Build job hit its 5-minute limit (run 38407172423).
    env.entry("CARGO_INCREMENTAL".to_owned())
        .or_insert_with(|| "0".to_owned());
    env.insert("CARGO_TERM_COLOR".to_owned(), "never".to_owned());
    env.entry("RUST_BACKTRACE".to_owned())
        .or_insert_with(|| "1".to_owned());
    if let Some(directory) = scratch {
        env.insert("TMPDIR".to_owned(), format!("{}/", directory.display()));
    }
    if let Some(directory) = target {
        env.insert(
            "CARGO_TARGET_DIR".to_owned(),
            directory.display().to_string(),
        );
    }
    env
}

/// Runs a builtin lane by name.
pub(super) fn run_builtin(name: &str, context: &Context<'_>) -> Result<Verdict, GateError> {
    match name {
        "unwrap-scan" => builtins::unwrap_scan(context),
        "secrets" => Ok(builtins::secrets::secrets(context)),
        "suppressions" => builtins::suppressions(context),
        "artifacts" => builtins::artifacts(context),
        "invariants" => invariants::invariants(context),
        "prove" => prove::prove(context),
        "contract-drift" => builtins::contract_drift(context),
        "toolchain-latest" => toolchain_latest::toolchain_latest(context),
        "docsrs-metadata" => runners::docsrs_metadata(context),
        "readme-quickstart" => builtins::readme_quickstart(context),
        "skill-hygiene" => skill_hygiene::skill_hygiene(context),
        "debug-e2e" => runners::debug_e2e(context),
        "unsafe-boundary" => Ok(unsafe_boundary::unsafe_boundary(context)),
        _ => Ok(Verdict {
            code: 2,
            detail: format!("unknown builtin {name:?}"),
        }),
    }
}

/// Opens a lane's log, making its directory.
fn open_log(path: &Path) -> Result<File, GateError> {
    if let Some(parent) = path.parent()
        && let Err(cause) = fs::create_dir_all(parent)
    {
        return fail(
            GateError::Io {
                path: parent.to_path_buf(),
                cause,
            },
            "open_log",
        );
    }
    match File::create(path) {
        Ok(file) => Ok(file),
        Err(cause) => fail(
            GateError::Io {
                path: path.to_path_buf(),
                cause,
            },
            "open_log",
        ),
    }
}

/// What a lane did, before it is timed and stamped.
struct Outcome {
    /// How it ended.
    status: Status,
    /// What there is to say about it.
    detail: String,
}

/// Runs a lane that applies and has its needs, writing to `log`.
fn execute_lane(
    lane: &Lane,
    root: &Path,
    env: &BTreeMap<String, String>,
    log: Option<&Path>,
    children: &Children,
) -> Result<Outcome, GateError> {
    let file = match log {
        Some(path) => Some(open_log(path)?),
        None => None,
    };
    if let Some(name) = lane.builtin.as_deref() {
        let context = Context {
            root,
            env,
            children,
            out: file.as_ref(),
        };
        let verdict = run_builtin(name, &context)?;
        if let Some(mut sink) = file.as_ref()
            && let Err(error) = writeln!(sink, "{}", verdict.detail)
        {
            lgwks_std::trace::debug!(%error, "a lane's log could not be written");
        }
        let status = if verdict.code == 0 {
            Status::Pass
        } else {
            Status::Fail
        };
        return Ok(Outcome {
            status,
            detail: verdict.detail,
        });
    }
    let command = match lane.command.as_deref() {
        Some(command) => command.to_owned(),
        None => String::new(),
    };
    let argv = ["bash".to_owned(), "-c".to_owned(), command];
    let code = children.run(
        &Launch {
            argv: &argv,
            root,
            env,
            stdin: None,
            bound: RUN_BOUND,
        },
        file.as_ref(),
    );
    let (status, detail) = if code == 0 {
        (Status::Pass, String::new())
    } else {
        (Status::Fail, format!("exit {code}"))
    };
    Ok(Outcome { status, detail })
}

/// Runs one lane, or says why it did not run.
pub(super) fn run_lane(
    lane: &Lane,
    root: &Path,
    env: &BTreeMap<String, String>,
    log: Option<&Path>,
    children: &Children,
) -> LaneResult {
    let started = super::time::stamp_at(SystemTime::now());
    let clock = Instant::now();
    let finish = |status: Status, detail: String| LaneResult {
        lane_id: lane.id.clone(),
        status,
        started: started.clone(),
        ended: super::time::stamp(),
        detail,
        seconds: clock.elapsed().as_secs_f64(),
    };
    if !platform_applies(lane) {
        return finish(
            Status::Skip,
            format!(
                "out of scope for {}; declared for {:?}",
                platform_name(),
                lane.platforms
            ),
        );
    }
    let missing = match missing_needs(lane, root, &path_of(env)) {
        Ok(missing) => missing,
        Err(error) => return finish(Status::Fail, error.to_string()),
    };
    if !missing.is_empty() {
        let status = if lane.required {
            Status::Blocked
        } else {
            Status::Skip
        };
        let need_list = missing.join(", ");
        let detail = if lane.reason.is_empty() {
            format!("missing prerequisite(s): {need_list}")
        } else {
            format!("missing prerequisite(s): {need_list} ({})", lane.reason)
        };
        return finish(status, detail);
    }
    match execute_lane(lane, root, env, log, children) {
        Ok(outcome) => finish(outcome.status, outcome.detail),
        Err(error) => finish(Status::Fail, format!("the lane could not run: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{child_env_from, flag};
    use crate::toml_subset::{list, read_tables, text};
    use std::collections::BTreeMap;

    /// A `needs` path that is not there is no executable, so its lane is
    /// blocked rather than run.
    #[test]
    fn lanes_a_need_that_is_not_there_is_not_executable() {
        let gone = std::path::Path::new("no-such-lanes-need/bin");
        assert!(!super::is_executable_file(gone));
    }

    /// `builtin = "skill-hygiene"` reaches the skill lane, not the unknown
    /// arm: an empty tree passes it with that lane's own words.
    #[test]
    fn lanes_dispatch_the_skill_hygiene_builtin() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = crate::fixture::Fixture::claim(&std::env::temp_dir(), "lanes-skills")?;
        let root = fixture.path();
        std::fs::create_dir_all(root.join("crates/lgwks-runtime/src"))?;
        std::fs::write(root.join("SKILLS.md"), "# Skills\n")?;
        std::fs::write(
            root.join("crates/lgwks-runtime/src/lib.rs"),
            "//! doctests\n",
        )?;
        let (children, env) = (crate::children::Children::new(false), BTreeMap::new());
        let context = crate::Context {
            root,
            env: &env,
            children: &children,
            out: None,
        };
        let verdict = super::run_builtin("skill-hygiene", &context)?;
        assert_eq!(verdict.code, 0, "{}", verdict.detail);
        assert!(
            verdict.detail.starts_with("every skill loads"),
            "{}",
            verdict.detail
        );
        Ok(())
    }

    /// The whole environment, so a variable a lane gains or loses fails here.
    #[test]
    fn a_lane_gets_exactly_this_environment() {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        };
        let full = map(&[
            ("HOME", "/sim/user"),
            ("PATH", "/usr/bin:/bin"),
            ("RUST_BACKTRACE", "full"),
            ("CARGO_TERM_COLOR", "always"),
            ("TMPDIR", "/tmp/old"),
            ("CARGO_TARGET_DIR", "/old/target"),
            ("EXTRA", "kept"),
        ]);
        let scratch = std::path::Path::new("/scratch");
        let target = std::path::Path::new("/target");
        assert_eq!(
            child_env_from(full, Some(scratch), Some(target)),
            map(&[
                ("HOME", "/sim/user"),
                ("PATH", "/sim/user/.cargo/bin:/usr/bin:/bin"),
                ("RUST_BACKTRACE", "full"),
                ("CARGO_TERM_COLOR", "never"),
                ("CARGO_INCREMENTAL", "0"),
                ("TMPDIR", "/scratch/"),
                ("CARGO_TARGET_DIR", "/target"),
                ("EXTRA", "kept"),
            ])
        );
        let homeless = map(&[("PATH", "/usr/bin"), ("TMPDIR", "/tmp/old")]);
        assert_eq!(
            child_env_from(homeless, None, None),
            map(&[
                ("PATH", "/usr/bin"),
                ("RUST_BACKTRACE", "1"),
                ("CARGO_TERM_COLOR", "never"),
                ("CARGO_INCREMENTAL", "0"),
                ("TMPDIR", "/tmp/old"),
            ])
        );
        for (home, path, seen) in [
            ("", "/usr/bin", "/usr/bin"),
            ("/sim/user", "", "/sim/user/.cargo/bin"),
        ] {
            let given = map(&[("HOME", home), ("PATH", path)]);
            assert_eq!(
                child_env_from(given, None, None).get("PATH"),
                Some(&seen.to_owned()),
                "HOME {home:?} and PATH {path:?} add no entry the checkout answers"
            );
        }
    }

    #[test]
    fn a_lane_keeps_the_incremental_setting_its_caller_chose() {
        let chosen = BTreeMap::from([("CARGO_INCREMENTAL".to_owned(), "1".to_owned())]);
        assert_eq!(
            child_env_from(chosen, None, None).get("CARGO_INCREMENTAL"),
            Some(&"1".to_owned()),
            "an explicit setting is not overwritten"
        );
        assert_eq!(
            child_env_from(BTreeMap::new(), None, None).get("CARGO_INCREMENTAL"),
            Some(&"0".to_owned()),
            "unset, a lane builds without incremental state"
        );
    }

    /// githooks(5): a hook runs with `GIT_DIR` and `GIT_INDEX_FILE` set to the
    /// repository being committed. On 2026-11-24 a lane run under pre-commit
    /// in a worktree left the shared `.git/config` bare. No lane inherits any
    /// of git's local variables (`REDIRECTING_ENV`), and the rest of the
    /// environment stays.
    #[test]
    fn lanes_never_inherit_a_hooks_repository() {
        let mut given = BTreeMap::new();
        for name in crate::redirecting_env::REDIRECTING_ENV {
            given.insert(name.to_owned(), "/decoy/.git/worktrees/w".to_owned());
        }
        given.insert("HOOK_PROBE".to_owned(), "kept".to_owned());
        let env = super::child_env_from(given, None, None);
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CONFIG_PARAMETERS",
            "GIT_PREFIX",
            "GIT_SHALLOW_FILE",
        ] {
            assert!(!env.contains_key(name), "{name} reaches a lane");
        }
        assert_eq!(env.get("HOOK_PROBE").map(String::as_str), Some("kept"));
    }

    /// The Cargo Book's "Environment variables Cargo sets for crates" is the
    /// source of the first list and its "configuration environment variables"
    /// the second; run 38776238519 and the bisect behind it (a nested `nextest
    /// list` rebuilt for 35 s when `CARGO_MANIFEST_DIR` or `CARGO_PKG_*` was
    /// set, and not when `CARGO_CRATE_NAME`, `CARGO_BIN_NAME` or
    /// `CARGO_PRIMARY_PACKAGE` was) are the incident.
    #[test]
    fn a_lane_does_not_inherit_the_crate_cargo_run_launched_it_for() {
        let launched = [
            ("CARGO_MANIFEST_DIR", "workspace/crates/lgwks-deps"),
            (
                "CARGO_MANIFEST_PATH",
                "workspace/crates/lgwks-deps/Cargo.toml",
            ),
            ("CARGO_PKG_NAME", "lgwks_deps"),
            ("CARGO_PKG_VERSION", "3.0.1"),
            ("CARGO_PKG_VERSION_PRE", ""),
            ("CARGO_CRATE_NAME", "ci_local"),
            ("CARGO_BIN_NAME", "ci-local"),
            ("CARGO_PRIMARY_PACKAGE", "1"),
            ("CARGO_BIN_EXE_ci-local", "target/debug/ci-local"),
            ("CARGO_TARGET_TMPDIR", "target/tmp"),
        ];
        let configuration = [
            ("CARGO", "toolchain/bin/cargo"),
            ("CARGO_HOME", "home/.cargo"),
            ("CARGO_TARGET_DIR", "target"),
            ("CARGO_BUILD_JOBS", "3"),
            ("CARGO_PROFILE_TEST_DEBUG", "line-tables-only"),
            (
                "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS",
                "-Cdebuginfo=0",
            ),
            ("CARGO_INCREMENTAL", "1"),
            ("RUSTC_WRAPPER", "sccache"),
        ];
        let started = launched
            .into_iter()
            .chain(configuration)
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        let received = child_env_from(started, None, None);
        for (name, _) in launched {
            assert!(
                !received.contains_key(name),
                "{name} describes the crate Cargo launched, not the lane"
            );
        }
        for (name, value) in configuration {
            assert_eq!(
                received.get(name).map(String::as_str),
                Some(value),
                "{name} is Cargo configuration and a lane keeps it"
            );
        }
    }

    #[test]
    fn a_lane_table_reads_strings_flags_lists_and_multiline_commands() -> Result<(), String> {
        let source = "[toolchain]\nrust = \"1.99.0\"\n\n# a comment\n[[lane]]\nid = \"alpha\"\nrequired = false\nneeds = [\"bin:cargo\", \"script:a.sh\"]\ncommand = \"\"\"\\\ncargo one && \\\ncargo two\\\n\"\"\"\n";
        let tables = read_tables(source).map_err(|error| error.to_string())?;
        let lane = tables
            .iter()
            .find(|table| table.path == "lane")
            .ok_or("no lane table")?;
        assert_eq!(text(lane, "id"), Some("alpha"), "a plain string");
        assert_eq!(flag(lane, "required"), Some(false), "a boolean");
        assert_eq!(
            list(lane, "needs").map(<[String]>::len),
            Some(2),
            "a list of strings"
        );
        assert_eq!(
            text(lane, "command"),
            Some("cargo one && cargo two"),
            "line continuations fold"
        );
        Ok(())
    }

    #[test]
    fn a_missing_key_is_absent_not_defaulted() -> Result<(), String> {
        let tables =
            read_tables("[[lane]]\nid = \"alpha\"\n").map_err(|error| error.to_string())?;
        let lane = tables
            .iter()
            .find(|table| table.path == "lane")
            .ok_or("no lane table")?;
        assert_eq!(flag(lane, "required"), None, "absent stays absent");
        assert_eq!(text(lane, "command"), None, "absent stays absent");
        Ok(())
    }
}
