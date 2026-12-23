//! The compile-probe harness: type-check consumers of `lgwks_runtime` against
//! the real workspace lockfile.
//!
//! [`assert_verdicts`] judges a table of one-file programs in one cargo run, as
//! `trybuild` does for axum's macros: each [`Case`] is a binary of one probe
//! package, and cargo's JSON messages say which binary each error belongs to. A
//! cargo run per case spent its time queued behind one build lock.
//!
//! The probe copies the workspace `Cargo.lock` and shares the workspace target
//! directory, so it resolves the versions the workspace compiled and does not
//! compile every dependency cold.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use lgwks_std::json::{self, Value};

#[path = "../../../lgwks-deps/tests/support/target_dir.rs"]
mod target_dir;

use target_dir::{workspace_root, workspace_target_dir};

/// One consumer program and the compiler's verdict it must get.
pub(crate) struct Case {
    /// The binary's name, which must be unique in its table.
    name: &'static str,
    /// The whole program.
    main: String,
    /// The texts one error must hold together; none when it must compile.
    refusal: Vec<String>,
}

impl Case {
    /// A program that must compile: the control beside a table's refusals.
    pub(crate) fn compiles(name: &'static str, main: impl Into<String>) -> Self {
        Self::refused(name, main, &[])
    }

    /// A program the compiler must refuse with one error that holds every text
    /// of `refusal`, such as `error[E0599]` and the symbol it names.
    pub(crate) fn refused(name: &'static str, main: impl Into<String>, refusal: &[&str]) -> Self {
        Self {
            name,
            main: main.into(),
            refusal: refusal.iter().map(|text| String::from(*text)).collect(),
        }
    }

    /// What is wrong with the verdict in `messages`, if anything.
    fn complaint(&self, messages: &[Value]) -> Option<String> {
        let mine = |reason: &str| {
            messages
                .iter()
                .filter(|message| {
                    text_at(message, "/reason") == Some(reason)
                        && text_at(message, "/target/name") == Some(self.name)
                })
                .collect::<Vec<_>>()
        };
        let errors: Vec<&str> = mine("compiler-message")
            .into_iter()
            .filter(|message| text_at(message, "/message/level") == Some("error"))
            .filter_map(|message| text_at(message, "/message/rendered"))
            .collect();
        let compiled = !mine("compiler-artifact").is_empty();
        let (held, wanted) = if self.refusal.is_empty() {
            (compiled && errors.is_empty(), String::from("compile"))
        } else {
            let named = errors.iter().any(|error| {
                self.refusal
                    .iter()
                    .all(|text| error.contains(text.as_str()))
            });
            (
                named && !compiled,
                format!("be refused by one error holding {:?}", self.refusal),
            )
        };
        (!held).then(|| {
            format!(
                "{} must {wanted}; compiled: {compiled}, errors:\n{}",
                self.name,
                errors.concat()
            )
        })
    }
}

/// Runs `cargo <subcommand>` once over every case, against this crate with
/// `features` beside the default ones, and holds each to its verdict.
///
/// # Errors
///
/// Whatever the filesystem or the child process reports, and every case whose
/// verdict is not the one it names. A cargo that never reached the compiler
/// fails every case, since it reports neither an artifact nor an error.
pub(crate) fn assert_verdicts(
    subcommand: &str,
    features: &[&str],
    cases: &[Case],
) -> Result<(), Box<dyn Error>> {
    let scratch = crate::scratch::Scratch::new("compile-verdicts")?;
    let binaries = scratch.path().join("src/bin");
    fs::create_dir_all(&binaries)?;
    for case in cases {
        fs::write(binaries.join(format!("{}.rs", case.name)), &case.main)?;
    }
    let dependency = format!(
        "lgwks_runtime = {{ path = {:?}, features = {features:?} }}\n",
        env!("CARGO_MANIFEST_DIR")
    );
    let output = cargo(
        scratch.path(),
        &[subcommand, "--keep-going", "--message-format", "json"],
        &dependency,
    )?;
    let messages = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let complaints: Vec<String> = cases
        .iter()
        .filter_map(|case| case.complaint(&messages))
        .collect();
    if complaints.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{}\ncargo said:\n{}",
        complaints.join("\n"),
        String::from_utf8_lossy(&output.stderr)
    )
    .into())
}

