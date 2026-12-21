//! How the gates walk a tree of links and crowds, and what the skills lane makes of its folder (#1270).
//!
//! A link to a directory is that directory, the first offender named is the first by name
//! whatever order the disk lists in, and a folder that is missing, empty, a file or sealed is
//! four different things to the skills lane, never one.

use crate::directory_fixture::Fixture;
use crate::sim_literal_lexing::{run, snapshot};
use std::error::Error;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

/// The error type for fixture setup and command runs.
type TestResult = Result<(), Box<dyn Error>>;

/// The call the unwrap lane bans, spelled in two pieces so this file never holds it.
const BANNED_CALL: &str = concat!(".unw", "rap()");

/// A lane that is a builtin of the same name, as a `[[lane]]` table.
fn lane_table(lane: &str) -> String {
    format!("[[lane]]\nid = \"{lane}\"\nsurfaces = \"local\"\nbuiltin = \"{lane}\"\n")
}

/// `ci-local --lane <lane>` over `root`, as one string of what it said, and its exit code.
fn lane_says(root: &Path, lane: &str) -> Result<(String, Option<i32>), Box<dyn Error>> {
    let output = run(
        env!("CARGO_BIN_EXE_ci-local"),
        &[
            Path::new("--root"),
            root,
            Path::new("--lane"),
            Path::new(lane),
        ],
    )?;
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((shown, output.status.code()))
}

/// A crate directory is a link to a crate elsewhere, and a source directory is a link to
/// source elsewhere: a person's checkout is often both, and the call inside is shipped all the same.
#[test]
fn sim_a_link_to_a_directory_is_scanned_like_the_directory() -> TestResult {
    let shipped = format!("fn shipped() {{ value{BANNED_CALL}; }}\n");
    for linked in ["crates/demo", "crates/demo/src/inner"] {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-walks-links")?;
        let root = fixture.path();
        fs::create_dir(root.join("scripts"))?;
        fs::write(
            root.join("scripts/gate-lanes.toml"),
            lane_table("unwrap-scan"),
        )?;
        fs::create_dir(root.join("crates"))?;
        let expected = if linked == "crates/demo" {
            fs::create_dir_all(root.join("elsewhere/demo/src"))?;
            fs::write(root.join("elsewhere/demo/src/lib.rs"), &shipped)?;
            symlink("../elsewhere/demo", root.join("crates/demo"))?;
            "crates/demo/src/lib.rs:1"
        } else {
            fs::create_dir_all(root.join("crates/demo/src"))?;
            fs::write(root.join("crates/demo/src/lib.rs"), "fn clean() {}\n")?;
            fs::create_dir(root.join("elsewhere"))?;
            fs::write(root.join("elsewhere/deep.rs"), &shipped)?;
            symlink("../../../elsewhere", root.join("crates/demo/src/inner"))?;
            "crates/demo/src/inner/deep.rs:1"
        };
        let before = snapshot(root)?;
        let (shown, code) = lane_says(root, "unwrap-scan")?;
        assert_eq!(
            code,
            Some(1),
            "{linked} is a link, and the call behind it is shipped; {shown}"
        );
        assert!(
            shown.contains(&format!("unwrap outside tests: {expected}")),
            "the call is named by the path it is reached by; {shown}"
        );
        assert_eq!(
            snapshot(root)?,
            before,
            "{linked}: the scan leaves the tree as it found it"
        );
    }
    Ok(())
}

/// Two dozen crates, made in name order, each with a call to refuse: the one the gate prints
/// is the first by name, whichever order the disk lists them in.
#[test]
fn sim_the_first_offender_does_not_depend_on_the_order_the_disk_lists() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-walks-order")?;
    let root = fixture.path();
    fs::create_dir(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        lane_table("unwrap-scan"),
    )?;
    for index in 0..24 {
        let source = root.join(format!("crates/c{index:02}/src"));
        fs::create_dir_all(&source)?;
        fs::write(
            source.join("lib.rs"),
            format!("fn shipped() {{ value{BANNED_CALL}; }}\n"),
        )?;
    }
    let before = snapshot(root)?;
    let (shown, code) = lane_says(root, "unwrap-scan")?;
    assert_eq!(code, Some(1), "twenty-four calls are a refusal; {shown}");
    assert!(
        shown.contains("unwrap outside tests: crates/c00/src/lib.rs:1"),
        "the first by name is the one named first; {shown}"
    );
    assert_eq!(
        snapshot(root)?,
        before,
        "the scan leaves the tree as it found it"
    );
    Ok(())
}

