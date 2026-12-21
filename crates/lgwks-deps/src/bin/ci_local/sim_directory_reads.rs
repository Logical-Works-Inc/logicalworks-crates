//! Filesystem faults must refuse a scan instead of certify a tree it skipped (#1270).

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

use super::rust_files_under;
use crate::children::Children;
use crate::fixture::Fixture;
use crate::{Context, GateError, Verdict};

type TestResult = Result<(), Box<dyn Error>>;

/// The refusal must carry the exact path the operating system could not list.
fn refuses_at(result: Result<Verdict, GateError>, expected: &Path) -> TestResult {
    match result {
        Err(GateError::Io { path, cause }) => {
            assert_eq!(path, expected, "the refusal names the directory it read");
            assert_ne!(
                cause.kind(),
                std::io::ErrorKind::NotFound,
                "an existing but unreadable directory is not absent"
            );
            Ok(())
        }
        Ok(verdict) => {
            Err(format!("the gate certified a directory it could not list: {verdict:?}").into())
        }
        Err(error) => Err(format!("the refusal is not a located I/O error: {error:?}").into()),
    }
}

#[cfg(unix)]
/// Whether the effective UID bypasses directory mode bits.
fn privileged() -> TestResult<bool> {
    let output = Command::new("id").arg("-u").output()?;
    if !output.status.success() {
        return Err("id could not identify the effective UID".into());
    }
    Ok(std::str::from_utf8(&output.stdout)?.trim() == "0")
}

#[cfg(unix)]
/// Restores the mode even when an assertion returns early.
struct Unlistable {
    path: std::path::PathBuf,
    original: fs::Permissions,
}

#[cfg(unix)]
impl Unlistable {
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
    fn drop(&mut self) {
        if let Err(error) = fs::set_permissions(&self.path, self.original.clone()) {
            lgwks_std::trace::debug!(%error, path = ?self.path, "restoring the directory mode failed");
        }
    }
}

#[test]
fn sim_unreadable_directories_are_typed_refusals() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-reads")?;
    let root = fixture.path();
    let crates = root.join("crates");
    fs::write(&crates, "not a directory\n")?;
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        refuses_at(super::super::lanes::run_builtin(lane, &context), &crates)?;
    }

    fs::remove_file(&crates)?;
    let source = crates.join("demo/src");
    fs::create_dir_all(&source)?;
    fs::write(source.join("lib.rs"), "fn real_case() {}\n")?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/demo\"]\n",
    )?;
    fs::write(
        crates.join("demo/Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )?;
    fs::create_dir_all(root.join("contract"))?;
    fs::write(root.join("contract/INVARIANTS.toml"), "")?;
    fs::write(
        root.join("contract/PUBLIC_SURFACE.toml"),
        "[ceilings]\n\n[examples]\n",
    )?;
    fs::write(
        root.join("INVARIANTS.md"),
        "- **INV-DEMO-1** A rule. · enforced by: `real_case`\n",
    )?;
    #[cfg(unix)]
    {
        let unlistable = Unlistable::claim(&source)?;
        if privileged()? {
            return Err(
                "mode 000 is ignored by root; the non-directory refusal remains exercised".into(),
            );
        }
        for lane in ["unwrap-scan", "suppressions", "invariants"] {
            refuses_at(super::super::lanes::run_builtin(lane, &context), &source)?;
        }
        let output = Command::new(env!("CARGO_BIN_EXE_check-std-first"))
            .arg(root)
            .output()?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            !output.status.success(),
            "check-std-first refuses a skipped source directory"
        );
        assert!(
            stderr.contains(&source.display().to_string()),
            "the binary names its unreadable path: {stderr}"
        );
        drop(unlistable);
    }
    Ok(())
}

#[test]
fn sim_missing_crates_directory_is_refused_by_each_gate() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-root")?;
    let root = fixture.path();
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        refuses_at(
            super::super::lanes::run_builtin(lane, &context),
            &root.join("crates"),
        )?;
    }
    Ok(())
}

#[test]
fn sim_optional_directories_may_be_absent() -> TestResult {
    let fixture = Fixture::claim(&std::env::temp_dir(), "lgwks-directory-optional")?;
    let root = fixture.path();
    let missing = root.join("absent");
    assert_eq!(
        rust_files_under(&missing, &[])?,
        Vec::<std::path::PathBuf>::new(),
        "a missing optional Rust subtree holds no files"
    );
    let source = root.join("crates/demo/src");
    fs::create_dir_all(&source)?;
    fs::write(source.join("lib.rs"), "fn real_case() {}\n")?;
    fs::create_dir_all(root.join("contract"))?;
    fs::write(root.join("contract/INVARIANTS.toml"), "")?;
    fs::write(
        root.join("INVARIANTS.md"),
        "- **INV-DEMO-1** A rule. · enforced by: `real_case`\n",
    )?;
    let env = BTreeMap::new();
    let children = Children::new(false);
    let context = Context {
        root,
        env: &env,
        children: &children,
        out: None,
    };
    for lane in ["unwrap-scan", "suppressions", "invariants"] {
        let verdict = super::super::lanes::run_builtin(lane, &context)?;
        assert_eq!(verdict.code, 0, "{lane}: {}", verdict.detail);
    }
    Ok(())
}
