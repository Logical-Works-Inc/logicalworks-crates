//! The shipped gates over a tree they cannot read: each refuses by the name of what it
//! could not read, and none certifies the rest (#1270).
//!
//! Every fault here stops any process, root included: a missing path, a file where a
//! directory should be, a link to itself, and text that is not TOML or not Rust.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use crate::lock_fixture::Scratch;

/// The error type for fixture setup and command runs.
type TestResult = Result<(), Box<dyn Error>>;

/// The call the unwrap lane bans, spelled in two pieces so this file never holds it.
const BANNED_CALL: &str = concat!(".unw", "rap()");

/// The gates that read `crates/`, each as its program and the arguments before the root.
const CRATE_GATES: [(&str, &[&str]); 4] = [
    (
        env!("CARGO_BIN_EXE_ci-local"),
        &["--lane", "unwrap-scan", "--root"],
    ),
    (
        env!("CARGO_BIN_EXE_ci-local"),
        &["--lane", "suppressions", "--root"],
    ),
    (
        env!("CARGO_BIN_EXE_ci-local"),
        &["--lane", "invariants", "--root"],
    ),
    (env!("CARGO_BIN_EXE_check-std-first"), &[]),
];

/// A checkout every gate of [`CRATE_GATES`] passes, holding the crate `demo`.
fn workspace(root: &Path) -> std::io::Result<()> {
    for directory in ["scripts", "contract", "crates/demo/src"] {
        fs::create_dir_all(root.join(directory))?;
    }
    let mut lanes = String::new();
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        lanes.push_str("[[lane]]\nid = \"");
        lanes.push_str(lane);
        lanes.push_str("\"\nsurfaces = \"local\"\nbuiltin = \"");
        lanes.push_str(lane);
        lanes.push_str("\"\n\n");
    }
    for (path, text) in [
        ("scripts/gate-lanes.toml", lanes.as_str()),
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/demo\"]\n"),
        (
            "crates/demo/Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        ),
        ("crates/demo/src/lib.rs", "fn real_case() {}\n"),
        ("contract/APPROVED.toml", ""),
        ("contract/INVARIANTS.toml", ""),
        ("contract/PUBLIC_SURFACE.toml", "[ceilings]\n\n[examples]\n"),
        (
            "INVARIANTS.md",
            "- **INV-DEMO-1** A rule. \u{b7} enforced by: `real_case`\n",
        ),
    ] {
        fs::write(root.join(path), text)?;
    }
    Ok(())
}

/// Runs `program` with `arguments` and then `root`.
fn run(program: &str, arguments: &[&str], root: &Path) -> std::io::Result<Output> {
    let mut command = Command::new(program);
    command.args(arguments).arg(root);
    for name in crate::redirecting_env::REDIRECTING_ENV {
        command.env_remove(name);
    }
    command.output()
}

/// Holds a run to a refusal that says each of `said`.
fn refuses(program: &str, arguments: &[&str], root: &Path, said: &[&str]) -> TestResult {
    let output = run(program, arguments, root)?;
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "{program} {arguments:?} certified a tree it could not read:\n{shown}"
    );
    for part in said {
        assert!(
            shown.contains(part),
            "{program} {arguments:?} does not say {part:?}:\n{shown}"
        );
    }
    Ok(())
}

/// The control: every gate passes the checkout the faults below are made in.
#[test]
fn the_unbroken_checkout_passes_every_gate() -> TestResult {
    let scratch = Scratch::new("gate-reads-control")?;
    workspace(scratch.path())?;
    // The parts a crate may lack are missing here: tests, examples, benches, docs.
    for (program, arguments) in CRATE_GATES {
        let output = run(program, arguments, scratch.path())?;
        assert!(
            output.status.success(),
            "{program} {arguments:?}: {output:?}"
        );
    }
    Ok(())
}

