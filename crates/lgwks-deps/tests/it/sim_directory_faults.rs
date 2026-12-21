//! Each lane and audit that lists a directory, over every fault a real checkout meets (#1270).
//!
//! The oracle is the operating system, not the gate: a gate must refuse, by the name of the
//! path, exactly what this process cannot look at, and must not certify the tree it skipped.
//! A run as root, which mode bits do not stop, expects a pass wherever a mode is the fault.
//! Every case leaves the tree as it found it.

use crate::directory_fixture::Fixture;
use crate::sim_literal_lexing::{run, snapshot};
use std::error::Error;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The error type for fixture setup and command runs.
type TestResult = Result<(), Box<dyn Error>>;

/// The lanes of the fixture, one `[[lane]]` each, every one a builtin.
const LANES: [&str; 4] = [
    "unwrap-scan",
    "suppressions",
    "invariants",
    "docsrs-metadata",
];

/// A command that reads the tree, and says what it saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// `check-std-first`.
    Audit,
    /// `ci-local --lane unwrap-scan`.
    Unwrap,
    /// `ci-local --lane suppressions`.
    Suppressions,
    /// `ci-local --lane invariants`.
    Invariants,
    /// `ci-local --lane docsrs-metadata`.
    Docs,
}

/// Every command the faults are run through.
const GATES: [Gate; 5] = [
    Gate::Audit,
    Gate::Unwrap,
    Gate::Suppressions,
    Gate::Invariants,
    Gate::Docs,
];

impl Gate {
    /// The lane `ci-local` is asked for, or none for the audit.
    fn lane(self) -> Option<&'static str> {
        match self {
            Self::Audit => None,
            Self::Unwrap => Some("unwrap-scan"),
            Self::Suppressions => Some("suppressions"),
            Self::Invariants => Some("invariants"),
            Self::Docs => Some("docsrs-metadata"),
        }
    }
}

/// What a gate must do about a fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// Pass, having read everything.
    Pass,
    /// Refuse, naming this path under the checkout.
    Refuse(&'static str),
    /// A fault whose reach into this gate the case does not claim to know.
    Unjudged,
}

/// A thing wrong with the checkout.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// Nothing: the control, which every gate must pass.
    Nothing,
    /// A regular file among the crates, as a file manager leaves behind.
    StrayFile,
    /// In a crate: a long page that is no register, and a folder named like a register part.
    NotARegister,
    /// There is no `crates` directory.
    CratesMissing,
    /// A regular file stands where `crates` should.
    CratesFile,
    /// `crates` lists, and nothing in it can be looked at (mode `r--`).
    CratesListOnly,
    /// A crate directory neither lists nor opens (mode `---`).
    CrateSealed,
    /// A crate's `src` neither lists nor opens.
    SrcSealed,
    /// A crate's `src` lists, and nothing in it can be looked at.
    SrcListOnly,
    /// A link under `crates` that points at itself.
    CratesLoop,
    /// A link under `crates` that points at nothing.
    CratesDangling,
    /// A register part of a crate that is a link to nothing.
    RegisterDangling,
}

/// Every fault, the control first.
const FAULTS: [Fault; 12] = [
    Fault::Nothing,
    Fault::StrayFile,
    Fault::NotARegister,
    Fault::CratesMissing,
    Fault::CratesFile,
    Fault::CratesListOnly,
    Fault::CrateSealed,
    Fault::SrcSealed,
    Fault::SrcListOnly,
    Fault::CratesLoop,
    Fault::CratesDangling,
    Fault::RegisterDangling,
];