/// Type-checks one program whose `[dependencies]` table is `dependencies`,
/// written out whole: a consumer that needs a crate beside `lgwks_runtime`.
///
/// # Errors
///
/// Whatever the filesystem or the child process reports.
#[cfg(feature = "script")]
pub(crate) fn check_consumer(
    name: &str,
    dependencies: &str,
    main: &str,
) -> Result<Output, Box<dyn Error>> {
    let scratch = crate::scratch::Scratch::new(name)?;
    fs::create_dir_all(scratch.path().join("src"))?;
    fs::write(scratch.path().join("src/main.rs"), main)?;
    cargo(scratch.path(), &["check"], dependencies)
}

/// Runs cargo over the probe package at `root`, whose sources are written.
fn cargo(root: &Path, args: &[&str], dependencies: &str) -> Result<Output, Box<dyn Error>> {
    fs::copy(
        workspace_root()?.join("Cargo.lock"),
        root.join("Cargo.lock"),
    )?;
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"compile-probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{dependencies}"
        ),
    )?;
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(args);
    if args.contains(&"clippy") {
        // Only the consumer is linted: a clippy pass over `lgwks_runtime` and
        // every path dependency is a cold build that proves nothing here.
        cargo.arg("--no-deps");
    }
    // A GitHub-hosted runner sets `CARGO_TERM_COLOR=always`, and the verdicts
    // search the compiler's plain text (run 38377043423).
    Ok(cargo
        .args(["--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", workspace_target_dir()?)
        .env("CARGO_TERM_COLOR", "never")
        .output()?)
}

/// The string at `pointer`, `/`-separated keys, in one cargo message.
fn text_at<'message>(message: &'message Value, pointer: &str) -> Option<&'message str> {
    pointer
        .split('/')
        .skip(1)
        .try_fold(message, |value, key| value.get(key))
        .and_then(Value::as_str)
}

/// Each way a table could pass while proving nothing is reported: a cargo that
/// never reached the compiler, a refusal for another reason or spread over two
/// errors, and another binary's error.
///
/// One group runs it: the acceptance receipts refuse a name two shards report.
#[test]
#[cfg(any(not(lwc_it_group), lwc_it_group = "g3"))]
fn a_verdict_the_compiler_did_not_give_is_reported() {
    let error = |name: &str, rendered: &str| {
        json::json!({"reason": "compiler-message", "target": {"name": name},
            "message": {"level": "error", "rendered": rendered}})
    };
    let artifact = json::json!({"reason": "compiler-artifact", "target": {"name": "probe"}});
    let control = Case::compiles("probe", "");
    let refused = Case::refused("probe", "", &["error[E0599]", "spawn"]);
    let absent = error("probe", "error[E0599]: no method named `spawn`");

    assert!(control.complaint(std::slice::from_ref(&artifact)).is_none());
    assert!(refused.complaint(std::slice::from_ref(&absent)).is_none());

    assert!(control.complaint(&[]).is_some(), "cargo said nothing");
    assert!(refused.complaint(&[]).is_some(), "cargo said nothing");
    assert!(control.complaint(&[absent]).is_some());
    assert!(refused.complaint(&[artifact]).is_some(), "it compiled");
    let split = [error("probe", "error[E0599]"), error("probe", "spawn")];
    assert!(refused.complaint(&split).is_some(), "two unrelated errors");
    let other = error("other", "error[E0599]: no method named `spawn`");
    assert!(refused.complaint(&[other]).is_some(), "another binary's");
}