/// A plain file in `crates/`, as a file manager leaves one, is no crate and no fault: no
/// gate that reads `crates/` answers otherwise for it.
#[test]
fn a_plain_file_among_the_crates_changes_no_verdict() -> TestResult {
    let scratch = Scratch::new("gate-reads-stray")?;
    let root = scratch.path();
    workspace(root)?;
    for directory in ["docs", "crates/lgwks-std/src"] {
        fs::create_dir_all(root.join(directory))?;
    }
    for (path, text) in [
        (
            "README.md",
            "# Demo\n\nA demo.\n\n## Crates\n\n\
             | `demo` | - | [docs](https://docs.rs/demo) | One. |\n\
             | `lgwks_std` | - | [docs](https://docs.rs/lgwks_std) | Two. |\n",
        ),
        ("docs/README.md", "# Docs\n\n## Documentation\n"),
        ("crates/demo/README.md", "# Demo\n"),
        ("crates/lgwks-std/src/lib.rs", "fn std_case() {}\n"),
        (
            "crates/lgwks-std/Cargo.toml",
            "[package]\nname = \"lgwks_std\"\nversion = \"0.1.0\"\n\
             repository = \"https://example.com/demo\"\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/demo\", \"crates/lgwks-std\"]\n",
        ),
    ] {
        fs::write(root.join(path), text)?;
    }
    let mut gates = CRATE_GATES.to_vec();
    gates.push((env!("CARGO_BIN_EXE_llms-txt"), &[]));
    let passing = gates.len();
    // These two refuse this small tree for what it lacks, once they have read `crates/`.
    gates.push((env!("CARGO_BIN_EXE_check-doc-citations"), &[]));
    #[cfg(feature = "lgwks")]
    gates.push((env!("CARGO_BIN_EXE_check-docs"), &[]));
    let verdicts = || -> Result<Vec<Output>, Box<dyn Error>> {
        let mut found = Vec::new();
        for &(program, arguments) in &gates {
            found.push(run(program, arguments, root)?);
        }
        Ok(found)
    };
    let before = verdicts()?;
    for output in before.iter().take(passing) {
        assert!(output.status.success(), "the control: {output:?}");
    }
    fs::write(root.join("crates/.DS_Store"), "not a crate\n")?;
    for ((gate, was), is) in gates.iter().zip(before).zip(verdicts()?) {
        assert_eq!(is.status, was.status, "{gate:?}: {is:?}");
        assert_eq!(
            String::from_utf8_lossy(&is.stderr),
            String::from_utf8_lossy(&was.stderr),
            "{gate:?}"
        );
    }
    Ok(())
}

/// A `crates` that is missing or is a file holds no crate to pass.
#[test]
fn sim_a_missing_or_misplaced_crates_directory_is_refused_by_name() -> TestResult {
    for is_file in [false, true] {
        let scratch = Scratch::new("gate-reads-crates")?;
        workspace(scratch.path())?;
        // No member is named, so nothing but the listing of `crates` can meet the fault.
        fs::write(
            scratch.path().join("Cargo.toml"),
            "[workspace]\nmembers = []\n",
        )?;
        let crates = scratch.path().join("crates");
        fs::remove_dir_all(&crates)?;
        if is_file {
            fs::write(&crates, "not a directory\n")?;
        }
        for (program, arguments) in CRATE_GATES {
            refuses(
                program,
                arguments,
                scratch.path(),
                &[&crates.display().to_string()],
            )?;
        }
    }
    Ok(())
}

/// A source directory the system will not list is refused, though a missing one is not.
#[cfg(unix)]
#[test]
fn sim_a_directory_that_cannot_be_listed_is_refused_by_name() -> TestResult {
    for broken in ["crates/demo/src", "crates/spin"] {
        for (program, arguments) in CRATE_GATES {
            // A source directory's own kind decides here: a lane that walks from the crate
            // meets the link as an entry, which it never follows.
            let walks_from_the_crate =
                arguments.contains(&"suppressions") || arguments.contains(&"invariants");
            if broken == "crates/demo/src" && walks_from_the_crate {
                continue;
            }
            let scratch = Scratch::new("gate-reads-loop")?;
            workspace(scratch.path())?;
            let path = scratch.path().join(broken);
            if path.exists() {
                fs::remove_dir_all(&path)?;
            }
            std::os::unix::fs::symlink(&path, &path)?;
            refuses(
                program,
                arguments,
                scratch.path(),
                &[&path.display().to_string(), "symbolic links"],
            )?;
        }
    }
    Ok(())
}

