//! The `Classify the change` step of ci.yml, run as CI runs it under bash,
//! against changes that could switch the lgwks_runtime rows off: a rename, a
//! path a fork's author wrote to be read as an output, and a run with no whole
//! listing. The rows skip on `bot == 'false'`, and the runner reads
//! `GITHUB_OUTPUT` and the step's standard output line by line.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use crate::ci_changes::step_body;

/// What every journey here returns.
type Journey = Result<(), Box<dyn Error>>;

/// A `gh` that prints the changed names, and the old names of renamed files
/// only when the step's query asks for them.
const GH: &str = r#"#!/bin/sh
echo call >> "$STUB_DIR/calls"
cat "$STUB_DIR/names"
case "$*" in *previous_filename*) cat "$STUB_DIR/previous" ;; esac
exit "$STUB_EXIT"
"#;

/// What one run of the step left behind.
struct Ran {
    /// The bytes written to `GITHUB_OUTPUT`.
    output: String,
    /// The step's standard output.
    stdout: String,
    /// How many times the step asked GitHub for the listing.
    asked: usize,
    /// Whether a command a changed path names ran.
    pwned: bool,
}

impl Ran {
    /// The four outputs, when the file holds exactly them, each once.
    fn outputs(&self) -> Result<BTreeMap<&str, &str>, String> {
        let plain = |each: char| each == '\n' || !each.is_control();
        let found: BTreeMap<&str, &str> = self
            .output
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        let named = found.keys().copied().eq(["bot", "code", "docs", "own"]);
        if named && self.output.lines().count() == 4 && self.output.chars().all(plain) {
            Ok(found)
        } else {
            Err(format!("not the four outputs: {:?}", self.output))
        }
    }
}

/// Runs the step for pull request `pr` ("" for a push or a queue entry) of
/// `changed` files, with a listing of `names`, renamed from `previous`, that
/// ends with `exit`.
fn classify(
    case: &str,
    (pr, changed): (&str, &str),
    names: &str,
    previous: &str,
    exit: i32,
) -> Result<Ran, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ci-hostile-{case}"));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    for (file, text) in [
        ("names", names),
        ("previous", previous),
        ("calls", ""),
        ("output", ""),
        ("gh", GH),
    ] {
        fs::write(root.join(file), text)?;
    }
    fs::set_permissions(root.join("gh"), fs::Permissions::from_mode(0o755))?;
    let ran = Command::new("/bin/bash")
        .arg("-c")
        .arg(step_body("Classify the change")?)
        .current_dir(&root)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/local/bin", root.display()),
        )
        .env("PR", pr)
        .env("CHANGED", changed)
        .env("GITHUB_REPOSITORY", "owner/repo")
        .env("GITHUB_OUTPUT", root.join("output"))
        .env("STUB_DIR", &root)
        .env("STUB_EXIT", exit.to_string())
        .output()?;
    assert_eq!(ran.status.code(), Some(0), "{case}: the step fails the run");
    let seen = Ran {
        output: fs::read_to_string(root.join("output"))?,
        stdout: String::from_utf8(ran.stdout)?,
        asked: fs::read_to_string(root.join("calls"))?.lines().count(),
        pwned: root.join("pwned").exists(),
    };
    fs::remove_dir_all(&root)?;
    Ok(seen)
}

/// `git mv` of an lgwks_runtime source into another crate's tests takes the
/// file out of lgwks_runtime, so its rows run though the new path needs none.
#[test]
fn a_file_moved_out_of_lgwks_runtime_runs_its_rows() -> Journey {
    let ran = classify(
        "rename",
        ("1142", "1"),
        "crates/lgwks-deps/tests/it/moved.rs\n",
        "crates/lgwks-runtime/src/moved.rs\n",
        0,
    )?;
    let outputs = ran.outputs()?;
    assert_eq!(outputs.get("bot"), Some(&"true"), "{outputs:?}");
    assert_eq!(
        outputs.get("own"),
        Some(&" lgwks-deps lgwks-runtime "),
        "both crates' rows run"
    );
    Ok(())
}

/// A push and a queue entry have no pull request to list. GitHub can fail after
/// it printed a first page of nothing but documents, and it lists 3,000 files of
/// a larger change as if they were all ("List pull requests files", REST API).
/// None of these is a whole listing, so every row runs.
#[test]
fn a_run_without_a_whole_listing_runs_every_row() -> Journey {
    let pages = "docs/a.md\nllms.txt\n";
    for (case, pr, exit, asked) in [
        ("push", ("", ""), 0, 0),
        ("cut-listing", ("7", "2"), 1, 1),
        ("at-the-cap", ("7", "3000"), 0, 0),
        ("past-the-cap", ("7", "3001"), 0, 0),
        ("no-count", ("7", ""), 0, 0),
    ] {
        let ran = classify(case, pr, pages, "", exit)?;
        assert_eq!(ran.asked, asked, "{case}: listings asked for");
        assert_eq!(
            ran.outputs()?,
            BTreeMap::from([
                ("bot", "true"),
                ("code", "true"),
                ("docs", "true"),
                ("own", " all "),
            ]),
            "{case}"
        );
    }
    let whole = classify("under-the-cap", ("7", "2999"), pages, "", 0)?;
    assert_eq!(
        whole.outputs()?.get("code"),
        Some(&"false"),
        "a listing below the cap is read"
    );
    Ok(())
}

/// Whatever a fork names a directory, the step writes its four outputs and
/// nothing else, starts no workflow command, runs nothing the name spells, and
/// still runs the lgwks_runtime rows, since the path is in no routed crate.
#[test]
fn a_hostile_path_writes_no_output_and_skips_no_row() -> Journey {
    for name in [
        "a\rbot=false\rz=1",
        "\rcode=false\r",
        "a\r::add-mask::lgwks",
        "a\u{b}bot=false\u{c}z=1",
        "a\u{85}bot=false\u{85}z=1",
        "a\u{2028}bot=false",
        "a\tb",
        "a b=c",
        "a\nbot=false",
        "$(touch pwned)",
        "`touch pwned`",
        "a;touch pwned;",
        "*",
        "\u{1b}[2K",
        "%0Abot=false",
    ] {
        let ran = classify(
            "name",
            ("1142", "1"),
            &format!("crates/{name}/src/x.rs"),
            "",
            0,
        )?;
        assert!(!ran.pwned, "{name:?}: a command the name spells ran");
        let outputs = ran
            .outputs()
            .map_err(|cause| format!("{name:?}: {cause}"))?;
        assert_eq!(outputs.get("bot"), Some(&"true"), "{name:?}: {outputs:?}");
        assert!(
            !ran.stdout.contains("::") && !ran.stdout.contains('\r'),
            "{name:?}: the name reached the runner's output: {:?}",
            ran.stdout
        );
    }
    Ok(())
}
