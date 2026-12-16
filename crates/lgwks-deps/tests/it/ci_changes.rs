//! Steps of `ci.yml`, each run as CI runs it: its own body under bash, with
//! fake tools on `PATH` in a scratch directory.
//!
//! Source: PR 1142, run 45417609208. GitHub answered the pull request's file
//! listing with HTTP 500 ("this diff is temporarily unavailable due to heavy
//! server load"). Under `set -euo pipefail` the step exited 1, so the required
//! `Build and workspace tests` row failed with every test unrun. Requirement
//! proved (INV-CI-DOCS-ONLY-1): a listing that fails is code, so the suites
//! run, and a listing of only reader-facing pages is not.
//!
//! Source: Gemini's CI review for the Director, 2026-11-24, "Crate-graph and
//! AST blast-radius routing", and PR 1148, which changed one lgwks_ast test
//! and ran all 19 lgwks_runtime rows. Requirement proved (INV-CI-ROUTE-1, ADR
//! 0086): a change no lgwks_runtime suite builds from routes the bot rows off; a
//! file lgwks_runtime includes, its dependencies' code and every unknown path
//! route them on; the route table is the crate graph `cargo metadata` reads;
//! and the listings key moves exactly when a bot input moves.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use lgwks_std::json::{self, Value};

type TestResult = Result<(), Box<dyn Error>>;

/// A workspace member: its directory and its workspace dependencies.
struct Member {
    dir: String,
    deps: Vec<Dep>,
}

/// One workspace dependency, and whether only tests build it.
struct Dep {
    name: String,
    dev: bool,
}

/// What the step wrote to `GITHUB_OUTPUT`, by name.
pub(crate) type Outputs = BTreeMap<String, String>;

/// The repository root.
fn repo() -> Result<PathBuf, Box<dyn Error>> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?)
}

/// The body of step `name`'s `run: |` block, its indent removed.
fn step_body(name: &str) -> Result<String, Box<dyn Error>> {
    let text = fs::read_to_string(repo()?.join(".github/workflows/ci.yml"))?;
    let wanted = format!("- name: {name}");
    let mut lines = text
        .lines()
        .skip_while(|line| line.trim() != wanted)
        .skip_while(|line| line.trim() != "run: |")
        .skip(1);
    let first = lines.next().ok_or("the step has no run body")?;
    let pad = " ".repeat(first.len().saturating_sub(first.trim_start().len()));
    let mut body = vec![first.trim_start()];
    for line in lines {
        match line.strip_prefix(&pad) {
            Some(rest) => body.push(rest),
            None if line.trim().is_empty() => body.push(""),
            None => break,
        }
    }
    Ok(body.join("\n"))
}

/// A scratch git index holding files, with no commit, so no hook runs.
pub(crate) struct Fixture {
    root: PathBuf,
}

impl Fixture {
    pub(crate) fn new(case: &str, files: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-changes-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(&root)?;
        let fixture = Self { root };
        fixture.git(&["init", "--quiet"])?;
        fixture.write(files)?;
        Ok(fixture)
    }

    /// Removes the fixture; a failed test leaves it for the next run's `new`.
    pub(crate) fn finish(self) -> TestResult {
        fs::remove_dir_all(&self.root)?;
        Ok(())
    }

