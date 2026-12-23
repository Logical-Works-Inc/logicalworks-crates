//! `check-target-matrix`, the shipped binary, run against a `rustc`, `rustup` and `cargo`
//! that only record what they are asked.
//!
//! Source: queue run 51161778286. Each of six rows named one target and checked the host
//! after it, 94 s a row, so the budget cut the matrix to two rows that name their targets
//! and nothing else. Requirement proved: a run checks the targets it names, each once, and
//! with none named every declared target and the host once; a word that is no target is
//! refused before any tool starts; a target that cannot be installed does not hide the next;
//! a failing check fails the run and a missing C toolchain does not; and `--list` says why
//! it cannot list.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::replay::Failure;

/// The shell every fake starts with: one tab-separated line per call, in `CALLS`.
const LOG: &str = "printf '%s' \"${0##*/}\" >> \"${CALLS}\"\nfor word in \"$@\"; do printf '\\t%s' \"${word}\" >> \"${CALLS}\"; done\nprintf '\\n' >> \"${CALLS}\"\n";

/// `rustc -vV`, naming `FAKE_HOST`, or no host line when `FAKE_NO_HOST` is set.
const RUSTC: &str = "if [ -n \"${FAKE_NO_HOST:-}\" ]; then echo 'rustc 1.0.0'; exit 0; fi\nprintf 'rustc 1.0.0\\nbinary: rustc\\nhost: %s\\nrelease: 1.0.0\\n' \"${FAKE_HOST}\"\n";

/// `rustup target list --installed` names `FAKE_INSTALLED`; `target add` fails for `FAKE_ADD_FAIL`.
const RUSTUP: &str = r#"case "$1 $2" in
  "target list") for t in ${FAKE_INSTALLED:-}; do echo "$t"; done; exit 0 ;;
  "target add")
    for t in ${FAKE_ADD_FAIL:-}; do
      if [ "$t" = "$3" ]; then echo "error: component 'rust-std' for target '$3' is unavailable" >&2; exit 1; fi
    done
    exit 0 ;;
esac
exit 9
"#;

/// `cargo check`: a missing C compiler for the default sets of `FAKE_CC` targets, and a
/// compile error in the gate crate for `FAKE_BREAK` targets.
const CARGO: &str = r#"target=""; crate=""; slim=""; prev=""
for word in "$@"; do
  case "${prev}" in --target) target="${word}" ;; -p) crate="${word}" ;; esac
  if [ "${word}" = "--no-default-features" ]; then slim=1; fi
  prev="${word}"
done
for t in ${FAKE_CC:-}; do
  if [ "$t" = "${target}" ] && [ -z "${slim}" ] && { [ "${crate}" = lgwks_ast ] || [ "${crate}" = lgwks_std ]; }; then
    echo "error: failed to run custom build command" >&2
    echo "error occurred in cc-rs: failed to find tool \"cc\": No such file or directory" >&2
    echo "process did not execute successfully" >&2
    exit 101
  fi
done
for t in ${FAKE_BREAK:-}; do
  if [ "$t" = "${target}" ] && [ "${crate}" = lgwks_deps ]; then
    printf 'error[E0432]: unresolved import\n --> src/lib.rs:1:5\n' >&2
    exit 101
  fi
done
exit 0
"#;

/// What one run of the binary did.
struct Ran {
    /// The exit code.
    code: Option<i32>,
    /// Standard output.
    stdout: String,
    /// Standard error.
    stderr: String,
    /// Each call a fake got: the tool, then its arguments.
    calls: Vec<Vec<String>>,
}

impl Ran {
    /// The targets cargo was asked to check, in order, with repeats.
    fn cargo_targets(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter(|call| call.first().is_some_and(|tool| tool == "cargo"))
            .filter_map(|call| {
                let at = call.iter().position(|word| word == "--target")?;
                call.get(at.saturating_add(1)).cloned()
            })
            .collect()
    }

    /// How many times each target was checked.
    fn checks_per_target(&self) -> BTreeMap<String, usize> {
        let mut counted = BTreeMap::new();
        for target in self.cargo_targets() {
            let slot = counted.entry(target).or_insert(0_usize);
            *slot = slot.saturating_add(1);
        }
        counted
    }