/// A register that cites a test file in one crate and a retired script whose binary another declares.
fn citing_workspace(root: &Path, test_file: bool, binary: bool) -> std::io::Result<()> {
    fs::create_dir_all(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        lane_table("invariants"),
    )?;
    fs::create_dir(root.join("contract"))?;
    fs::write(root.join("contract/INVARIANTS.toml"), "")?;
    fs::write(
        root.join("INVARIANTS.md"),
        "- **INV-DEMO-1** A rule. \u{b7} enforced by: `real_case`\n\
         - **INV-DEMO-2** A test. \u{b7} enforced by: `tests/it/present.rs`\n\
         - **INV-DEMO-3** A script. \u{b7} enforced by: `scripts/check-demo.py`\n",
    )?;
    fs::create_dir_all(root.join("crates/alpha/src"))?;
    let declared = if binary {
        "[[bin]]\nname = \"check-demo\"\npath = \"src/main.rs\"\n"
    } else {
        ""
    };
    fs::write(
        root.join("crates/alpha/Cargo.toml"),
        format!("[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n\n{declared}"),
    )?;
    fs::write(root.join("crates/alpha/src/lib.rs"), "fn real_case() {}\n")?;
    fs::create_dir_all(root.join("crates/zeta/tests/it"))?;
    if test_file {
        fs::write(root.join("crates/zeta/tests/it/present.rs"), "")?;
    }
    Ok(())
}

/// A register cites a test file that lives in a later crate than the one it is read beside, and
/// a retired script whose successor binary an earlier crate declares: both resolve, and either
/// gone is a refusal, not a quiet pass.
#[test]
fn sim_the_invariants_lane_finds_a_cited_test_file_and_a_declared_binary_in_any_crate() -> TestResult
{
    for (test_file, binary) in [(true, true), (false, true), (true, false), (false, false)] {
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-walks-citing")?;
        let root = fixture.path();
        citing_workspace(root, test_file, binary)?;
        let before = snapshot(root)?;
        let (shown, code) = lane_says(root, "invariants")?;
        if test_file && binary {
            assert_eq!(code, Some(0), "every citation resolves; {shown}");
            assert!(
                shown.contains("3 INVARIANTS.md enforcement references resolve"),
                "and all three were read; {shown}"
            );
        } else {
            assert_eq!(
                code,
                Some(1),
                "a citation that resolves to nothing is a refusal ({test_file}, {binary}); {shown}"
            );
            assert!(
                shown.contains("enforcement references do not resolve"),
                "for that reason; {shown}"
            );
        }
        assert_eq!(
            snapshot(root)?,
            before,
            "the lane leaves the tree as it found it"
        );
    }
    Ok(())
}

/// The crate directories the publisher block names, which a tree must hold a README for.
const BLOCK_CRATES: [&str; 10] = [
    "lgwks-std",
    "lgwks-runtime",
    "lgwks-ast",
    "lgwks-macros",
    "lgwks-deps",
    "lgwks-auth",
    "lgwks-search",
    "lgwks-rag",
    "lgwks-gpu",
    "drishti",
];

/// The publisher block of the crate `name`, as its README carries it.
fn block(name: &str) -> String {
    format!(
        "Logical Works Incorporated publishes `{name}` as one of ten independently versioned crates in [logicalworks-crates](https://github.com/Logical-Works-Inc/logicalworks-crates#readme): `lgwks_std`, `lgwks_runtime`, `lgwks_ast`, `lgwks_macros`, `lgwks_deps`, `lgwks_auth`, `lgwks_search`, `lgwks_rag`, `lgwks_gpu` and `drishti`.\n[Should I use logicalworks-crates?](https://github.com/Logical-Works-Inc/logicalworks-crates/blob/HEAD/docs/should-i-use.md) says when to reach for each one and when to skip it.\n"
    )
}