    /// Runs git in the fixture, with no system config and no maintenance.
    fn git(&self, args: &[&str]) -> TestResult {
        let ran = Command::new("git")
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/local/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .output()?;
        assert!(
            ran.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
        Ok(())
    }

    /// Writes `files` and stages them.
    fn write(&self, files: &[(&str, &str)]) -> TestResult {
        for &(path, text) in files {
            let full = self.root.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(full, text)?;
        }
        self.git(&["add", "--all"])
    }

    /// Runs the step with a `gh` that prints `listing` and exits `exit`, and
    /// returns the step's exit code and each output it wrote.
    pub(crate) fn classify(
        &self,
        listing: &str,
        exit: i32,
    ) -> Result<(Option<i32>, Outputs), Box<dyn Error>> {
        let bin = self.root.join(".bin");
        fs::create_dir_all(&bin)?;
        let gh = bin.join("gh");
        fs::write(
            &gh,
            format!("#!/bin/sh\nprintf '%s' '{listing}'\nexit {exit}\n"),
        )?;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
        // The step runs on an Ubuntu runner, which has GNU `sha256sum`. macOS
        // ships only `shasum`, whose `-a 256` prints the same `<hash>  -` line,
        // so the Mac's gate copy gets that one shim and Linux keeps the real tool.
        let host_has_it = ["/usr/bin/sha256sum", "/bin/sha256sum"]
            .iter()
            .any(|path| Path::new(path).exists());
        if !host_has_it {
            let shim = bin.join("sha256sum");
            fs::write(&shim, "#!/bin/sh\nexec /usr/bin/shasum -a 256 \"$@\"\n")?;
            fs::set_permissions(&shim, fs::Permissions::from_mode(0o755))?;
        }
        let output = bin.join("output");
        fs::write(&output, "")?;
        let status = Command::new("/bin/bash")
            .arg("-c")
            .arg(step_body("Classify the change")?)
            .current_dir(&self.root)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/local/bin", bin.display()),
            )
            .env("PR", "1142")
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("GITHUB_OUTPUT", &output)
            .status()?;
        let written = fs::read_to_string(&output)?
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        fs::remove_dir_all(&bin)?;
        Ok((status.code(), written))
    }

    /// The step's listings key for the fixture's index.
    fn key(&self) -> Result<String, Box<dyn Error>> {
        let (_, written) = self.classify("", 0)?;
        written.get("key").cloned().ok_or_else(|| "no key".into())
    }
}

#[test]
fn a_failed_listing_is_code_and_a_docs_listing_is_not() -> TestResult {
    let fixture = Fixture::new("classify", &[("Cargo.toml", "[workspace]\n")])?;
    let cases = [
        ("server-error", "", 1, "true", "true"),
        (
            "docs-only",
            "docs/guide.md\nllms.txt\nGOVERNANCE.md",
            0,
            "false",
            "false",
        ),
        (
            "rust",
            "docs/guide.md\ncrates/lgwks-deps/src/lib.rs",
            0,
            "true",
            "true",
        ),
        ("generated", "docs/catalog.md", 0, "true", "true"),
        ("empty", "", 0, "true", "true"),
        (
            "lower-tests",
            "crates/lgwks-ast/tests/it/sim_scan_examples.rs\ncrates/lgwks-deps/examples/a.rs",
            0,
            "true",
            "false",
        ),
        ("drishti", "crates/drishti/src/main.rs", 0, "true", "false"),
        (
            "support",
            "crates/lgwks-std/tests/support/prop.rs",
            0,
            "true",
            "true",
        ),
        (
            "churn-slot",
            "crates/lgwks-deps/src/bin/churn_slot/main.rs",
            0,
            "true",
            "true",
        ),
        ("workflow", ".github/workflows/ci.yml", 0, "true", "true"),
    ];
    for (case, listing, exit, code, bot) in cases {
        let (status, written) = fixture.classify(listing, exit)?;
        assert_eq!(status, Some(0), "{case}: the step must not fail the run");
        assert_eq!(
            written.get("code").map(String::as_str),
            Some(code),
            "{case}"
        );
        assert_eq!(written.get("bot").map(String::as_str), Some(bot), "{case}");
    }
    fixture.finish()
}