    /// The calls to `tool`.
    fn to(&self, tool: &str) -> Vec<&Vec<String>> {
        self.calls
            .iter()
            .filter(|call| call.first().is_some_and(|name| name == tool))
            .collect()
    }
}

/// A scratch root whose `bin/` holds the three fakes.
struct World {
    /// The root.
    root: PathBuf,
}

impl World {
    /// A fresh world named for the case.
    fn new(case: &str) -> Result<Self, Failure> {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ctm-run-{case}"));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(root.join("bin"))?;
        fs::create_dir_all(root.join("empty"))?;
        let world = Self { root };
        for (name, body) in [("rustc", RUSTC), ("rustup", RUSTUP), ("cargo", CARGO)] {
            let path = world.root.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\n{LOG}{body}"))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(world)
    }

    /// Runs the binary with `args`; the fakes answer from `env`, and `PATH` is theirs unless `env` says otherwise.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Ran, Failure> {
        let calls = self.root.join("calls.log");
        fs::write(&calls, "")?;
        let output = Command::new(env!("CARGO_BIN_EXE_check-target-matrix"))
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", self.root.join("bin"))
            .env("CALLS", &calls)
            .env("FAKE_HOST", "aarch64-unknown-linux-gnu")
            .envs(env.iter().copied())
            .output()?;
        let logged = fs::read_to_string(&calls)?;
        Ok(Ran {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout)?,
            stderr: String::from_utf8(output.stderr)?,
            calls: logged
                .lines()
                .map(|line| line.split('\t').map(str::to_owned).collect())
                .collect(),
        })
    }

    /// The path of an empty directory, for a `PATH` that holds no tool.
    fn nothing(&self) -> String {
        self.root.join("empty").display().to_string()
    }

    /// Removes the root.
    fn finish(self) -> Result<(), Failure> {
        fs::remove_dir_all(&self.root)?;
        Ok(())
    }
}

/// The six targets the estate declares, as the binary lists them with a host of its own.
const HOST: &str = "x86_64-unknown-testhost";

/// The checks each target gets.
const CHECKS_PER_TARGET: usize = 6;

/// Story: a row names `wasm32-wasip1` twice, an Android target and nothing else, on a runner
/// whose host is a different triple. Only the named targets run, each once, in the order named,
/// six checks each; the host is not checked; the installed one is not installed again; and the
/// run says how many targets it has.
#[test]
fn sim_a_row_checks_the_targets_it_names_once_each_and_not_the_host() -> Result<(), Failure> {
    let world = World::new("named")?;
    let ran = world.run(
        &["wasm32-wasip1", "aarch64-linux-android", "wasm32-wasip1"],
        &[("FAKE_HOST", HOST), ("FAKE_INSTALLED", "wasm32-wasip1")],
    )?;
    assert_eq!(ran.code, Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.stdout.lines().next(),
        Some("cross-target matrix: host x86_64-unknown-testhost, 2 target(s)")
    );
    assert!(ran.stdout.contains("=== wasm32-wasip1"), "{}", ran.stdout);
    assert!(
        ran.stdout.contains("=== aarch64-linux-android"),
        "{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains(&format!("=== {HOST}")),
        "the host is not a target of this row: {}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("added aarch64-linux-android"),
        "{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("added wasm32-wasip1"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.trim_end().ends_with("target matrix passed"),
        "{}",
        ran.stdout
    );
    let expected: BTreeMap<String, usize> = [
        ("wasm32-wasip1".to_owned(), CHECKS_PER_TARGET),
        ("aarch64-linux-android".to_owned(), CHECKS_PER_TARGET),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        ran.checks_per_target(),
        expected,
        "what cargo was asked to check"
    );
    assert_eq!(
        ran.cargo_targets().first().map(String::as_str),
        Some("wasm32-wasip1"),
        "the named order holds"
    );
    let added: Vec<&str> = ran
        .to("rustup")
        .iter()
        .filter(|call| {
            call.get(1).is_some_and(|word| word == "target")
                && call.get(2).is_some_and(|word| word == "add")
        })
        .filter_map(|call| call.get(3).map(String::as_str))
        .collect();
    assert_eq!(
        added,
        ["aarch64-linux-android"],
        "only the missing target is installed"
    );
    assert_eq!(ran.to("rustc").len(), 1, "one ask for the host");
    world.finish()
}