/// The documentation gates refuse a page tree the system will not list.
#[cfg(unix)]
#[test]
fn sim_a_documentation_directory_that_cannot_be_listed_is_refused_by_name() -> TestResult {
    let docs: &[(&str, &str)] = &[
        (env!("CARGO_BIN_EXE_check-doc-citations"), "docs"),
        (env!("CARGO_BIN_EXE_check-doc-citations"), "crates"),
        (
            env!("CARGO_BIN_EXE_check-requirements"),
            "docs/requirements",
        ),
        #[cfg(feature = "lgwks")]
        (env!("CARGO_BIN_EXE_check-docs"), "crates"),
        #[cfg(feature = "lgwks")]
        (env!("CARGO_BIN_EXE_check-docs"), "docs/guides"),
    ];
    for &(program, broken) in docs {
        let scratch = Scratch::new("gate-reads-docs")?;
        let root = scratch.path();
        for directory in ["docs/adr", "docs/prd"] {
            fs::create_dir_all(root.join(directory))?;
        }
        fs::write(
            root.join("REQUIREMENTS.md"),
            "# Requirements\n\n## R1 — One\n\n> The gate shall refuse.\n",
        )?;
        let path = root.join(broken);
        if path.exists() {
            fs::remove_dir_all(&path)?;
        }
        std::os::unix::fs::symlink(&path, &path)?;
        refuses(
            program,
            &[],
            root,
            &[&path.display().to_string(), "symbolic links"],
        )?;
    }
    Ok(())
}

/// A raw C string is text: the test gate it spells exempts nothing, and the comment it
/// opens hides nothing.
#[test]
fn sim_a_raw_c_string_hides_no_code_from_either_gate() -> TestResult {
    for prefix in ["r", "br", "cr"] {
        for (program, arguments, text, finding) in [
            (
                env!("CARGO_BIN_EXE_ci-local"),
                &["--lane", "unwrap-scan", "--root"][..],
                // Two braces: the function's own close takes one, so the false module runs on.
                "#[cfg(test)] mod t { { \"",
                "crates/demo/src/lib.rs:2",
            ),
            (
                env!("CARGO_BIN_EXE_check-std-first"),
                &[],
                " /* \"",
                "serde",
            ),
        ] {
            let scratch = Scratch::new("gate-reads-raw")?;
            workspace(scratch.path())?;
            fs::write(
                scratch.path().join("crates/demo/src/lib.rs"),
                format!(
                    "fn text() {{ let _ = {prefix}#\"a \"{text}\"#; }}\n\
                     fn shipped() {{ value{BANNED_CALL}; }}\nuse serde::Value;\n"
                ),
            )?;
            refuses(program, arguments, scratch.path(), &[finding])?;
        }
    }
    Ok(())
}

/// A comment between `#!` and its bracket leaves an attribute, not a shell's line, so the
/// rest of that line is judged and a string opened on it still closes.
#[test]
fn sim_an_attribute_behind_a_comment_is_read_as_code() -> TestResult {
    let scratch = Scratch::new("gate-reads-shebang")?;
    workspace(scratch.path())?;
    let source = scratch.path().join("crates/demo/src/lib.rs");
    let (std_first, arguments) = CRATE_GATES[3];
    fs::write(
        &source,
        "#!/**/[allow(unused)] pub fn shown() {}\nfn real_case() {}\n",
    )?;
    refuses(
        std_first,
        arguments,
        scratch.path(),
        &["1 public declaration(s)"],
    )?;
    fs::write(&source, "#!/**/[doc = \"\none\"]\nfn real_case() {}\n")?;
    for (program, arguments) in CRATE_GATES {
        let output = run(program, arguments, scratch.path())?;
        assert!(
            output.status.success(),
            "{program} {arguments:?}: {output:?}"
        );
    }
    Ok(())
}