/// Source: ADR 0127, PR runs 2026-12-12 to 2026-12-15: 14 Linux rows failed no pull request in
/// 71 runs and cost about 45 runner-minutes of each one. Requirement proved: `own` names each
/// crate a changed path lies in, once, `lgwks_runtime`'s among them for every path its suite reads
/// (another crate's source or test support, `contract/`, a bench); each workspace build input and
/// a failed listing is ` all `, so every QUEUE row runs; a reader page names no crate.
#[test]
fn a_queue_row_runs_on_a_pull_request_that_touches_its_crate() -> TestResult {
    let fixture = Fixture::new("own", &[("Cargo.toml", "[workspace]\n")])?;
    let cases = [
        ("failed-listing", "", 1, " all "),
        ("empty", "", 0, " all "),
        (
            "two-crates",
            "crates/lgwks-runtime/src/lib.rs\ncrates/lgwks-std/src/a.rs\ncrates/lgwks-runtime/tests/it/b.rs",
            0,
            " lgwks-runtime lgwks-std ",
        ),
        (
            "std-source",
            "crates/lgwks-std/src/a.rs",
            0,
            " lgwks-std lgwks-runtime ",
        ),
        (
            "std-test-support",
            "crates/lgwks-std/tests/support/prop.rs",
            0,
            " lgwks-std lgwks-runtime ",
        ),
        ("std-test", "crates/lgwks-std/tests/fs.rs", 0, " lgwks-std "),
        (
            "auth-test",
            "crates/lgwks-auth/tests/kem.rs",
            0,
            " lgwks-auth ",
        ),
        (
            "lock",
            "crates/lgwks-auth/src/a.rs\nCargo.lock",
            0,
            " lgwks-auth all lgwks-runtime ",
        ),
        (
            "contract",
            "contract/PUBLIC_SURFACE.toml",
            0,
            " lgwks-runtime ",
        ),
        ("bench", "bench/async/main.rs", 0, " lgwks-runtime "),
        ("reader-page", "docs/guide.md", 0, " "),
    ];
    for (case, listing, exit, own) in cases {
        let (status, written) = fixture.classify(listing, exit)?;
        assert_eq!(status, Some(0), "{case}: the step must not fail the run");
        assert_eq!(written.get("own").map(String::as_str), Some(own), "{case}");
    }
    // Each workspace build input, listed here and not drawn from the step's patterns.
    for input in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        ".config/nextest.toml",
        ".github/workflows/ci.yml",
        ".github/actions/hosted-rust/action.yml",
        "scripts/gate-lanes.toml",
    ] {
        let (_, written) = fixture.classify(input, 0)?;
        let own = written.get("own").ok_or("the step wrote no `own`")?;
        assert!(own.contains(" all "), "{input} is a build input: {own:?}");
    }
    // A crate with no route of its own is still named, so its job can select on it.
    let (_, written) = fixture.classify("crates/lgwks-gpu/src/window.rs", 0)?;
    let own = written.get("own").ok_or("the step wrote no `own`")?;
    assert!(own.contains(" lgwks-gpu "), "lgwks-gpu: {own:?}");
    fixture.finish()
}

/// Source: ci run 48202729372 (main, 2026-12-08). `docs` was QUEUE_ONLY, so no pull request ran
/// the three `Docs and release gates` rows, and a dangling intra-doc link in `lgwks_std::hash`
/// merged and turned main red on 11 pushes. Requirement proved: a pull request runs the rows when
/// a changed path can change rustdoc's output (a crate's `src/`, manifest or README, the
/// workspace manifest and lock, the lane script and the workflow) or the listing failed, and
/// skips them for a change that only reaches tests, examples, benches or reader pages.
#[test]
fn a_rustdoc_input_runs_the_docs_rows_on_a_pull_request() -> TestResult {
    let fixture = Fixture::new("docs-route", &[("Cargo.toml", "[workspace]\n")])?;
    let cases = [
        ("failed-listing", "", 1, "true"),
        ("empty", "", 0, "true"),
        ("source", "crates/lgwks-std/src/hash.rs", 0, "true"),
        (
            "nested-source",
            "crates/lgwks-runtime/src/rt/pool.rs",
            0,
            "true",
        ),
        ("manifest", "crates/lgwks-deps/Cargo.toml", 0, "true"),
        ("readme", "crates/lgwks-std/README.md", 0, "true"),
        ("workspace-manifest", "Cargo.toml", 0, "true"),
        ("lock", "Cargo.lock", 0, "true"),
        ("lane-script", "scripts/doc-lanes.sh", 0, "true"),
        ("workflow", ".github/workflows/ci.yml", 0, "true"),
        ("toolchain", "rust-toolchain.toml", 0, "true"),
        ("cargo-config", ".cargo/config.toml", 0, "true"),
        ("skill", "skills/lgwks-std-first/SKILL.md", 0, "true"),
        ("vision", "crates/lgwks-std/VISION.md", 0, "true"),
        (
            "composite-action",
            ".github/actions/hosted-rust/action.yml",
            0,
            "true",
        ),
        (
            "mixed",
            "docs/guide.md\ncrates/lgwks-ast/tests/it/a.rs\ncrates/lgwks-ast/src/lib.rs",
            0,
            "true",
        ),
        ("page", "docs/guide.md\nllms.txt\nGOVERNANCE.md", 0, "false"),
        (
            "tests",
            "crates/lgwks-ast/tests/it/sim_scan_examples.rs\ncrates/lgwks-deps/benches/a.rs",
            0,
            "false",
        ),
        ("examples", "crates/lgwks-deps/examples/a.rs", 0, "false"),
        ("crate-test", "crates/lgwks-std/tests/x.rs", 0, "false"),
        ("other-workflow", ".github/workflows/larry.yml", 0, "false"),
    ];
    for (case, listing, exit, docs) in cases {
        let (status, written) = fixture.classify(listing, exit)?;
        assert_eq!(status, Some(0), "{case}: the step must not fail the run");
        assert_eq!(
            written.get("docs").map(String::as_str),
            Some(docs),
            "{case}"
        );
    }
    fixture.finish()
}