/// Story: a row names no target. Every declared target runs and the host with them: last when
/// the runner's host is none of them, and not twice when it is one of them.
#[test]
fn sim_a_run_that_names_nothing_checks_each_declared_target_and_the_host_once()
-> Result<(), Failure> {
    let world = World::new("bare")?;
    let apart = world.run(&[], &[("FAKE_HOST", HOST)])?;
    assert_eq!(apart.code, Some(0), "{}\n{}", apart.stdout, apart.stderr);
    assert_eq!(
        apart.stdout.lines().next(),
        Some("cross-target matrix: host x86_64-unknown-testhost, 7 target(s)")
    );
    assert_eq!(
        apart.checks_per_target().len(),
        7,
        "{:?}",
        apart.checks_per_target()
    );
    assert_eq!(
        apart.cargo_targets().last().map(String::as_str),
        Some(HOST),
        "the host runs last"
    );
    assert!(
        apart
            .checks_per_target()
            .values()
            .all(|count| *count == CHECKS_PER_TARGET),
        "{:?}",
        apart.checks_per_target()
    );
    let own = world.run(&[], &[("FAKE_HOST", "aarch64-unknown-linux-gnu")])?;
    assert_eq!(
        own.stdout.lines().next(),
        Some("cross-target matrix: host aarch64-unknown-linux-gnu, 6 target(s)")
    );
    assert_eq!(
        own.checks_per_target().get("aarch64-unknown-linux-gnu"),
        Some(&CHECKS_PER_TARGET),
        "a host that is a declared target is checked once"
    );
    world.finish()
}

/// Story: a target the runner cannot install, a compile error in the gate crate, and a target
/// with no C compiler, in one run. The dead target is named and the next is still checked; the
/// compile error fails the run with its location; the missing C compiler is exempt, the second
/// default set is not attempted, and neither fails the run.
#[test]
fn sim_one_dead_target_does_not_hide_the_next_and_a_missing_cc_does_not_fail_the_run()
-> Result<(), Failure> {
    let world = World::new("faults")?;
    let dead = world.run(
        &["aarch64-linux-android", "wasm32-wasip1"],
        &[("FAKE_ADD_FAIL", "aarch64-linux-android")],
    )?;
    assert_eq!(dead.code, Some(1), "{}\n{}", dead.stdout, dead.stderr);
    assert!(
        dead.stdout.contains(
            "FAIL  aarch64-linux-android: rustup could not install aarch64-linux-android"
        ),
        "{}",
        dead.stdout
    );
    assert!(
        dead.stdout
            .contains("target matrix failed: 1 required or unexpected failure(s)"),
        "{}",
        dead.stdout
    );
    let expected: BTreeMap<String, usize> = [("wasm32-wasip1".to_owned(), CHECKS_PER_TARGET)]
        .into_iter()
        .collect();
    assert_eq!(
        dead.checks_per_target(),
        expected,
        "the dead target ran no check, the next ran all"
    );
    let broken = world.run(&["wasm32-wasip1"], &[("FAKE_BREAK", "wasm32-wasip1")])?;
    assert_eq!(broken.code, Some(1), "{}", broken.stdout);
    assert!(
        broken.stdout.contains("error[E0432]: unresolved import"),
        "{}",
        broken.stdout
    );
    assert!(
        broken.stdout.contains("--> src/lib.rs:1:5"),
        "{}",
        broken.stdout
    );
    let no_cc = world.run(
        &["aarch64-linux-android"],
        &[("FAKE_CC", "aarch64-linux-android")],
    )?;
    assert_eq!(no_cc.code, Some(0), "{}\n{}", no_cc.stdout, no_cc.stderr);
    assert!(
        no_cc
            .stdout
            .contains("2 check(s) exempt for a missing C toolchain"),
        "{}",
        no_cc.stdout
    );
    assert!(
        no_cc
            .stdout
            .contains("not attempted: this target has no C toolchain"),
        "{}",
        no_cc.stdout
    );
    assert_eq!(
        no_cc.checks_per_target().get("aarch64-linux-android"),
        Some(&5),
        "the second default set is not run once the first named the missing compiler"
    );
    world.finish()
}