impl Fault {
    /// What the operating system says, which a refusal must repeat.
    fn cause(self) -> &'static str {
        match self {
            Self::Nothing | Self::StrayFile | Self::NotARegister | Self::CratesDangling => "",
            Self::CratesMissing | Self::RegisterDangling => "No such file or directory",
            Self::CratesFile => "Not a directory",
            Self::CratesListOnly | Self::CrateSealed | Self::SrcSealed | Self::SrcListOnly => {
                "Permission denied"
            }
            Self::CratesLoop => "Too many levels of symbolic links",
        }
    }

    /// What `gate` must do, with every mode in force.
    fn outcome(self, gate: Gate) -> Outcome {
        match (self, gate) {
            (Self::Nothing | Self::StrayFile | Self::NotARegister | Self::CratesDangling, _) => {
                Outcome::Pass
            }
            (Self::CratesMissing | Self::CratesFile, _) => Outcome::Refuse("crates"),
            (Self::CratesListOnly, Gate::Audit) => Outcome::Refuse("crates/demo/src"),
            (Self::CratesListOnly, _) => Outcome::Refuse("crates/demo"),
            (Self::CrateSealed, Gate::Audit | Gate::Unwrap) => Outcome::Refuse("crates/demo/src"),
            (Self::CrateSealed, Gate::Suppressions | Gate::Invariants) => {
                Outcome::Refuse("crates/demo")
            }
            (Self::CrateSealed, Gate::Docs) => Outcome::Refuse("crates/demo/Cargo.toml"),
            (
                Self::SrcSealed,
                Gate::Audit | Gate::Unwrap | Gate::Suppressions | Gate::Invariants,
            ) => Outcome::Refuse("crates/demo/src"),
            (
                Self::SrcListOnly,
                Gate::Audit | Gate::Unwrap | Gate::Suppressions | Gate::Invariants,
            ) => Outcome::Refuse("crates/demo/src/lib.rs"),
            (Self::SrcSealed | Self::SrcListOnly, Gate::Docs) => Outcome::Pass,
            (Self::CratesLoop, Gate::Audit) => Outcome::Refuse("crates/spin/src"),
            (Self::CratesLoop, _) => Outcome::Refuse("crates/spin"),
            (Self::RegisterDangling, Gate::Invariants | Gate::Audit) => {
                Outcome::Refuse("crates/demo/INVARIANTS-2.md")
            }
            (Self::RegisterDangling, _) => Outcome::Pass,
        }
    }

    /// Changes the shape of the tree: what is there, and what it points at.
    fn shape(self, root: &Path) -> std::io::Result<()> {
        let crates = root.join("crates");
        match self {
            Self::CratesMissing => fs::remove_dir_all(&crates),
            Self::CratesFile => {
                fs::remove_dir_all(&crates)?;
                fs::write(&crates, "not a directory\n")
            }
            Self::StrayFile => fs::write(crates.join(".DS_Store"), "Bud1\n"),
            Self::NotARegister => {
                let notes = "a line of notes\n".repeat(200);
                fs::write(crates.join("demo/NOTES.md"), notes)?;
                fs::create_dir(crates.join("demo/INVARIANTS-3.md"))
            }
            Self::CratesLoop => symlink("spin", crates.join("spin")),
            Self::CratesDangling => symlink("nowhere", crates.join("ghost")),
            Self::RegisterDangling => symlink("nowhere", crates.join("demo/INVARIANTS-2.md")),
            Self::Nothing
            | Self::CratesListOnly
            | Self::CrateSealed
            | Self::SrcSealed
            | Self::SrcListOnly => Ok(()),
        }
    }

    /// Takes away what a mode can take away, and says whether this process feels it.
    fn restrict(self, root: &Path) -> Result<Restricted, Box<dyn Error>> {
        let mut restricted = Restricted {
            saved: Vec::new(),
            bites: true,
        };
        let crates = root.join("crates");
        match self {
            Self::CratesListOnly => {
                restricted.limit(&crates, 0o444)?;
                restricted.bites = fs::metadata(crates.join("demo")).is_err();
            }
            Self::CrateSealed => {
                restricted.limit(&crates.join("demo"), 0o000)?;
                restricted.bites = fs::read_dir(crates.join("demo")).is_err();
            }
            Self::SrcSealed => {
                restricted.limit(&crates.join("demo/src"), 0o000)?;
                restricted.bites = fs::read_dir(crates.join("demo/src")).is_err();
            }
            Self::SrcListOnly => {
                restricted.limit(&crates.join("demo/src"), 0o444)?;
                restricted.bites = fs::metadata(crates.join("demo/src/lib.rs")).is_err();
            }
            Self::Nothing
            | Self::StrayFile
            | Self::NotARegister
            | Self::CratesMissing
            | Self::CratesFile
            | Self::CratesLoop
            | Self::CratesDangling
            | Self::RegisterDangling => {}
        }
        Ok(restricted)
    }
}

/// The modes a case took away, given back when it is dropped, so the fixture can be removed.
struct Restricted {
    /// Each directory and the permissions it had.
    saved: Vec<(PathBuf, fs::Permissions)>,
    /// Whether this process is stopped by them at all.
    bites: bool,
}