/// A checkout the `contract-drift` lane passes: ten crates, each with its block and its manifest.
fn drift_workspace(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        lane_table("contract-drift"),
    )?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[workspace.dependencies]\nserde = \"1\"\n",
    )?;
    fs::write(
        root.join("README.md"),
        "Agent-readable index: [`llms.txt`](llms.txt).\n",
    )?;
    for directory in BLOCK_CRATES {
        let name = directory.replace('-', "_");
        fs::create_dir_all(root.join("crates").join(directory))?;
        let readme = if directory == "lgwks-std" {
            format!(
                "{}\n## Dependency philosophy\n\nNo dependencies.\n",
                block(&name)
            )
        } else {
            block(&name)
        };
        fs::write(
            root.join("crates").join(directory).join("README.md"),
            readme,
        )?;
        fs::write(
            root.join("crates").join(directory).join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nrepository = \"https://github.com/Logical-Works-Inc/logicalworks-crates\"\n\n[dependencies]\n"
            ),
        )?;
    }
    Ok(())
}

/// What a tree that drifts in one way is told, and by what first line.
#[derive(Clone, Copy, Debug)]
enum Drift {
    /// Nothing drifted.
    None,
    /// A crate's manifest turns off a default the workspace leaves on.
    Override,
    /// A crate's README lost its publisher block.
    NoBlock,
    /// A README pins a version the manifest does not hold.
    StalePin,
    /// A crate directory nobody may enter.
    Sealed,
}

/// Every way a tree can drift, and the tree that does not.
const DRIFTS: [Drift; 5] = [
    Drift::None,
    Drift::Override,
    Drift::NoBlock,
    Drift::StalePin,
    Drift::Sealed,
];

/// The `contract-drift` lane over a tree that drifts as `drift` says.
fn drift_case(drift: Drift) -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-walks-drift")?;
    let root = fixture.path();
    drift_workspace(root)?;
    let gpu = root.join("crates/drishti");
    match drift {
        Drift::None | Drift::Sealed => {}
        Drift::Override => fs::write(
            gpu.join("Cargo.toml"),
            "[package]\nname = \"drishti\"\nversion = \"1.0.0\"\n\n[dependencies]\nserde = { workspace = true, default-features = false }\n",
        )?,
        Drift::NoBlock => fs::write(gpu.join("README.md"), "# drishti\n")?,
        Drift::StalePin => fs::write(
            root.join("crates/lgwks-std/README.md"),
            format!(
                "{}\n## Dependency philosophy\n\nlgwks_runtime = \"9.9\"\n",
                block("lgwks_std")
            ),
        )?,
    }
    let before = snapshot(root)?;
    let original = fs::metadata(&gpu)?.permissions();
    if matches!(drift, Drift::Sealed) {
        fs::set_permissions(&gpu, fs::Permissions::from_mode(0o000))?;
    }
    let bites = matches!(drift, Drift::Sealed) && fs::read_dir(&gpu).is_err();
    let (shown, code) = lane_says(root, "contract-drift")?;
    fs::set_permissions(&gpu, original)?;
    let story = format!("{drift:?}:\n{shown}");
    match drift {
        Drift::None => {
            assert_eq!(code, Some(0), "a tree in step passes; {story}");
            assert!(
                shown.contains("contract-drift: pass"),
                "and says so; {story}"
            );
        }
        Drift::Override => {
            assert_eq!(code, Some(1), "an override is a refusal; {story}");
            assert!(
                shown.contains("Workspace default-features overrides"),
                "named; {story}"
            );
        }
        Drift::NoBlock => {
            assert_eq!(
                code,
                Some(1),
                "a README without its block is a refusal; {story}"
            );
            assert!(shown.contains("README publisher blocks"), "named; {story}");
        }
        Drift::StalePin => {
            assert_eq!(code, Some(1), "a stale pin is a refusal; {story}");
            assert!(
                shown.contains("Stale README version pins"),
                "named; {story}"
            );
        }
        Drift::Sealed if bites => {
            assert_eq!(
                code,
                Some(1),
                "a crate it cannot enter is a refusal; {story}"
            );
            assert!(shown.contains("crates/drishti"), "naming it; {story}");
            assert!(shown.contains("Permission denied"), "and why; {story}");
            assert!(
                !shown.contains("contract-drift: pass"),
                "and not a pass; {story}"
            );
        }
        Drift::Sealed => assert_eq!(
            code,
            Some(0),
            "a crate this process may enter passes; {story}"
        ),
    }
    assert_eq!(
        snapshot(root)?,
        before,
        "{story}the lane leaves the tree as it found it"
    );
    Ok(())
}