/// Every file a crate's own docs include is a rustdoc input too, so a change to it runs the rows.
#[test]
fn every_file_a_crate_doc_includes_runs_the_docs_rows() -> TestResult {
    let root = repo()?;
    let mut files = Vec::new();
    for entry in fs::read_dir(root.join("crates"))? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            sources(&src, &mut files)?;
        }
    }
    let mut targets = BTreeSet::new();
    for file in &files {
        let text = fs::read_to_string(file)?;
        let dir = file.parent().ok_or("no dir")?;
        for line in text.lines() {
            let line = line.trim_start();
            if !(line.starts_with("#![doc") || line.starts_with("#[doc")) {
                continue;
            }
            for path in included(line) {
                let target = normal(&dir.join(path));
                targets.insert(target.strip_prefix(&root)?.to_string_lossy().into_owned());
            }
        }
    }
    let fixture = Fixture::new("docs-includes", &[("Cargo.toml", "[workspace]\n")])?;
    let mut missed = Vec::new();
    for path in &targets {
        let (_, written) = fixture.classify(path, 0)?;
        if written.get("docs").map(String::as_str) != Some("true") {
            missed.push(path.clone());
        }
    }
    assert_eq!(
        missed,
        Vec::<String>::new(),
        "a change to a file a crate's docs include must run the docs rows"
    );
    fixture.finish()
}

#[test]
fn the_listings_key_moves_only_with_a_bot_input() -> TestResult {
    let base = [
        ("crates/lgwks-runtime/src/lib.rs", "pub fn bot() {}\n"),
        ("crates/lgwks-deps/tests/it/main.rs", "mod a;\n"),
        (
            "crates/lgwks-deps/tests/support/fixture.rs",
            "pub fn f() {}\n",
        ),
        ("crates/drishti/src/main.rs", "fn main() {}\n"),
        ("docs/guide.md", "# Guide\n"),
        ("Cargo.lock", "version = 4\n"),
    ];
    let fixture = Fixture::new("key", &base)?;
    let first = fixture.key()?;
    let digest = first.strip_prefix("bot-listings-").ok_or("no key prefix")?;
    assert_eq!(digest.len(), 64, "{first} is one SHA-256");
    fixture.write(&[
        ("crates/lgwks-deps/tests/it/main.rs", "mod b;\n"),
        ("crates/drishti/src/main.rs", "fn main() { drishti() }\n"),
        ("docs/guide.md", "# Guide, changed\n"),
    ])?;
    assert_eq!(
        fixture.key()?,
        first,
        "tests, drishti and pages leave the key"
    );
    for (path, text) in [
        (
            "crates/lgwks-deps/tests/support/fixture.rs",
            "pub fn g() {}\n",
        ),
        ("crates/lgwks-runtime/src/lib.rs", "pub fn bot2() {}\n"),
        ("Cargo.lock", "version = 5\n"),
    ] {
        let before = fixture.key()?;
        fixture.write(&[(path, text)])?;
        assert_ne!(fixture.key()?, before, "{path} moves the key");
    }
    fixture.finish()
}