impl Restricted {
    /// Sets `mode` on `path`, remembering what it had.
    fn limit(&mut self, path: &Path, mode: u32) -> std::io::Result<()> {
        let original = fs::metadata(path)?.permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        self.saved.push((path.to_path_buf(), original));
        Ok(())
    }
}

impl Drop for Restricted {
    /// Gives every mode back.
    fn drop(&mut self) {
        for (path, original) in self.saved.drain(..).rev() {
            if let Err(error) = fs::set_permissions(&path, original) {
                lgwks_std::trace::debug!(%error, path = ?path, "restoring a directory mode failed");
            }
        }
    }
}

/// A checkout every gate passes: one crate, `demo`, every register, and the workspace names the
/// crate as a member only when `listed`, so a gate that never reaches a manifest can be asked
/// about the directories alone.
fn workspace(root: &Path, listed: bool) -> std::io::Result<()> {
    fs::create_dir(root.join("scripts"))?;
    let mut lanes = String::new();
    for lane in LANES {
        let entry =
            format!("[[lane]]\nid = \"{lane}\"\nsurfaces = \"local\"\nbuiltin = \"{lane}\"\n\n");
        lanes.push_str(&entry);
    }
    fs::write(root.join("scripts/gate-lanes.toml"), lanes)?;
    let members = if listed { "\"crates/demo\"" } else { "" };
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nmembers = [{members}]\n"),
    )?;
    fs::create_dir_all(root.join("crates/demo/src"))?;
    fs::write(
        root.join("crates/demo/Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )?;
    fs::write(root.join("crates/demo/src/lib.rs"), "fn real_case() {}\n")?;
    fs::create_dir(root.join("contract"))?;
    fs::write(root.join("contract/APPROVED.toml"), "")?;
    fs::write(root.join("contract/INVARIANTS.toml"), "")?;
    fs::write(
        root.join("contract/PUBLIC_SURFACE.toml"),
        "[ceilings]\n\n[examples]\n",
    )?;
    fs::write(
        root.join("INVARIANTS.md"),
        "- **INV-DEMO-1** A rule. \u{b7} enforced by: `real_case`\n",
    )
}

/// Runs `gate` over `root`.
fn run_gate(gate: Gate, root: &Path) -> Result<Output, Box<dyn Error>> {
    match gate.lane() {
        Some(lane) => run(
            env!("CARGO_BIN_EXE_ci-local"),
            &[
                Path::new("--root"),
                root,
                Path::new("--lane"),
                Path::new(lane),
            ],
        ),
        None => run(env!("CARGO_BIN_EXE_check-std-first"), &[root]),
    }
}

/// Whether `shown` names `relative` under `root`, spelled as the gate was handed it or as it resolved it.
fn names(root: &Path, relative: &str, shown: &str) -> bool {
    let handed = root.join(relative).display().to_string();
    let resolved = match fs::canonicalize(root) {
        Ok(found) => found.join(relative).display().to_string(),
        Err(_) => handed.clone(),
    };
    shown.contains(&handed) || shown.contains(&resolved)
}

/// Holds one run to the outcome the operating system dictates.
fn judge(gate: Gate, root: &Path, fault: Fault, expected: Outcome, output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let shown = format!("{stdout}{stderr}");
    let story = format!("{gate:?} over {fault:?}:\n{shown}");
    let certified = match gate.lane() {
        Some(lane) => shown.contains(&format!("{lane}: pass")),
        None => stdout.contains("std-first holds"),
    };
    match expected {
        Outcome::Unjudged => {}
        Outcome::Pass => {
            assert_eq!(
                output.status.code(),
                Some(0),
                "a tree it could read passes; {story}"
            );
            assert!(certified, "and says it did; {story}");
        }
        Outcome::Refuse(relative) => {
            assert_eq!(
                output.status.code(),
                Some(1),
                "a tree it could not read is a refusal; {story}"
            );
            assert!(
                names(root, relative, &shown),
                "the refusal names {relative}; {story}"
            );
            assert!(
                shown.contains(fault.cause()),
                "and the operating system's reason; {story}"
            );
            assert!(!certified, "and certifies nothing; {story}");
            let wrong = if gate.lane().is_some() {
                "the lane could not run"
            } else {
                "finding(s)"
            };
            assert_eq!(
                shown.contains(wrong),
                gate.lane().is_some(),
                "a refusal to look is not a finding about what was seen; {story}"
            );
        }
    }
}

/// One fault, one gate, a fresh checkout named `prefix`.
fn case(fault: Fault, gate: Gate, prefix: &str) -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), prefix)?;
    let root = fixture.path();
    let listed = matches!(fault.outcome(Gate::Audit), Outcome::Pass);
    workspace(root, listed)?;
    fault.shape(root)?;
    let before = snapshot(root)?;
    let restricted = fault.restrict(root)?;
    let expected = match (restricted.bites, gate, listed) {
        (true, _, _) => fault.outcome(gate),
        (false, Gate::Audit, false) => Outcome::Unjudged,
        (false, _, _) => Outcome::Pass,
    };
    let output = run_gate(gate, root)?;
    drop(restricted);
    judge(gate, root, fault, expected, &output);
    assert_eq!(
        snapshot(root)?,
        before,
        "{gate:?} over {fault:?} leaves the tree as it found it"
    );
    Ok(())
}