/// Each way a tree drifts is told apart from the others, by the lane that reads the manifests,
/// the READMEs and the directories of every crate.
#[test]
fn sim_the_contract_drift_lane_tells_each_drift_apart_and_refuses_a_crate_it_cannot_enter()
-> TestResult {
    for drift in DRIFTS {
        drift_case(drift)?;
    }
    Ok(())
}

/// The ways the `skills` folder can stand.
#[derive(Clone, Copy, Debug)]
enum Skills {
    /// No such folder: no skills.
    Absent,
    /// A folder with nothing in it.
    Empty,
    /// A folder holding a skill with no page.
    NoPage,
    /// A regular file where the folder should be.
    File,
    /// A folder nobody may list.
    Sealed,
}

/// Every standing of the folder.
const SKILLS: [Skills; 5] = [
    Skills::Absent,
    Skills::Empty,
    Skills::NoPage,
    Skills::File,
    Skills::Sealed,
];

/// One standing of the skills folder, in a checkout with a home of its own.
fn skills_case(standing: Skills) -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-walks-skills")?;
    let root = fixture.path();
    fs::create_dir_all(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        lane_table("skill-hygiene"),
    )?;
    fs::write(root.join("SKILLS.md"), "# Skills\n")?;
    fs::create_dir_all(root.join("crates/lgwks-runtime/src"))?;
    fs::write(
        root.join("crates/lgwks-runtime/src/lib.rs"),
        "//! doctests\n",
    )?;
    fs::create_dir(root.join("home"))?;
    let skills = root.join("skills");
    match standing {
        Skills::Absent => {}
        Skills::Empty | Skills::Sealed => fs::create_dir(&skills)?,
        Skills::NoPage => fs::create_dir_all(skills.join("lost"))?,
        Skills::File => fs::write(&skills, "not a folder\n")?,
    }
    let before = snapshot(root)?;
    let original = if matches!(standing, Skills::Sealed) {
        let kept = fs::metadata(&skills)?.permissions();
        fs::set_permissions(&skills, fs::Permissions::from_mode(0o000))?;
        Some(kept)
    } else {
        None
    };
    let bites = matches!(standing, Skills::Sealed) && fs::read_dir(&skills).is_err();
    let output = Command::new(env!("CARGO_BIN_EXE_ci-local"))
        .args(["--root"])
        .arg(root)
        .args(["--lane", "skill-hygiene"])
        .env("HOME", root.join("home"))
        .output()?;
    if let Some(permissions) = original {
        fs::set_permissions(&skills, permissions)?;
    }
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let story = format!("{standing:?}:\n{shown}");
    let code = output.status.code();
    match standing {
        Skills::Absent | Skills::Empty => {
            assert_eq!(code, Some(0), "no skills is a pass; {story}");
            assert!(
                shown.contains("skill-hygiene: pass"),
                "and says so; {story}"
            );
        }
        Skills::Sealed if !bites => {
            assert_eq!(
                code,
                Some(0),
                "a folder this process may list is a pass; {story}"
            );
        }
        Skills::NoPage => {
            assert_eq!(code, Some(1), "a skill with no page is a refusal; {story}");
            assert!(shown.contains("skills/lost: no SKILL.md"), "named; {story}");
        }
        Skills::File | Skills::Sealed => {
            assert_eq!(
                code,
                Some(1),
                "a folder it cannot list is a refusal; {story}"
            );
            assert!(
                shown.contains("the lane could not run"),
                "not a finding about a skill; {story}"
            );
            assert!(
                shown.contains(&root.join("skills").display().to_string()),
                "naming it; {story}"
            );
            let why = if matches!(standing, Skills::File) {
                "Not a directory"
            } else {
                "Permission denied"
            };
            assert!(shown.contains(why), "and why; {story}");
        }
    }
    assert_eq!(
        snapshot(root)?,
        before,
        "{story}the lane leaves the tree as it found it"
    );
    Ok(())
}

/// A skills folder that is missing, empty, holding a skill with no page, a file, or sealed.
#[test]
fn sim_the_skills_lane_tells_five_standings_of_its_folder_apart() -> TestResult {
    for standing in SKILLS {
        skills_case(standing)?;
    }
    Ok(())
}
