//! The `unsafe-boundary` lane (INV-STD-UNSAFE-1): the compiler names every file of
//! `lgwks_std` that holds `unsafe` on macOS and on Windows, and each list must be the
//! admitted modules of that system.
//!
//! `--force-warn` outranks any attribute in the source, and the compiler reads a file
//! whatever its name and whatever pulls it in. Linux needs no build here, since
//! `src/lib.rs` forbids `unsafe` there. It forbids it on every system in the modules of
//! `NEED_A_C_COMPILER`, which no runner can build for another system.

use std::collections::BTreeSet;

use lgwks_std::json::{self, Value};

use super::builtins::{pass, refuse};
use super::runners::{argv, clip, launch};
use super::{Context, Verdict};

/// Each system the lane builds for, and the one list of files that may hold `unsafe`.
const ADMITTED: [(&str, &[&str]); 2] = [
    (
        "aarch64-apple-darwin",
        &["crates/lgwks-std/src/process/darwin.rs"],
    ),
    (
        "x86_64-pc-windows-msvc",
        &[
            "crates/lgwks-std/src/fs/capability/windows.rs",
            "crates/lgwks-std/src/fs/windows.rs",
            "crates/lgwks-std/src/process/windows.rs",
            "crates/lgwks-std/src/process/windows/launch.rs",
            "crates/lgwks-std/src/process/windows/sandbox.rs",
        ],
    ),
];

/// The feature sets built: the two open modules alone, and all that needs no C compiler.
const FEATURES: [&str; 2] = [
    "process,fs-raw",
    "process,fs-raw,trace,trace-install,random,pattern,json,ron,wire,online,legacy",
];

/// The features left out, each of one module of the same name.
#[cfg(test)]
const NEED_A_C_COMPILER: [&str; 4] = ["build", "hash", "http", "sign"];

/// The files that `report`, cargo's JSON messages, says hold `unsafe`. A warning that
/// names no file is kept as its text, so it is refused and never dropped.
fn holders(report: &str) -> Result<BTreeSet<String>, json::Error> {
    let mut found = BTreeSet::new();
    for line in report.lines().filter(|line| !line.trim().is_empty()) {
        let entry: Value = json::from_str(line)?;
        let Some(message) = entry.get("message") else {
            continue;
        };
        let code = message.get("code").and_then(|code| code.get("code"));
        if code.and_then(Value::as_str) != Some("unsafe_code") {
            continue;
        }
        let spans = message.get("spans").and_then(Value::as_array);
        let named: Vec<String> = spans
            .into_iter()
            .flatten()
            .filter(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
            .filter_map(|span| span.get("file_name").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        if named.is_empty() {
            found.insert(format!("no file: {line}"));
        }
        found.extend(named);
    }
    Ok(found)
}

/// What is wrong when `found` is not exactly `admitted`, or `None`, on the one line of a
/// lane's result the gate prints. An admitted file
/// that holds none is wrong too: a build that saw nothing proves nothing.
fn difference(found: &BTreeSet<String>, admitted: &[&str]) -> Option<String> {
    let admitted: BTreeSet<String> = admitted.iter().map(|&file| file.to_owned()).collect();
    let mut wrong: Vec<String> = found
        .difference(&admitted)
        .map(|file| format!("{file} holds unsafe and is not admitted"))
        .collect();
    wrong.extend(
        admitted
            .difference(found)
            .map(|file| format!("{file} is admitted and holds no unsafe")),
    );
    if wrong.is_empty() {
        None
    } else {
        Some(wrong.join("; "))
    }
}

/// Builds the library for each system and holds the compiler's list to [`ADMITTED`].
pub(super) fn unsafe_boundary(context: &Context<'_>) -> Verdict {
    let mut env = context.env.clone();
    env.insert("CARGO_BUILD_WARNINGS".to_owned(), "warn".to_owned());
    env.insert(
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER".to_owned(),
        String::new(),
    );
    for (target, admitted) in ADMITTED {
        let add = argv(&["rustup", "target", "add", target]);
        let added = context.children.capture(&launch(&add, context.root, &env));
        if added.code != 0 {
            return refuse(format!(
                "{} failed (exit {}): {}",
                add.join(" "),
                added.code,
                clip(&added.stderr, 400)
            ));
        }
        for features in FEATURES {
            let build = argv(&[
                "cargo",
                "rustc",
                "--locked",
                "-p",
                "lgwks_std",
                "--lib",
                "--no-default-features",
                "--features",
                features,
                "--target",
                target,
                "--message-format=json",
                "--",
                "--emit=metadata",
                "--force-warn",
                "unsafe_code",
            ]);
            let built = context
                .children
                .capture(&launch(&build, context.root, &env));
            if built.code != 0 {
                return refuse(format!(
                    "{} failed (exit {}): {}",
                    build.join(" "),
                    built.code,
                    clip(&built.stderr, 2_000)
                ));
            }
            let found = match holders(&built.stdout) {
                Ok(found) => found,
                Err(error) => {
                    return refuse(format!("cargo did not print JSON: {error}"));
                }
            };
            if let Some(wrong) = difference(&found, admitted) {
                return refuse(format!("{wrong} ({target}, {features})"));
            }
        }
    }
    pass("the compiler finds unsafe in the six admitted modules alone")
}

/// The ways past a check that reads text, each judged by rustc.
#[cfg(test)]
mod sim_unsafe_boundary;