/// A person leaves a crate unreadable, a link looping, a register part dangling, a whole
/// directory missing: a gate that cannot look says so, by the name of what it could not
/// look at and the operating system's own words, and never says the tree is clean.
#[test]
fn sim_every_gate_refuses_what_it_cannot_look_at_by_name_and_certifies_nothing() -> TestResult {
    for fault in FAULTS {
        for gate in GATES {
            case(fault, gate, "lgwks-directory-faults")?;
        }
    }
    Ok(())
}

/// A checkout in a folder a person named, with spaces, quotes, an accent and a crab.
#[test]
fn sim_a_checkout_named_like_a_person_wrote_it_is_refused_by_that_name() -> TestResult {
    for fault in [Fault::CratesMissing, Fault::CratesListOnly] {
        for gate in [Gate::Audit, Gate::Unwrap] {
            case(fault, gate, "r\u{e9}po (copy) 'two' \u{1F980}")?;
        }
    }
    Ok(())
}

/// A crate directory the gate cannot enter cannot be a crate without docs.rs metadata.
#[test]
fn sim_a_crate_the_docs_lane_cannot_enter_is_refused_not_read_as_having_no_metadata() -> TestResult
{
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-docs-sealed")?;
    let root = fixture.path();
    workspace(root, true)?;
    let before = snapshot(root)?;
    let restricted = Fault::CrateSealed.restrict(root)?;
    let expected = if restricted.bites {
        Outcome::Refuse("crates/demo")
    } else {
        Outcome::Pass
    };
    let output = run_gate(Gate::Docs, root)?;
    drop(restricted);
    judge(Gate::Docs, root, Fault::CrateSealed, expected, &output);
    assert_eq!(
        snapshot(root)?,
        before,
        "the lane leaves the tree as it found it"
    );
    Ok(())
}

/// A hundred agents, here twelve, run the audit on one checkout at once, and each is told the same thing.
#[test]
fn sim_twelve_audits_at_once_are_told_one_thing_and_change_nothing() -> TestResult {
    for fault in [Fault::Nothing, Fault::CratesFile, Fault::SrcListOnly] {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-stampede")?;
        let root = fixture.path();
        workspace(root, matches!(fault, Fault::Nothing))?;
        fault.shape(root)?;
        let before = snapshot(root)?;
        let restricted = fault.restrict(root)?;
        let mut children = Vec::new();
        for _ in 0..12 {
            let mut command = Command::new(env!("CARGO_BIN_EXE_check-std-first"));
            command
                .arg(root)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for name in crate::redirecting_env::REDIRECTING_ENV {
                command.env_remove(name);
            }
            children.push(command.spawn()?);
        }
        let mut told = Vec::new();
        for child in children {
            let output = child.wait_with_output()?;
            told.push((output.status.code(), output.stdout, output.stderr));
        }
        drop(restricted);
        let first = told.first().ok_or("no child ran")?;
        for other in &told {
            assert_eq!(other, first, "{fault:?}: every copy is told the same thing");
        }
        assert_eq!(
            snapshot(root)?,
            before,
            "{fault:?}: twelve audits change nothing"
        );
    }
    Ok(())
}