/// The text field `key` of `value`.
fn text<'value>(value: &'value Value, key: &str) -> Result<&'value str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("no `{key}` in {value}").into())
}

/// The array field `key` of `value`.
fn array<'value>(value: &'value Value, key: &str) -> Result<&'value [Value], Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("no `{key}` array").into())
}

/// Each workspace member by package name, from `cargo metadata`.
fn members() -> Result<BTreeMap<String, Member>, Box<dyn Error>> {
    let root = repo()?;
    let ran = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()?;
    assert!(
        ran.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let payload: Value = json::from_str(&String::from_utf8(ran.stdout)?)?;
    let mut found = BTreeMap::new();
    for package in array(&payload, "packages")? {
        let manifest = Path::new(text(package, "manifest_path")?);
        let dir = manifest
            .parent()
            .ok_or("no dir")?
            .strip_prefix(&root)?
            .to_string_lossy()
            .into_owned();
        let mut deps = Vec::new();
        for dep in array(package, "dependencies")? {
            if dep.get("path").is_none_or(Value::is_null) {
                continue;
            }
            // `kind` is null for a normal dependency, else "dev" or "build".
            let kind = dep.get("kind");
            let named = kind.and_then(Value::as_str);
            assert!(
                named.is_some() || kind.is_none_or(Value::is_null),
                "a dependency kind in {dep}"
            );
            let dev = named == Some("dev");
            deps.push(Dep {
                name: text(dep, "name")?.to_owned(),
                dev,
            });
        }
        found.insert(text(package, "name")?.to_owned(), Member { dir, deps });
    }
    Ok(found)
}

#[test]
fn the_route_table_is_the_crate_graph() -> TestResult {
    let members = members()?;
    let bot = members.get("lgwks_runtime").ok_or("no lgwks_runtime")?;
    // lgwks_runtime's tests build every kind of its dependency, and each of those
    // builds its own normal and build dependencies.
    let mut closure: BTreeSet<String> = bot.deps.iter().map(|dep| dep.name.clone()).collect();
    let mut queue: Vec<String> = closure.iter().cloned().collect();
    while let Some(name) = queue.pop() {
        let Some(member) = members.get(&name) else {
            continue;
        };
        for dep in &member.deps {
            if !dep.dev && closure.insert(dep.name.clone()) {
                queue.push(dep.name.clone());
            }
        }
    }
    closure.remove("lgwks_runtime");
    let body = step_body("Classify the change")?;
    let mut expected = 0_usize;
    for (name, member) in &members {
        if name == "lgwks_runtime" {
            continue;
        }
        let dir = &member.dir;
        let line = if closure.contains(name) {
            format!("{dir}/tests/*|{dir}/examples/*|{dir}/benches/*) kind=other ;;")
        } else {
            format!("{dir}/*) kind=other ;;")
        };
        assert!(body.contains(&line), "{name}: the route needs `{line}`");
        expected = expected.saturating_add(1);
    }
    assert_eq!(
        body.matches("kind=other ;;").count(),
        expected,
        "every route to `other` is one workspace member's"
    );
    Ok(())
}

/// Every literal path a `#[path]` or `include*!` in `text` names.
fn included(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for marker in [
        "#[path = \"",
        "include_str!(\"",
        "include_bytes!(\"",
        "include!(\"",
    ] {
        for (start, _) in text.match_indices(marker) {
            let Some(rest) = text.get(start.saturating_add(marker.len())..) else {
                continue;
            };
            if let Some((path, _)) = rest.split_once('"') {
                found.push(path);
            }
        }
    }
    found
}

/// `path` with every `.` and `..` resolved, without touching the disk.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other @ Component::Prefix(_)
            | other @ Component::RootDir
            | other @ Component::Normal(_) => out.push(other),
        }
    }
    out
}