/// Story: an agent invents a flag, a quoted `${MATRIX_TARGETS}` arrives as one word that holds
/// two triples, a paste leaves a blank or a tab, `--list` is typed twice or after a target. Each
/// is refused with the usage line and exit 2 before any tool starts, and nothing reaches stdout.
#[test]
fn sim_a_word_that_is_no_target_is_refused_before_any_tool_starts() -> Result<(), Failure> {
    let world = World::new("refused")?;
    let cases: [&[&str]; 14] = [
        &["--help"],
        &["-j4"],
        &["wasm32-wasip1", "--dry-run"],
        &["--list", "-h"],
        &[""],
        &["wasm32-wasip1", ""],
        &[" "],
        &["wasm32-wasip1 x86_64-unknown-freebsd"],
        &[" -j4"],
        &["wasm32-wasip1\tx86_64-unknown-freebsd"],
        &["--list", "--list"],
        &["wasm32-wasip1", "--list"],
        &["--list", "wasm32-wasip1", "", "aarch64-linux-android"],
        &["wasm32-wasip1\n"],
    ];
    let mut wrong: Vec<String> = Vec::new();
    for words in cases {
        let ran = world.run(words, &[])?;
        let refused = ran.code == Some(2)
            && ran.stderr.contains("usage: check-target-matrix")
            && ran.stdout.is_empty()
            && ran.calls.is_empty();
        if !refused {
            wrong.push(format!(
                "{words:?}: exit {:?}, stdout {:?}, stderr {:?}, tools {:?}",
                ran.code,
                ran.stdout.lines().next(),
                ran.stderr.lines().next(),
                ran.calls.first()
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "words that were not refused with the usage line before a tool started:\n{}",
        wrong.join("\n")
    );
    world.finish()
}

/// Story: `--list` on a box with no `rustc` on its path, or whose `rustc` prints no host. It must
/// not exit with a bare 2 and nothing said: the exit is 0 or the reason is on stderr. Named
/// targets list with no tool at all, a repeat lists once, and a bare list names the host once.
#[test]
fn sim_list_says_why_it_cannot_list_and_asks_for_the_host_only_when_it_must() -> Result<(), Failure>
{
    let world = World::new("list")?;
    let nowhere = world.nothing();
    let named = world.run(
        &["--list", "wasm32-wasip1", "aarch64-linux-android"],
        &[("PATH", &nowhere)],
    )?;
    assert_eq!(named.code, Some(0), "{}", named.stderr);
    assert_eq!(
        named.stdout.lines().count(),
        CHECKS_PER_TARGET * 2,
        "{}",
        named.stdout
    );
    assert!(
        named.calls.is_empty(),
        "a named list starts no tool: {:?}",
        named.calls
    );
    let twice = world.run(
        &[
            "--list",
            "wasm32-wasip1",
            "aarch64-linux-android",
            "wasm32-wasip1",
        ],
        &[("PATH", &nowhere)],
    )?;
    assert_eq!(
        twice.stdout, named.stdout,
        "a target named twice is listed once"
    );
    let bare = world.run(&["--list"], &[("FAKE_HOST", HOST)])?;
    assert_eq!(bare.code, Some(0), "{}", bare.stderr);
    assert_eq!(
        bare.stdout.lines().count(),
        CHECKS_PER_TARGET * 7,
        "{}",
        bare.stdout
    );
    assert_eq!(
        bare.stdout.matches(&format!("--target {HOST} ")).count(),
        CHECKS_PER_TARGET,
        "the host is listed once"
    );
    assert!(
        bare.to("cargo").is_empty() && bare.to("rustup").is_empty(),
        "a list runs no check"
    );
    let lost = world.run(&["--list"], &[("PATH", &nowhere)])?;
    assert!(
        lost.code == Some(0) || !lost.stderr.trim().is_empty(),
        "a bare --list that cannot ask rustc exits {:?} and says nothing",
        lost.code
    );
    let blind = world.run(&["--list"], &[("FAKE_NO_HOST", "1")])?;
    assert!(
        blind.code == Some(0) || !blind.stderr.trim().is_empty(),
        "a --list whose rustc names no host exits {:?} and says nothing",
        blind.code
    );
    world.finish()
}
