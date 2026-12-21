//! Repository gates, driven through their public commands under filesystem faults (#1270).
//!
//! One seed orders every fault. The semantic trace keeps located outcomes, not
//! timestamps or scratch names, so the same seed has the same replay hash.
//! Missing and non-directory paths run on every host, mode 000 on Unix. The
//! gate must refuse exactly when the operating system refuses this process, so
//! a run as root, which mode bits do not stop, expects a pass there.

use crate::directory_fixture::Fixture;
use crate::sim::{Trace, receipt};
use std::error::Error;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;

/// The error type for fixture setup and command runs.
type TestResult = Result<(), Box<dyn Error>>;

/// The seed is a constant: no wall clock or unseeded randomness chooses a fault.
const SEED: u64 = 0x1270;

/// The filesystem conditions the CLI replay must cover.
#[derive(Clone, Copy)]
enum Fault {
    /// No crates directory exists.
    Missing,
    /// A regular file occupies the crates directory path.
    NonDirectory,
    #[cfg(unix)]
    /// Directory mode bits deny listing to a non-root process.
    Unlistable,
}

impl Fault {
    /// The stable fault label in the semantic trace.
    fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing-root",
            Self::NonDirectory => "non-directory-root",
            #[cfg(unix)]
            Self::Unlistable => "unlistable-source",
        }
    }
}

#[cfg(unix)]
/// Every Unix fault, in seed-driven order.
const FAULTS: [Fault; 3] = [Fault::Missing, Fault::NonDirectory, Fault::Unlistable];
#[cfg(not(unix))]
/// Every portable fault, in seed-driven order.
const FAULTS: [Fault; 2] = [Fault::Missing, Fault::NonDirectory];

/// One shipped repository audit command.
#[derive(Clone, Copy)]
enum Gate {
    /// The in-process gate command.
    CiLocal,
    /// The std-first audit command.
    StdFirst,
}

impl Gate {
    /// The stable command label in the semantic trace.
    fn label(self) -> &'static str {
        match self {
            Self::CiLocal => "ci-local",
            Self::StdFirst => "check-std-first",
        }
    }

    /// The built executable path that Cargo supplies to integration tests.
    fn program(self) -> &'static str {
        match self {
            Self::CiLocal => env!("CARGO_BIN_EXE_ci-local"),
            Self::StdFirst => env!("CARGO_BIN_EXE_check-std-first"),
        }
    }
}

#[cfg(unix)]
/// One owned mode fault.
struct Unlistable {
    /// The directory the fault owns.
    path: PathBuf,
    /// The mode to restore when dropping the fault.
    original: fs::Permissions,
}

#[cfg(unix)]
impl Unlistable {
    /// Sets mode 000 and owns the saved mode.
    fn claim(path: &Path) -> std::io::Result<Self> {
        let original = fs::metadata(path)?.permissions();
        fs::set_permissions(
            path,
            <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o000),
        )?;
        Ok(Self {
            path: path.to_path_buf(),
            original,
        })
    }
}

#[cfg(unix)]
impl Drop for Unlistable {
    /// Restores the saved mode when the fault is dropped.
    fn drop(&mut self) {
        if let Err(error) = fs::set_permissions(&self.path, self.original.clone()) {
            lgwks_std::trace::debug!(%error, path = ?self.path, "restoring the directory mode failed");
        }
    }
}

/// Creates a small workspace with the selected filesystem fault.
fn prepare(root: &Path, fault: Fault) -> std::io::Result<()> {
    fs::create_dir(root.join("scripts"))?;
    fs::write(
        root.join("scripts/gate-lanes.toml"),
        "[[lane]]\nid = \"unwrap-scan\"\nsurfaces = \"local\"\nbuiltin = \"unwrap-scan\"\n",
    )?;
    let members = match fault {
        #[cfg(unix)]
        Fault::Unlistable => "members = [\"crates/demo\"]",
        Fault::Missing | Fault::NonDirectory => "members = []",
    };
    fs::write(root.join("Cargo.toml"), format!("[workspace]\n{members}\n"))?;
    fs::create_dir(root.join("contract"))?;
    fs::write(root.join("contract/APPROVED.toml"), "")?;
    fs::write(
        root.join("contract/PUBLIC_SURFACE.toml"),
        "[ceilings]\n\n[examples]\n",
    )?;
    match fault {
        Fault::Missing => {}
        Fault::NonDirectory => fs::write(root.join("crates"), "not a directory\n")?,
        #[cfg(unix)]
        Fault::Unlistable => {
            let source = root.join("crates/demo/src");
            fs::create_dir_all(&source)?;
            fs::write(source.join("lib.rs"), "fn real_case() {}\n")?;
            fs::write(
                root.join("crates/demo/Cargo.toml"),
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
            )?;
        }
    }
    Ok(())
}

/// Runs a built gate and returns its exit code and error stream.
fn run(gate: Gate, root: &Path) -> Result<(i32, String), Box<dyn Error>> {
    let mut command = Command::new(gate.program());
    if matches!(gate, Gate::CiLocal) {
        command
            .arg("--root")
            .arg(root)
            .arg("--lane")
            .arg("unwrap-scan");
    } else {
        command.arg(root);
    }
    for name in crate::redirecting_env::REDIRECTING_ENV {
        command.env_remove(name);
    }
    let output = command.output()?;
    let stderr = String::from_utf8(output.stderr)?;
    let code = output
        .status
        .code()
        .ok_or("the gate did not exit normally")?;
    Ok((code, stderr))
}

/// Replays the whole fault family and hashes its semantic outcomes.
fn replay(seed: u64) -> Result<u64, Box<dyn Error>> {
    let count = u64::try_from(FAULTS.len())?;
    let start = usize::try_from(seed.checked_rem(count).ok_or("the fault table is empty")?)?;
    let mut trace = Trace::new();
    for step in 0..FAULTS.len() {
        let index = start
            .checked_add(step)
            .and_then(|at| at.checked_rem(FAULTS.len()))
            .ok_or("the fault table is empty")?;
        let fault = *FAULTS.get(index).ok_or("a fault is missing")?;
        let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-cli")?;
        let root = fixture.path();
        prepare(root, fault)?;
        let crates = root.join("crates");
        #[cfg(unix)]
        let source = root.join("crates/demo/src");
        let expected = match fault {
            Fault::Missing | Fault::NonDirectory => &crates,
            #[cfg(unix)]
            Fault::Unlistable => &source,
        };
        #[cfg(unix)]
        let _unlistable = if matches!(fault, Fault::Unlistable) {
            Some(Unlistable::claim(&source)?)
        } else {
            None
        };
        let refused = fs::read_dir(expected).is_err();
        for gate in [Gate::CiLocal, Gate::StdFirst] {
            let (code, stderr) = run(gate, root)?;
            assert_eq!(
                code,
                i32::from(u8::from(refused)),
                "{}: unexpected exit: {stderr}",
                gate.label()
            );
            if refused {
                assert!(
                    stderr.contains(&expected.display().to_string()),
                    "{}: the refusal must name the unread path: {stderr}",
                    gate.label()
                );
            }
            trace.record(fault.label());
            trace.record(gate.label());
            trace.record_number("exit_code", code);
        }
    }
    Ok(receipt(&trace)?)
}

#[test]
fn sim_repo_gates_refuse_filesystem_faults_at_the_cli() -> TestResult {
    let first = replay(SEED)?;
    let second = replay(SEED)?;
    assert_eq!(first, second, "one seed replays the same semantic trace");
    Ok(())
}