/// A header names the same table with and without quotes, so a quoted `lane` still runs.
#[test]
fn sim_a_quoted_table_header_is_not_passed_over() -> TestResult {
    let scratch = Scratch::new("gate-reads-quoted")?;
    workspace(scratch.path())?;
    let table = scratch.path().join("scripts/gate-lanes.toml");
    for header in ["[[\"lane\"]]", "[['lane']]", "[[ \"l\\u0061ne\" ]]"] {
        fs::write(
            &table,
            format!(
                "{header}\nid = \"hidden\"\nsurfaces = \"local\"\nbuiltin = \"suppressions\"\n"
            ),
        )?;
        let output = run(
            env!("CARGO_BIN_EXE_ci-local"),
            &["--list", "--root"],
            scratch.path(),
        )?;
        let shown = String::from_utf8_lossy(&output.stdout);
        assert!(shown.contains("hidden"), "{header}: {output:?}");
    }
    Ok(())
}

/// A literal nothing closes hides the rest of its file, so the file is refused.
#[test]
fn sim_a_literal_nothing_closes_is_refused_by_file_and_line() -> TestResult {
    let scratch = Scratch::new("gate-reads-open")?;
    workspace(scratch.path())?;
    fs::write(
        scratch.path().join("crates/demo/src/lib.rs"),
        "fn text() {}\n/* never closed\nfn shipped() {}\n",
    )?;
    for (program, arguments) in [CRATE_GATES[0], CRATE_GATES[3]] {
        refuses(
            program,
            arguments,
            scratch.path(),
            &["crates/demo/src/lib.rs: line 2: "],
        )?;
    }
    Ok(())
}

/// A TOML line no reader knows is refused by file and line, whatever the gate reads it for.
#[test]
fn sim_a_malformed_toml_line_is_refused_by_file_and_line() -> TestResult {
    let ci_local = env!("CARGO_BIN_EXE_ci-local");
    let std_first = env!("CARGO_BIN_EXE_check-std-first");
    let unwrap_scan: &[&str] = &["--lane", "unwrap-scan", "--root"];
    let invariants: &[&str] = &["--lane", "invariants", "--root"];
    let readers = [
        (ci_local, unwrap_scan, "scripts/gate-lanes.toml"),
        (ci_local, invariants, "crates/demo/Cargo.toml"),
        (std_first, &[], "Cargo.toml"),
        (std_first, &[], "contract/APPROVED.toml"),
        (std_first, &[], "contract/PUBLIC_SURFACE.toml"),
        (
            env!("CARGO_BIN_EXE_catalog"),
            &["--check"],
            "contract/CATALOG.toml",
        ),
        (
            env!("CARGO_BIN_EXE_acceptance-receipts"),
            &["--check", "--root"],
            "docs/acceptance/t-rows.toml",
        ),
    ];
    for (program, arguments, file) in readers {
        for bad in [
            "required false",
            "required = 0false",
            "needs = [\"one\",",
            "command = \"never closed",
            "[[lane",
        ] {
            let scratch = Scratch::new("gate-reads-toml")?;
            workspace(scratch.path())?;
            fs::create_dir_all(scratch.path().join("docs/acceptance"))?;
            let path = scratch.path().join(file);
            let sound = if path.exists() {
                fs::read_to_string(&path)?
            } else {
                "schema = 1\n".to_owned()
            };
            let line = sound.lines().count().saturating_add(1);
            fs::write(&path, format!("{sound}{bad}\n"))?;
            refuses(
                program,
                arguments,
                scratch.path(),
                &[&format!("{file}: line {line}: ")],
            )?;
        }
    }
    Ok(())
}
