//! How a `freshness` run is named, and how a misnamed one is refused: every
//! refusal exits 2 before any lookup (#702), and a run that names no index asks
//! crates.io's, the index Cargo reads by default, while `--index` names another
//! (Director 2026-12-11, on #946: keep the crates.io default).
//!
//! Source: the Cargo Book, "Registries" (crates.io is the default registry and
//! serves the sparse protocol). Every property is read off the shipped binary:
//! its exit code, its streams, and what the loopback registry saw.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::lock_fixture::{Package, Scratch};
use crate::stub_index::Stub;

type TestResult = Result<(), Box<dyn Error>>;

/// Runs `lgwks-deps freshness` with `args` from `dir`.
fn freshness(dir: &Path, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    let binary = std::env::var_os("CARGO_BIN_EXE_lgwks-deps")
        .ok_or("Cargo did not provide the lgwks-deps test binary")?;
    Ok(Command::new(binary)
        .arg("freshness")
        .args(args)
        .current_dir(dir)
        .env("CARGO_HOME", dir)
        .output()?)
}

/// A scratch repository, `app` depending on `lib` from `stub`'s index, so a run
/// that gets past its arguments and queries that index asks about `lib`. The
/// scratch is returned with the repository root it holds.
fn locked(tag: &str, stub: &Stub) -> Result<(Scratch, PathBuf), Box<dyn Error>> {
    let scratch = Scratch::new(tag)?;
    let source = format!("sparse+{}/", stub.url());
    let root = scratch.write_lock(&[
        Package::local("app", &["lib"]),
        Package::from_source("lib", "1.0.0", &source, &[]),
    ])?;
    Ok((scratch, root))
}

#[test]
fn every_refusal_exits_two_before_any_lookup() -> TestResult {
    let stub = Stub::start(&[], 0)?;
    let (_scratch, root) = locked("refusals", &stub)?;
    let url = stub.url();
    let cases: [(&[&str], &str); 8] = [
        (&["--bogus"], "unknown option for `freshness`: --bogus"),
        (&["--jobs"], "--jobs needs a value"),
        (
            &["--jobs", "0"],
            "--jobs needs a whole number from 1 to 256",
        ),
        (
            &["--jobs", "257"],
            "--jobs needs a whole number from 1 to 256",
        ),
        (
            &["--jobs", "2", "--jobs", "3"],
            "--jobs was given more than once",
        ),
        (
            &["--index", "ftp://registry.invalid"],
            "--index needs an http:// or https:// URL",
        ),
        (
            &["--index", &url, "--index", &url],
            "--index was given more than once",
        ),
        (&["one", "two"], "is a second path"),
    ];
    for (args, reason) in cases {
        let output = freshness(&root, args)?;
        let stderr = String::from_utf8(output.stderr)?;
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} must exit 2: {stderr}"
        );
        assert!(
            stderr.contains(reason),
            "{args:?} must be refused with {reason:?}: {stderr}"
        );
        assert!(output.stdout.is_empty(), "{args:?} wrote to stdout");
    }
    assert!(
        stub.served().is_empty(),
        "a refused run asked the registry: {:?}",
        stub.served()
    );
    Ok(())
}

#[test]
fn a_directory_with_no_lock_is_refused_and_help_is_not_an_error() -> TestResult {
    let scratch = Scratch::new("no-lock")?;
    let stub = Stub::start(&[], 0)?;
    let output = freshness(scratch.path(), &["--index", &stub.url()])?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("no Cargo.lock"), "{stderr}");
    assert!(
        stub.served().is_empty(),
        "a run with no lock asked the registry"
    );
    let help = freshness(scratch.path(), &["--help"])?;
    let stdout = String::from_utf8(help.stdout)?;
    assert_eq!(help.status.code(), Some(0), "help is not an error");
    assert!(stdout.contains("[--jobs N]"), "{stdout}");
    Ok(())
}

/// A run that names no index is no usage error: it takes crates.io's index, so
/// in a directory with no lock the refusal is the missing lock, reached only
/// after the arguments parsed. No lookup runs, so no network is touched.
#[test]
fn a_run_that_names_no_index_takes_the_crates_io_default() -> TestResult {
    let scratch = Scratch::new("default-index")?;
    let output = freshness(scratch.path(), &[])?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("no Cargo.lock"),
        "the arguments parsed and the lock was looked for: {stderr}"
    );
    assert!(
        !stderr.contains("--index URL"),
        "a run naming no index was refused instead of taking the default: {stderr}"
    );
    Ok(())
}

#[test]
fn the_flag_names_the_index_that_is_asked() -> TestResult {
    let stub = Stub::start(&[], 0)?;
    let (_scratch, root) = locked("flag-names", &stub)?;
    freshness(&root, &["--json", "--index", &stub.url()])?;
    assert!(
        !stub.served().is_empty(),
        "the run asked the index the flag names"
    );
    Ok(())
}