/// Every `.rs` file under `dir`.
fn sources(dir: &Path, found: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            sources(&path, found)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    Ok(())
}

#[test]
fn every_file_lgwks_runtime_includes_routes_the_bot_rows_on() -> TestResult {
    let root = repo()?;
    let bot = root.join("crates/lgwks-runtime");
    let mut files = Vec::new();
    sources(&bot, &mut files)?;
    let mut outside = BTreeSet::new();
    for file in &files {
        let text = fs::read_to_string(file)?;
        let dir = file.parent().ok_or("no dir")?;
        for path in included(&text) {
            let target = normal(&dir.join(path));
            if !target.starts_with(&bot) {
                let relative = target.strip_prefix(&root)?;
                outside.insert(relative.to_string_lossy().into_owned());
            }
        }
    }
    assert!(
        outside.contains("crates/lgwks-std/tests/support/prop.rs"),
        "the scan finds the lgwks_std fixture lgwks_runtime includes: {outside:?}"
    );
    // The nextest setup script builds churn-slot for every lgwks_runtime test.
    outside.insert("crates/lgwks-deps/src/bin/churn_slot.rs".to_owned());
    let fixture = Fixture::new("includes", &[("Cargo.toml", "[workspace]\n")])?;
    for path in &outside {
        let (_, written) = fixture.classify(path, 0)?;
        assert_eq!(
            written.get("bot").map(String::as_str),
            Some("true"),
            "lgwks_runtime includes {path}, so a change to it runs the bot rows"
        );
        let own = written.get("own").ok_or("the step wrote no `own`")?;
        assert!(
            own.contains(" lgwks-runtime "),
            "lgwks_runtime includes {path}, so a change to it runs its `queue` rows: {own:?}"
        );
    }
    fixture.finish()
}

/// Source: PR 1146, run 45426215266. The bench workspace is its own Cargo
/// root, and rust-cache saved only the root `target`, so every run compiled
/// it cold twice: 64 s for the tests and 127 s for the LTO release build on
/// run 45419917546. On a slower runner it was still compiling at the 5
/// minute cap. Requirement proved: a job that builds a nested workspace
/// passes that workspace to the cache, and the action hands it to
/// rust-cache.
#[test]
fn a_nested_workspace_job_caches_its_own_target() -> TestResult {
    let repo = repo()?;
    let action = fs::read_to_string(repo.join(".github/actions/hosted-rust/action.yml"))?;
    assert!(
        action.contains("workspaces: ${{ inputs.workspace }} -> target"),
        "hosted-rust hands its workspace to rust-cache"
    );
    let workflow = fs::read_to_string(repo.join(".github/workflows/ci.yml"))?;
    let mut nested = Vec::new();
    for (id, body) in crate::ci_compile_cache::jobs(&workflow) {
        let pieces: Vec<&str> = body.split("--manifest-path ").collect();
        for pair in pieces.windows(2) {
            let &[before, after] = pair else { continue };
            let Some(dir) = after
                .split_whitespace()
                .next()
                .and_then(|path| path.strip_suffix("/Cargo.toml"))
            else {
                continue;
            };
            let manifest = fs::read_to_string(repo.join(dir).join("Cargo.toml"))?;
            if !manifest.lines().any(|line| line == "[workspace]") {
                continue;
            }
            // The command the flag belongs to: from its `cargo` to the next `&&` or step.
            let Some((_, head)) = before.rsplit_once("cargo ") else {
                continue;
            };
            let tail = match after.split(" && ").next() {
                Some(command) => match command.split("\n      - ").next() {
                    Some(step) => step,
                    None => command,
                },
                None => after,
            };
            if head.starts_with("fmt")
                || head.contains("--target-dir")
                || tail.contains("--target-dir")
            {
                continue;
            }
            nested.push(id);
            assert!(
                body.contains(&format!("workspace: {dir}\n")),
                "job {id} builds {dir} but caches only the root target"
            );
        }
    }
    assert!(
        nested.contains(&"timing_async"),
        "the bench job builds a nested workspace: {nested:?}"
    );
    Ok(())
}