/// The ways a build directory can stand, none of which may be read as the same as another.
#[derive(Clone, Copy, Debug)]
enum Standing {
    /// Not there.
    Absent,
    /// There, and empty.
    Empty,
    /// There, and holding a file.
    Populated,
    /// A regular file of that name.
    File,
    /// A link to nothing.
    Dangling,
    /// A populated directory that neither lists nor opens.
    Sealed,
    /// A populated directory that lists and opens nothing.
    ListOnly,
}

/// Every standing.
const STANDINGS: [Standing; 7] = [
    Standing::Absent,
    Standing::Empty,
    Standing::Populated,
    Standing::File,
    Standing::Dangling,
    Standing::Sealed,
    Standing::ListOnly,
];

/// The build and cache directories the artifacts lane keeps out of a checkout.
const BUILD_DIRECTORIES: [&str; 5] = [
    "target",
    "graphify-out",
    ".lgwks",
    "node_modules",
    ".codegraph",
];

/// Writes the build directory `name` as it stands, in a checkout whose only lane is `artifacts`.
fn artifacts_workspace(root: &Path, name: &str, standing: Standing) -> std::io::Result<()> {
    fs::create_dir(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        "[[lane]]\nid = \"artifacts\"\nsurfaces = \"local\"\nbuiltin = \"artifacts\"\n",
    )?;
    let path = root.join(name);
    match standing {
        Standing::Absent => Ok(()),
        Standing::Empty => fs::create_dir(&path),
        Standing::Populated | Standing::Sealed | Standing::ListOnly => {
            fs::create_dir_all(path.join("debug"))?;
            fs::write(path.join("debug/out"), "built\n")
        }
        Standing::File => fs::write(&path, "a file named like a build directory\n"),
        Standing::Dangling => symlink("nowhere", &path),
    }
}

/// One build directory in one standing, in a checkout that is no git work tree.
fn artifacts_case(name: &str, standing: Standing) -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-artifacts")?;
    let root = fixture.path();
    artifacts_workspace(root, name, standing)?;
    let before = snapshot(root)?;
    let path = root.join(name);
    let mut restricted = Restricted {
        saved: Vec::new(),
        bites: true,
    };
    match standing {
        Standing::Sealed => {
            restricted.limit(&path, 0o000)?;
            restricted.bites = fs::read_dir(&path).is_err();
        }
        Standing::ListOnly => restricted.limit(&path, 0o444)?,
        Standing::Absent
        | Standing::Empty
        | Standing::Populated
        | Standing::File
        | Standing::Dangling => {}
    }
    let sealed = matches!(standing, Standing::Sealed) && restricted.bites;
    let output = run(
        env!("CARGO_BIN_EXE_ci-local"),
        &[
            Path::new("--root"),
            root,
            Path::new("--lane"),
            Path::new("artifacts"),
        ],
    )?;
    drop(restricted);
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let story = format!("{name} {standing:?}:\n{shown}");
    let present = format!("present (not a git work tree): {name}/");
    match standing {
        Standing::Sealed if sealed => {
            assert_eq!(
                output.status.code(),
                Some(1),
                "a directory it cannot list is a refusal; {story}"
            );
            assert!(names(root, name, &shown), "naming it; {story}");
            assert!(shown.contains("Permission denied"), "and why; {story}");
            assert!(
                !shown.contains("artifacts: pass"),
                "and not a pass; {story}"
            );
        }
        // A process no mode stops, as CI's root is, lists a sealed directory and finds the output.
        Standing::Populated | Standing::ListOnly | Standing::Sealed => {
            assert_eq!(
                output.status.code(),
                Some(1),
                "build output is a refusal; {story}"
            );
            assert!(shown.contains(&present), "naming it; {story}");
        }
        Standing::Absent | Standing::Empty | Standing::File | Standing::Dangling => {
            assert_eq!(
                output.status.code(),
                Some(0),
                "no build output is a pass; {story}"
            );
            assert!(shown.contains("artifacts: pass"), "and says so; {story}");
        }
    }
    assert_eq!(
        snapshot(root)?,
        before,
        "{story} leaves the tree as it found it"
    );
    Ok(())
}

/// A `target` that is a file, a link to nothing, empty or absent holds no build output; one that
/// holds some, or that cannot be listed, is never read as one that holds none.
#[test]
fn sim_a_build_directory_that_cannot_be_listed_is_never_read_as_empty() -> TestResult {
    for name in BUILD_DIRECTORIES {
        for standing in STANDINGS {
            artifacts_case(name, standing)?;
        }
    }
    Ok(())
}
